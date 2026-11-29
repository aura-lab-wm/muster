//! The live token line of `muster run` and `muster chat`, like Claude Code's
//! `✻ Thinking… (12s · ↓ 1.2k tokens · esc to interrupt)`: while the model writes, the turn's
//! output tokens count up from what streams (an estimate, marked `≈`, contract C4 in
//! `muster_core::tokest`) and take the agent's own number the moment it reports. Every turn ends
//! with one summary line on stderr.
//!
//! On a terminal (stderr) the line is redrawn in place at most every 100 ms; text that shares the
//! terminal is written in whole lines so the two never mix. Anywhere else the progress is a plain
//! `muster: live ...` line every few seconds and nothing is redrawn. `MUSTER_LIVE=tty|plain|off`
//! overrides the choice.

use muster_core::event::{Body, Event, Role, ToolStatus};
use muster_core::tokest::{self, Family, Kind, LiveCount};
use std::io::{IsTerminal, Write};
use std::time::{Duration, Instant};

const ERASE: &str = "\r\x1b[2K";
const REDRAW: Duration = Duration::from_millis(100);
const PLAIN_EVERY: Duration = Duration::from_secs(3);
/// How long a turn's summary waits for usage that trails its end (Codex can report after it).
const TRAILING: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Redraw one line on the terminal.
    Tty,
    /// Plain progress lines (a pipe, a file, a CI log).
    Plain,
    Off,
}

impl Mode {
    pub fn detect() -> Mode {
        match muster_core::env::var("MUSTER_LIVE").as_deref() {
            Ok("tty") => Mode::Tty,
            Ok("plain") => Mode::Plain,
            Ok("off") => Mode::Off,
            // the Windows console shows escape codes unless the program turns them on: plain there
            _ if cfg!(windows) => Mode::Plain,
            _ if std::io::stderr().is_terminal() => Mode::Tty,
            _ => Mode::Plain,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Thinking,
    Writing,
    ToolInput,
    Tool,
    /// The agent's message ended and nothing streams: it is busy with what it does not stream
    /// (e.g. its own hooks before the turn's end).
    Working,
    NeedsYou,
}

/// A count in the web UI's short form (`format.ts` `tokens`): 950, 1.2k, 12k, 1.5M.
pub fn short(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6).replace(".0M", "M")
    } else if n >= 10_000 {
        format!("{}k", (n as f64 / 1000.0).round() as u64)
    } else if n >= 1000 {
        format!("{:.1}k", n as f64 / 1000.0).replace(".0k", "k")
    } else {
        n.to_string()
    }
}

/// Whole seconds, then minutes and seconds (the web working line's `elapsedText`).
pub fn elapsed(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s}s")
    } else {
        format!("{}m {:02}s", s / 60, s % 60)
    }
}

/// The terminal's width in columns (stderr), when it is one.
#[cfg(unix)]
fn term_width() -> Option<usize> {
    // SAFETY: TIOCGWINSZ writes one `winsize` into the zeroed struct we own.
    unsafe {
        let mut w: libc::winsize = std::mem::zeroed();
        (libc::ioctl(2, libc::TIOCGWINSZ, &mut w) == 0 && w.ws_col > 0).then_some(w.ws_col as usize)
    }
}

#[cfg(not(unix))]
fn term_width() -> Option<usize> {
    None
}

/// What of `held` can go out now: every whole line, then the rest in rows of `width` characters
/// (each ended with a newline, where the terminal would wrap anyway), so a long paragraph keeps
/// appearing as it streams while the live line stays below it.
fn take_ready(held: &mut String, width: usize) -> String {
    let mut ready = String::new();
    if let Some(i) = held.rfind('\n') {
        ready.extend(held.drain(..=i));
    }
    while held.chars().count() >= width {
        let cut = held
            .char_indices()
            .nth(width)
            .map_or(held.len(), |(i, _)| i);
        ready.extend(held.drain(..cut));
        ready.push('\n');
    }
    ready
}

pub struct Live {
    mode: Mode,
    /// stdout is on the same terminal: its text is written in whole lines while the line is up.
    hold_out: bool,
    /// The live line's room (columns - 1, at most 110).
    width: usize,
    /// The terminal's own width: where held text is wrapped.
    wrap: usize,
    fam: Family,
    per_call: bool,
    count: LiveCount,
    turn: u32,
    started: Option<Instant>,
    /// How far into the turn the output count last changed, and to what: the writing speed ends
    /// there, not at the turn's end.
    grew: Option<(Duration, u64)>,
    state: State,
    tool: Option<(String, String)>,
    waiting: usize,
    /// A turn that ended, its summary held for trailing usage: (end, stop reason).
    ended: Option<(Instant, Instant, String)>,
    drawn: bool,
    last_draw: Option<(Instant, String)>,
    last_plain: Option<Instant>,
    out_held: String,
    err_held: String,
    err_bol: bool,
}

impl Live {
    pub fn new(mode: Mode) -> Live {
        let forced = muster_core::env::var("MUSTER_LIVE").as_deref() == Ok("tty");
        let width = term_width()
            .or_else(|| {
                std::env::var("COLUMNS")
                    .ok()
                    .and_then(|c| c.trim().parse::<usize>().ok())
            })
            .filter(|w| *w >= 20)
            .unwrap_or(80);
        Live {
            mode,
            hold_out: mode == Mode::Tty && (forced || std::io::stdout().is_terminal()),
            width: width.saturating_sub(1).min(110),
            wrap: width,
            fam: Family::Default,
            per_call: false,
            count: LiveCount::default(),
            turn: 0,
            started: None,
            grew: None,
            state: State::Thinking,
            tool: None,
            waiting: 0,
            ended: None,
            drawn: false,
            last_draw: None,
            last_plain: None,
            out_held: String::new(),
            err_held: String::new(),
            err_bol: true,
        }
    }

    /// A prompt was sent: a turn starts unless one is running (a queued prompt waits for it).
    pub fn begin(&mut self, err: &mut dyn Write, now: Instant) {
        if self.started.is_some() {
            return;
        }
        self.flush_summary(err);
        self.turn += 1;
        self.started = Some(now);
        self.grew = None;
        self.count = LiveCount::default();
        self.state = State::Thinking;
        self.tool = None;
        self.last_plain = Some(now);
    }

    /// Follow one event (before it is printed).
    pub fn observe(&mut self, e: &Event, err: &mut dyn Write, now: Instant) {
        let mut streamed = |me: &mut Live, kind: Kind, text: &str, bytes: u64, st: State| {
            if me.started.is_none() {
                me.begin(err, now);
            }
            if kind == Kind::Tool {
                me.count.stream_tool(bytes);
            } else {
                me.count.stream_text(kind, text);
            }
            if me.tool.is_none() && me.waiting == 0 {
                me.state = st;
            }
        };
        match &e.body {
            Body::SessionStarted {
                agent,
                model_reported,
                capabilities,
                ..
            } => {
                self.fam = tokest::family_of(model_reported.as_deref(), Some(agent));
                self.per_call = tokest::per_call_driver(Some(agent), Some(capabilities));
            }
            Body::Chunk { role, text } => {
                let (k, st) = match role {
                    Role::Agent => (Kind::Text, State::Writing),
                    Role::Thought => (Kind::Thought, State::Thinking),
                };
                streamed(self, k, text, 0, st);
            }
            Body::ToolInput { bytes } => streamed(self, Kind::Tool, "", *bytes, State::ToolInput),
            Body::ToolCall {
                id, title, status, ..
            } if !matches!(status, ToolStatus::Ok | ToolStatus::Failed) => {
                self.tool = Some((id.clone(), title.clone()));
                self.state = State::Tool;
            }
            Body::ToolUpdate { id, status, .. } => {
                let done = matches!(status, ToolStatus::Ok | ToolStatus::Failed);
                if done && self.tool.as_ref().is_some_and(|(t, _)| t == id) {
                    self.tool = None;
                    self.state = State::Thinking;
                }
            }
            Body::MessageEnd { role: Role::Agent } if self.tool.is_none() && self.waiting == 0 => {
                self.state = State::Working;
            }
            Body::PermissionRequest { .. } => self.waiting += 1,
            Body::PermissionDecided { .. } => self.waiting = self.waiting.saturating_sub(1),
            Body::Usage {
                output,
                thought,
                cost_usd,
                context_size,
                ..
            } => {
                let per = tokest::report_is_per_call(self.per_call, *cost_usd, *context_size);
                self.count.usage(*output, *thought, per);
            }
            Body::TurnEnd { stop_reason, .. } => {
                if let Some(start) = self.started.take() {
                    self.ended = Some((start, now, stop_reason.clone()));
                }
            }
            Body::Exited { .. } => {
                if let Some(start) = self.started.take() {
                    self.ended = Some((start, now, "exited".into()));
                }
            }
            _ => {}
        }
        if let Some(start) = self.started {
            let out = self.count.view(self.fam).out;
            // the count last changed (grew, or the real report replaced the estimate)
            if out != self.grew.map_or(0, |g| g.1) {
                self.grew = Some((now.saturating_duration_since(start), out));
            }
        }
        if self.waiting > 0 && self.started.is_some() {
            self.state = State::NeedsYou;
        } else if self.state == State::NeedsYou {
            self.state = if self.tool.is_some() {
                State::Tool
            } else {
                State::Thinking
            };
        }
        // a summary held for trailing usage goes out with the next event that is not usage
        if !matches!(
            e.body,
            Body::Usage { .. } | Body::RateLimit { .. } | Body::TurnEnd { .. }
        ) {
            self.flush_summary(err);
        }
    }

    fn word(&self) -> String {
        match self.state {
            State::Thinking => "Thinking…".into(),
            State::Writing => "Writing…".into(),
            State::ToolInput => "Writing a tool call…".into(),
            State::Working => "Working…".into(),
            State::NeedsYou => "Needs you".into(),
            State::Tool => format!(
                "Running {}",
                self.tool.as_ref().map(|t| t.1.as_str()).unwrap_or("a tool")
            ),
        }
    }

    /// The numbers of a turn so far: `12s · ↓ ≈1.2k tokens · ≈96 tok/s`.
    fn numbers(&self, took: Duration) -> String {
        let v = self.count.view(self.fam);
        let est = if v.estimated { "≈" } else { "" };
        // the writing speed: until the output last grew, unless it is growing right now
        let writing =
            self.started.is_some() && matches!(self.state, State::Writing | State::ToolInput);
        let secs = match self.grew {
            Some((at, _)) if !writing && !at.is_zero() => at.as_secs_f64(),
            _ => took.as_secs_f64(),
        };
        let mut s = format!("{} · ↓ {est}{} tokens", elapsed(took), short(v.out));
        if v.think > 0 {
            let te = if v.think_estimated { "≈" } else { "" };
            s.push_str(&format!(" · {te}{} thinking", short(v.think)));
        }
        if secs >= 0.5 && v.out > 0 {
            s.push_str(&format!(
                " · {est}{} tok/s",
                (v.out as f64 / secs).round() as u64
            ));
        }
        s
    }

    fn line(&self, now: Instant) -> Option<String> {
        let start = self.started?;
        let tail = format!(" ({} · ctrl+c to stop)", self.numbers(now - start));
        let room = self.width.saturating_sub(2 + tail.chars().count()).max(8);
        let mut word = self.word();
        if word.chars().count() > room {
            word = word.chars().take(room - 1).collect::<String>() + "…";
        }
        Some(format!("✻ {word}{tail}"))
    }

    fn erase(&mut self, err: &mut dyn Write) {
        if self.drawn {
            let _ = err.write_all(ERASE.as_bytes());
            self.drawn = false;
        }
    }

    /// Redraw the line (terminal) if the turn runs and it changed, at most every 100 ms unless `force`.
    pub fn draw(&mut self, err: &mut dyn Write, now: Instant, force: bool) {
        if self.mode != Mode::Tty {
            return;
        }
        let Some(text) = self.line(now) else {
            return;
        };
        if let Some((at, last)) = &self.last_draw {
            if self.drawn && (*last == text || (!force && now.duration_since(*at) < REDRAW)) {
                return;
            }
        }
        let _ = write!(err, "{ERASE}{text}");
        let _ = err.flush();
        self.drawn = true;
        self.last_draw = Some((now, text));
    }

    /// The clock moved: redraw the elapsed time, write a plain progress line, or let a held
    /// summary go once trailing usage had its chance.
    pub fn tick(&mut self, err: &mut dyn Write, now: Instant) {
        if self
            .ended
            .as_ref()
            .is_some_and(|(_, end, _)| now.duration_since(*end) >= TRAILING)
        {
            self.flush_summary(err);
        }
        match self.mode {
            Mode::Tty => self.draw(err, now, false),
            Mode::Plain => {
                let (Some(start), Some(last)) = (self.started, self.last_plain) else {
                    return;
                };
                if now.duration_since(last) >= PLAIN_EVERY && self.err_bol {
                    let state = self.word().to_lowercase().replace('…', "");
                    let _ = writeln!(err, "muster: live {} · {state}", self.numbers(now - start));
                    let _ = err.flush();
                    self.last_plain = Some(now);
                }
            }
            Mode::Off => {}
        }
    }

    /// Text for stdout (agent text, or a whole JSON line).
    pub fn out_text(&mut self, out: &mut dyn Write, err: &mut dyn Write, text: &str) {
        if !self.hold_out {
            let _ = out.write_all(text.as_bytes());
            let _ = out.flush();
            return;
        }
        self.out_held.push_str(text);
        let ready = take_ready(&mut self.out_held, self.wrap);
        if !ready.is_empty() {
            self.erase(err);
            let _ = err.flush();
            let _ = out.write_all(ready.as_bytes());
            let _ = out.flush();
        }
    }

    /// Text for stderr that may stop mid-line (a model's thinking).
    pub fn err_text(&mut self, err: &mut dyn Write, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.mode != Mode::Tty {
            let _ = err.write_all(text.as_bytes());
            self.err_bol = text.ends_with('\n');
            return;
        }
        self.err_held.push_str(text);
        let ready = take_ready(&mut self.err_held, self.wrap);
        if !ready.is_empty() {
            self.erase(err);
            let _ = err.write_all(ready.as_bytes());
        }
    }

    /// A whole line for stderr (`[tool] ...`, `[usage] ...`), never glued to held text.
    pub fn err_line(&mut self, err: &mut dyn Write, line: &str) {
        self.erase(err);
        if !self.err_held.is_empty() {
            let held = std::mem::take(&mut self.err_held);
            let _ = writeln!(err, "{held}");
        } else if !self.err_bol {
            let _ = writeln!(err);
        }
        let _ = writeln!(err, "{line}");
        let _ = err.flush();
        self.err_bol = true;
    }

    /// The end of a thinking run: what is held goes out and the next line starts clean.
    pub fn err_break(&mut self, err: &mut dyn Write) {
        if !self.err_held.is_empty() || !self.err_bol {
            self.err_line_raw(err);
        }
    }

    fn err_line_raw(&mut self, err: &mut dyn Write) {
        self.erase(err);
        let held = std::mem::take(&mut self.err_held);
        let _ = writeln!(err, "{held}");
        self.err_bol = true;
    }

    /// The summary of an ended turn, once (`muster: turn 1 done in 6.4 s · ↓ 241 tokens · ...`).
    pub fn flush_summary(&mut self, err: &mut dyn Write) {
        let Some((start, end, reason)) = self.ended.take() else {
            return;
        };
        if self.mode == Mode::Off {
            return;
        }
        let word = match reason.as_str() {
            "error" => "ended with an error",
            "exited" => "ended (the agent exited)",
            "cancelled" | "canceled" | "interrupted" => "stopped",
            _ => "done",
        };
        let took = end - start;
        let nums = self.numbers(took);
        // "12s · ↓ ..." -> "in 12.3 s · ↓ ..."
        let nums = nums.split_once(" · ").map(|x| x.1).unwrap_or(&nums);
        let line = format!(
            "muster: turn {} {word} in {:.1} s · {nums}",
            self.turn,
            took.as_secs_f64()
        );
        self.err_line(err, &line);
    }

    /// The run is over: what is held goes out, the line is cleared, a held summary is written.
    pub fn close(&mut self, out: &mut dyn Write, err: &mut dyn Write) {
        if !self.out_held.is_empty() {
            self.erase(err);
            let held = std::mem::take(&mut self.out_held);
            let _ = out.write_all(held.as_bytes());
            let _ = out.flush();
        }
        if let Some(start) = self.started.take() {
            self.ended = Some((start, Instant::now(), "exited".into()));
        }
        self.flush_summary(err);
        self.erase(err);
        let _ = err.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use muster_core::event::UsageSource;

    fn ev(body: Body) -> Event {
        Event::new("s", 0, body)
    }

    fn usage(output: u64, cost: Option<f64>) -> Body {
        Body::Usage {
            input: None,
            output: Some(output),
            thought: None,
            cache_read: None,
            cache_write: None,
            cache_write_1h: None,
            context_used: None,
            context_input: None,
            context_cache_read: None,
            context_cache_write: None,
            context_cache_write_1h: None,
            context_size: None,
            cost_usd: cost,
            source: UsageSource::Stream,
        }
    }

    fn started(agent: &str, model: &str) -> Body {
        Body::SessionStarted {
            agent: agent.into(),
            build: "default".into(),
            route: None,
            model_reported: Some(model.into()),
            agent_session_id: None,
            capabilities: serde_json::json!({}),
        }
    }

    #[test]
    fn short_counts_read_like_the_web() {
        assert_eq!(short(950), "950");
        assert_eq!(short(1234), "1.2k");
        assert_eq!(short(1000), "1k");
        assert_eq!(short(12_345), "12k");
        assert_eq!(short(1_500_000), "1.5M");
        assert_eq!(elapsed(Duration::from_millis(12_900)), "12s");
        assert_eq!(elapsed(Duration::from_secs(61)), "1m 01s");
    }

    #[test]
    fn the_terminal_line_counts_then_the_real_number_replaces_it() {
        let mut l = Live::new(Mode::Tty);
        l.hold_out = true;
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let t0 = Instant::now();
        l.observe(&ev(started("claude", "claude-haiku-5-5")), &mut err, t0);
        l.begin(&mut err, t0);
        let text = "1, 2, 3, 4, 5, 6, 7, 8, 9, 10, ";
        let e = ev(Body::Chunk {
            role: Role::Agent,
            text: text.into(),
        });
        l.observe(&e, &mut err, t0 + Duration::from_secs(2));
        l.out_text(&mut out, &mut err, text);
        l.draw(&mut err, t0 + Duration::from_secs(2), true);
        let drawn = String::from_utf8_lossy(&err).into_owned();
        let want = tokest::text_tokens(text, Family::Claude);
        assert!(
            drawn.ends_with(&format!(
                "✻ Writing… (2s · ↓ ≈{want} tokens · ≈{} tok/s · ctrl+c to stop)",
                (want as f64 / 2.0).round() as u64
            )),
            "{drawn:?}"
        );
        // the partial line is held while the line is up: nothing on stdout yet
        assert!(out.is_empty());
        l.observe(&ev(usage(14, None)), &mut err, t0 + Duration::from_secs(3));
        l.draw(&mut err, t0 + Duration::from_secs(3), true);
        assert!(String::from_utf8_lossy(&err)
            .ends_with("(3s · ↓ 14 tokens · 5 tok/s · ctrl+c to stop)"));
        l.observe(
            &ev(Body::MessageEnd { role: Role::Agent }),
            &mut err,
            t0 + Duration::from_secs(3),
        );
        l.out_text(&mut out, &mut err, "\n");
        assert_eq!(String::from_utf8_lossy(&out), format!("{text}\n"));
        l.observe(
            &ev(usage(14, Some(0.001))),
            &mut err,
            t0 + Duration::from_secs(3),
        );
        l.observe(
            &ev(Body::TurnEnd {
                stop_reason: "end_turn".into(),
                duration_ms: 3000,
            }),
            &mut err,
            t0 + Duration::from_secs(3),
        );
        l.tick(&mut err, t0 + Duration::from_secs(4));
        let s = String::from_utf8_lossy(&err);
        assert!(
            s.ends_with("muster: turn 1 done in 3.0 s · ↓ 14 tokens · 5 tok/s\n"),
            "{s:?}"
        );
    }

    /// After the reply, the agent's own wrap-up (10 s of hooks on a real Haiku turn) is "Working…",
    /// and the summary's speed is the writing speed, not the output over the whole turn.
    #[test]
    fn the_wrap_up_after_the_reply_is_not_writing() {
        let mut l = Live::new(Mode::Tty);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let t0 = Instant::now();
        l.observe(&ev(started("claude", "claude-haiku-5-5")), &mut err, t0);
        l.begin(&mut err, t0);
        let e = ev(Body::Chunk {
            role: Role::Agent,
            text: "1, 2, 3".into(),
        });
        l.observe(&e, &mut err, t0 + Duration::from_secs(2));
        l.out_text(&mut out, &mut err, "1, 2, 3");
        l.observe(&ev(usage(169, None)), &mut err, t0 + Duration::from_secs(3));
        l.observe(
            &ev(Body::MessageEnd { role: Role::Agent }),
            &mut err,
            t0 + Duration::from_secs(3),
        );
        assert_eq!(l.word(), "Working…");
        l.observe(
            &ev(Body::TurnEnd {
                stop_reason: "end_turn".into(),
                duration_ms: 13_000,
            }),
            &mut err,
            t0 + Duration::from_secs(13),
        );
        l.tick(&mut err, t0 + Duration::from_secs(14));
        let s = String::from_utf8_lossy(&err);
        assert!(
            s.ends_with("muster: turn 1 done in 13.0 s · ↓ 169 tokens · 56 tok/s\n"),
            "{s:?}"
        );
    }

    #[test]
    fn held_text_goes_out_in_whole_lines_and_terminal_rows() {
        let mut h = String::from("ab\ncdefghijklm");
        assert_eq!(take_ready(&mut h, 5), "ab\ncdefg\nhijkl\n");
        assert_eq!(h, "m");
        let mut h = String::from("éèêëēėę");
        assert_eq!(take_ready(&mut h, 3), "éèê\nëēė\n");
        assert_eq!(h, "ę");
        let mut h = String::from("short");
        assert_eq!(take_ready(&mut h, 80), "");
    }

    #[test]
    fn a_long_tool_title_is_cut_to_fit_the_line() {
        let mut l = Live::new(Mode::Tty);
        l.width = 79;
        let mut err = Vec::new();
        let t0 = Instant::now();
        l.begin(&mut err, t0);
        l.observe(
            &ev(Body::ToolCall {
                id: "t".into(),
                kind: muster_core::event::ToolKind::Run,
                title: format!("Bash: {}", "x".repeat(200)),
                status: ToolStatus::Pending,
                locations: vec![],
                tool: Some("Bash".into()),
            }),
            &mut err,
            t0,
        );
        let line = l.line(t0 + Duration::from_secs(1)).unwrap();
        assert!(line.chars().count() <= 79, "{line}");
        assert!(
            line.starts_with("✻ Running Bash: xxx") && line.contains("…"),
            "{line}"
        );
    }

    /// A tool title is the agent's text: an escape sequence in it never reaches the terminal (the
    /// event is sanitised when it is made), so the only escapes on the line are muster's own erase.
    #[test]
    fn an_agent_s_escape_sequences_never_reach_the_line() {
        let mut l = Live::new(Mode::Tty);
        let mut err = Vec::new();
        let t0 = Instant::now();
        l.begin(&mut err, t0);
        l.observe(
            &ev(Body::ToolCall {
                id: "t".into(),
                kind: muster_core::event::ToolKind::Run,
                title: "Bash: \x1b]0;owned\x07\x1b[2J\x1b[31mls\u{202E}".into(),
                status: ToolStatus::Pending,
                locations: vec![],
                tool: Some("Bash".into()),
            }),
            &mut err,
            t0,
        );
        l.draw(&mut err, t0 + Duration::from_secs(1), true);
        let s = String::from_utf8_lossy(&err).replace(ERASE, "");
        assert!(
            !s.contains('\x1b') && !s.contains('\x07') && !s.contains('\u{202E}'),
            "{s:?}"
        );
        assert!(s.contains("Running Bash:"), "{s:?}");
    }

    #[test]
    fn plain_mode_writes_no_escape_codes() {
        let mut l = Live::new(Mode::Plain);
        let mut err = Vec::new();
        let t0 = Instant::now();
        l.begin(&mut err, t0);
        l.observe(
            &ev(Body::Chunk {
                role: Role::Agent,
                text: "hello there".into(),
            }),
            &mut err,
            t0,
        );
        l.draw(&mut err, t0, true);
        l.tick(&mut err, t0 + Duration::from_secs(4));
        let s = String::from_utf8_lossy(&err);
        assert!(!s.contains('\x1b'), "{s:?}");
        assert!(s.starts_with("muster: live 4s · ↓ ≈"), "{s:?}");
    }
}
