//! Everything an agent tells us is untrusted text. Before it is printed or saved it loses its
//! control characters, and any banned id in it becomes the placeholder.

use crate::denylist;
use serde_json::Value;

fn is_bad(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}' | '\u{FEFF}' | '\u{061C}')
}

/// Strip control characters (C0, DEL, C1, bidi and zero-width marks) and redact banned ids.
/// Newlines and tabs become a space, so one value stays one line.
pub fn clean(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c == '\n' || c == '\t' || c == '\r' {
            out.push(' ');
        } else if !is_bad(c) {
            out.push(c);
        }
    }
    denylist::redact(&out)
}

/// Like `clean`, but newlines and tabs stay: streamed text (agent output, diffs) keeps its layout.
/// Every other control character, escape sequence introducer and bidi mark is dropped.
pub fn clean_text(s: &str) -> String {
    let out: String = s
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || !is_bad(c))
        .collect();
    denylist::redact(&out)
}

/// `clean`, cut to at most `max` characters.
pub fn clean_trunc(s: &str, max: usize) -> String {
    let c = clean(s);
    if c.chars().count() <= max {
        c
    } else {
        let mut t: String = c.chars().take(max).collect();
        t.push('…');
        t
    }
}

/// `mask_secrets` first, then `clean_trunc`: a credential is never cut in half by the truncation
/// and left half-visible.
pub fn mask_trunc(s: &str, max: usize) -> String {
    clean_trunc(&mask_secrets(&clean(s)), max)
}

/// `clean_text`, cut to at most `max` characters (layout kept).
pub fn clean_trunc_keep(s: &str, max: usize) -> String {
    let c = clean_text(s);
    if c.chars().count() <= max {
        c
    } else {
        let mut t: String = c.chars().take(max).collect();
        t.push('…');
        t
    }
}

fn is_uuid(t: &str) -> bool {
    let p: Vec<&str> = t.split('-').collect();
    p.len() == 5
        && [8, 4, 4, 4, 12]
            .iter()
            .zip(&p)
            .all(|(n, s)| s.len() == *n && s.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Known credential prefixes: `sk-` (API keys), `ghp_`/`gho_`/`ghu_`/`ghs_`/`github_pat_` (GitHub),
/// `xox` (Slack), `AKIA` (AWS access key ids).
fn has_known_prefix(t: &str) -> bool {
    let known = |p: &str, min: usize| t.starts_with(p) && t.len() >= min;
    known("sk-", 12)
        || known("ghp_", 16)
        || known("gho_", 16)
        || known("ghu_", 16)
        || known("ghs_", 16)
        || known("github_pat_", 20)
        || known("xox", 12)
        || (known("AKIA", 20)
            && t.chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()))
}

/// A word that follows `key`, `token`, `password`...: only a credential-shaped one is masked.
/// At least 16 characters of `[A-Za-z0-9_\-./+=]` (the tokenizer only collects those after such a
/// word) with mixed character classes: letters and digits, or upper and lower case with a symbol.
/// Ordinary words ("the key requirements") pass through.
fn credential_shaped(t: &str) -> bool {
    if t.len() < 16 || is_uuid(t) {
        return false;
    }
    let (mut lower, mut upper, mut digit, mut symbol) = (false, false, false, false);
    for c in t.chars() {
        match c {
            'a'..='z' => lower = true,
            'A'..='Z' => upper = true,
            '0'..='9' => digit = true,
            _ => symbol = true,
        }
    }
    ((lower || upper) && digit) || (lower && upper && symbol)
}

/// Words that name a credential when they are explicitly assigned: `password=...`,
/// `api_key: ...`. The value is masked whatever its shape. (`key` only counts with `=`; with `:`
/// it is as likely prose, and falls back to the shape rule.)
const ASSIGN_LEADS: [&str; 24] = [
    "refresh_token",
    "refresh-token",
    "access-token",
    "id_token",
    "id-token",
    "auth-token",
    "client-secret",
    "private-key",
    "session_id",
    "session-id",
    "sessionid",
    "x-api-key",
    "password",
    "passwd",
    "pwd",
    "secret",
    "client_secret",
    "api_key",
    "api-key",
    "apikey",
    "token",
    "access_token",
    "auth_token",
    "private_key",
];

/// Words after which the next word is read as a possible credential.
const LEADS: [&str; 9] = [
    "bearer",
    "basic",
    "token",
    "key",
    "apikey",
    "api_key",
    "password",
    "secret",
    "authorization",
];

fn assigns(lead: &str, sep: char) -> bool {
    ASSIGN_LEADS.contains(&lead) || (lead == "key" && sep == '=')
}

/// Replace anything that looks like a credential with `[redacted]`:
/// * the value of an explicit assignment (`password=...`, `token: ...`, `secret=...`, `api_key=...`)
///   whatever its shape;
/// * a long run of letters, digits, `_` and `-` that mixes letters and digits (UUIDs excepted);
/// * a token with a known prefix (`sk-`, `ghp_`, `xox`, `AKIA`...);
/// * a long value after `Bearer` or `Basic`;
/// * in loose prose, a credential-shaped word (see [`credential_shaped`]) after `token`, `key`,
///   `password`, `secret`... ("the key point" passes).
///
/// Applied to every string an agent can hand us that reaches output or records (errors, notices,
/// raw payloads, stderr) and to the prompt text of a `user_prompt` and its turn title.
pub fn mask_secrets(s: &str) -> String {
    mask_words(&mask_containers(&mask_headers(s)), true)
}

/// [`mask_secrets`] for a model's id or display name, plus email addresses. Every rule but one
/// applies: credential headers, assignments (`token:...`), values after a lead word, known
/// prefixes (`sk-...`). The rule left out is the generic shape (a long run mixing letters and
/// digits), which reads real models (`claude-rocco-qwen38-flash-next-uncensored`) as keys.
pub fn mask_identifier(s: &str) -> String {
    mask_words(&mask_emails(&mask_containers(&mask_headers(s))), false)
}

/// Non-ASCII punctuation and symbols: quotes, dashes, guillemets, ellipses, middle dots, CJK and
/// full-width punctuation, arrows, emoji and the punctuation of other scripts. Letters, digits
/// and combining marks (an accent written as its own character, a virama) are not in it.
const ADDRESS_BREAKS: [(char, char); 41] = [
    ('\u{A0}', '\u{BF}'), // Latin-1 punctuation and symbols (letters and digits in it excepted)
    ('\u{D7}', '\u{D7}'),
    ('\u{F7}', '\u{F7}'),
    ('\u{37E}', '\u{37E}'), // Greek question mark and ano teleia
    ('\u{387}', '\u{387}'),
    ('\u{55A}', '\u{55F}'), // Armenian
    ('\u{589}', '\u{58A}'),
    ('\u{5BE}', '\u{5BE}'), // Hebrew
    ('\u{5C0}', '\u{5C0}'),
    ('\u{5C3}', '\u{5C3}'),
    ('\u{5C6}', '\u{5C6}'),
    ('\u{5F3}', '\u{5F4}'),
    ('\u{606}', '\u{60F}'), // Arabic
    ('\u{61B}', '\u{61F}'),
    ('\u{66A}', '\u{66D}'),
    ('\u{6D4}', '\u{6D4}'),
    ('\u{700}', '\u{70D}'), // Syriac
    ('\u{964}', '\u{965}'), // danda
    ('\u{970}', '\u{970}'), // Devanagari abbreviation sign
    ('\u{E3F}', '\u{E3F}'), // Thai
    ('\u{E4F}', '\u{E4F}'),
    ('\u{E5A}', '\u{E5B}'),
    ('\u{F04}', '\u{F12}'),   // Tibetan
    ('\u{104A}', '\u{104F}'), // Myanmar
    ('\u{10FB}', '\u{10FB}'),
    ('\u{1360}', '\u{1368}'), // Ethiopic
    ('\u{166D}', '\u{166E}'),
    ('\u{17D4}', '\u{17DB}'), // Khmer
    ('\u{1800}', '\u{180A}'), // Mongolian
    ('\u{2000}', '\u{2BFF}'), // general punctuation (quotes, dashes), currency, arrows, math, shapes
    ('\u{2E00}', '\u{2E7F}'), // supplemental punctuation
    ('\u{3000}', '\u{303F}'), // CJK symbols and punctuation (。、「」 and the ideographic space)
    ('\u{30A0}', '\u{30A0}'),
    ('\u{30FB}', '\u{30FB}'), // katakana middle dot
    ('\u{FE10}', '\u{FE1F}'), // vertical forms
    ('\u{FE30}', '\u{FE6F}'), // CJK compatibility and small forms
    ('\u{FF00}', '\u{FF0F}'), // full-width ！＂＃＄％＆＇（）＊＋，－．／
    ('\u{FF1A}', '\u{FF20}'), // full-width ：；＜＝＞？＠
    ('\u{FF3B}', '\u{FF40}'),
    ('\u{FF5B}', '\u{FF65}'), // full-width ｛｜｝～ and half-width 。「」、・
    ('\u{FFF0}', '\u{FFFF}'), // specials, the replacement character among them
];

/// Whether a non-ASCII character can be part of an email address: a letter, a digit or a
/// combining mark, never whitespace, punctuation or a symbol.
fn joins_address(c: char) -> bool {
    if c.is_whitespace() || ('\u{1F000}'..='\u{1FBFF}').contains(&c) {
        return false;
    }
    c.is_alphanumeric() || !ADDRESS_BREAKS.iter().any(|(a, z)| (*a..=*z).contains(&c))
}

/// Replace every email address (`local@domain.tld`, non-ASCII letters included) with
/// `[redacted]`. A `name@version` with no dotted domain (`claude-sonnet@20250514`) is not an
/// address. The scan is by character: punctuation around an address (`“a@example.test”`, an em
/// dash, `«…»`, `。`) ends it and stays in the text.
pub fn mask_emails(s: &str) -> String {
    let local = |c: char| {
        if c.is_ascii() {
            c.is_ascii_alphanumeric() || "._%+-".contains(c)
        } else {
            joins_address(c)
        }
    };
    let domain = |c: char| {
        if c.is_ascii() {
            c.is_ascii_alphanumeric() || c == '.' || c == '-'
        } else {
            joins_address(c)
        }
    };
    let mut out = String::with_capacity(s.len());
    let (mut at, mut i) = (0, 0);
    while let Some(k) = s[i..].find('@') {
        let sign = i + k;
        let start = s[at..sign]
            .char_indices()
            .rev()
            .take_while(|&(_, c)| local(c))
            .last()
            .map_or(sign, |(p, _)| at + p);
        let rest = &s[sign + 1..];
        let end = rest
            .char_indices()
            .find(|&(_, c)| !domain(c))
            .map_or(rest.len(), |(p, _)| p);
        // a sentence's full stop, a trailing hyphen or a stray mark is not part of the domain
        let host = rest[..end].trim_end_matches(|c: char| !c.is_alphanumeric());
        let labels: Vec<&str> = host.split('.').collect();
        // a top-level domain is letters (with their combining marks), never digits: `@4.5`
        let tld_char = |c: char| c.is_alphabetic() || (!c.is_ascii() && !c.is_alphanumeric());
        let address = start < sign
            && labels.len() >= 2
            && labels.iter().all(|l| !l.is_empty())
            && labels
                .last()
                .is_some_and(|t| t.chars().count() >= 2 && t.chars().all(tld_char));
        if address {
            out.push_str(&s[at..start]);
            out.push_str("[redacted]");
            at = sign + 1 + host.len();
            i = at;
        } else {
            i = sign + 1;
        }
    }
    out.push_str(&s[at..]);
    out
}

/// How far a credential value that opens a quote or a bracket is followed to find its end.
const CONTAINER_MAX: usize = 4096;

/// A credential field in text whose value opens a quote, array or object:
/// `(key_start, value_start, value_end, closed)`. The value runs to its matching close (strings
/// and escapes respected); a close that never comes, or the closing bracket of an enclosing
/// container, ends it with `closed == false`. A value still open after [`CONTAINER_MAX`] bytes
/// runs to the end of the text: what follows may be the credential, so none of it is released.
fn container_values(s: &str) -> Vec<(usize, usize, usize, bool)> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let basic = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'-';
        if !basic(b[i]) {
            i += 1;
            continue;
        }
        let ks = i;
        while i < b.len() && basic(b[i]) {
            i += 1;
        }
        let Some(lead) = assign_lead_spelling(&s[ks..i]) else {
            continue;
        };
        let mut j = i;
        let blank = |j: usize| j < b.len() && matches!(b[j], b' ' | b'\t');
        if j < b.len() && matches!(b[j], b'"' | b'\'') {
            j += 1;
        }
        while blank(j) {
            j += 1;
        }
        if j >= b.len() || !matches!(b[j], b':' | b'=') || !assigns(lead, b[j] as char) {
            continue;
        }
        j += 1;
        while blank(j) {
            j += 1;
        }
        if j >= b.len() || !matches!(b[j], b'"' | b'\'' | b'[' | b'{') {
            continue;
        }
        let vs = j;
        let limit = (vs + CONTAINER_MAX).min(b.len());
        let mut stack: Vec<u8> = Vec::new();
        let mut quote: Option<u8> = None;
        let (mut end, mut closed) = (limit, false);
        let mut k = vs;
        while k < limit {
            let c = b[k];
            if let Some(q) = quote {
                if c == b'\\' {
                    k += 1;
                } else if c == q {
                    quote = None;
                    if stack.is_empty() {
                        end = k + 1;
                        closed = true;
                        break;
                    }
                }
            } else {
                match c {
                    b'"' | b'\'' => quote = Some(c),
                    b'[' => stack.push(b']'),
                    b'{' => stack.push(b'}'),
                    b']' | b'}' => {
                        if stack.pop() != Some(c) {
                            // a bracket of an enclosing container: not ours, not consumed
                            end = k;
                            break;
                        }
                        if stack.is_empty() {
                            end = k + 1;
                            closed = true;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            k += 1;
        }
        if !closed && k >= limit && limit < b.len() {
            // the scan budget ran out inside the value: everything after it may still be the
            // credential, so the value is taken to run to the end of the text (fail closed)
            end = b.len();
        }
        let mut end = end.min(b.len());
        while !s.is_char_boundary(end) {
            end += 1;
        }
        out.push((ks, vs, end, closed));
        i = end.max(i);
    }
    out
}

/// Redact a whole quoted, array or object value after a credential field in text.
fn mask_containers(s: &str) -> String {
    let spans = container_values(s);
    if spans.is_empty() {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut at = 0;
    for (_, vs, end, _) in spans {
        out.push_str(&s[at..vs]);
        let quoted = matches!(s.as_bytes()[vs], b'"' | b'\'');
        out.push_str(
            if quoted && s[vs..end].len() > 1 && s[vs..end].ends_with(s.as_bytes()[vs] as char) {
                // keep the quotes of a scalar: "[redacted]"
                "\"[redacted]\""
            } else {
                "[redacted]"
            },
        );
        at = end;
    }
    out.push_str(&s[at..]);
    out
}

/// Header names whose whole value is a credential. A cookie header carries several `name=value`
/// pairs, so its value runs to the end of the line (or the closing quote in JSON).
const COOKIE_HEADERS: [&str; 2] = ["set-cookie", "cookie"];
/// Authorization-style headers: the scheme word (when there is one) and the credential after it.
const AUTH_HEADERS: [&str; 3] = ["proxy-authorization", "authorization", "x-api-key"];
const AUTH_SCHEMES: [&str; 8] = [
    "bearer",
    "basic",
    "digest",
    "token",
    "negotiate",
    "ntlm",
    "hoba",
    "mutual",
];

/// Where the credential of a header that starts at `i` begins and ends, if one does.
fn header_value(s: &str, lower: &str, i: usize) -> Option<(usize, usize)> {
    let b = s.as_bytes();
    if i > 0 && (b[i - 1].is_ascii_alphanumeric() || matches!(b[i - 1], b'_' | b'-')) {
        return None;
    }
    let (name, cookie) = COOKIE_HEADERS
        .iter()
        .map(|n| (*n, true))
        .chain(AUTH_HEADERS.iter().map(|n| (*n, false)))
        .find(|(n, _)| lower[i..].starts_with(n))?;
    let mut j = i + name.len();
    let blank = |b: &[u8], j: usize| j < b.len() && matches!(b[j], b' ' | b'\t');
    if j < b.len() && matches!(b[j], b'"' | b'\'') {
        j += 1;
    }
    while blank(b, j) {
        j += 1;
    }
    if j >= b.len() || !matches!(b[j], b':' | b'=') {
        return None;
    }
    j += 1;
    while blank(b, j) {
        j += 1;
    }
    let quote = (j < b.len() && matches!(b[j], b'"' | b'\'')).then(|| b[j]);
    if quote.is_some() {
        j += 1;
    }
    let start = j;
    let end = if let Some(q) = quote {
        s[start..].find(q as char).map_or(s.len(), |k| start + k)
    } else if cookie {
        s[start..].find(['\n', '\r']).map_or(s.len(), |k| start + k)
    } else {
        let word = |from: usize| {
            let from = from + s[from..].len() - s[from..].trim_start_matches([' ', '\t']).len();
            let len = s[from..]
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ','))
                .unwrap_or(s.len() - from);
            (from, from + len)
        };
        let (a, e) = word(start);
        if AUTH_SCHEMES.contains(&&lower[a..e]) && name != "x-api-key" {
            // the scheme word stays; the credential after it goes
            let (a2, e2) = word(e);
            return (e2 > a2).then_some((a2, e2));
        }
        e
    };
    (end > start).then_some((start, end))
}

/// Redact whole credential headers (`Cookie`, `Set-Cookie`, `Authorization`...) whatever the value.
fn mask_headers(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if let Some((start, end)) = header_value(s, &lower, i) {
            out.push_str(&s[i..start]);
            out.push_str("[redacted]");
            i = end;
            continue;
        }
        let c = s[i..].chars().next().unwrap_or(' ');
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// The word rules of [`mask_secrets`]; `shape` turns the generic credential-shape rule on.
fn mask_words(s: &str, shape: bool) -> String {
    const HEADER_LEADS: [&str; 2] = ["bearer", "basic"];
    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        Plain,
        Shape,
        Assign,
    }
    let value_char = |c: char| !c.is_whitespace() && !matches!(c, '"' | '\'' | ',' | ';' | ')');
    let mut out = String::with_capacity(s.len());
    let mut tok = String::new();
    let mut mode = Mode::Plain;
    let mut lead: Option<&'static str> = None;
    let mut assign = false; // an explicit `=`/`:` was seen after an assignment lead word

    let flush = |tok: &mut String,
                 out: &mut String,
                 mode: Mode,
                 lead: &mut Option<&'static str>,
                 assign: &mut bool| {
        if tok.is_empty() {
            return;
        }
        let letters = tok.chars().any(|c| c.is_ascii_alphabetic());
        let digits = tok.chars().any(|c| c.is_ascii_digit());
        let lower = tok.to_ascii_lowercase();
        let looks = shape && tok.len() >= 24 && letters && digits && !is_uuid(tok);
        let led = match (*lead, mode) {
            (_, Mode::Assign) => true,
            (Some(_), _) if LEADS.contains(&lower.as_str()) => false,
            (Some(l), _) if HEADER_LEADS.contains(&l) => tok.len() >= 12,
            (Some(_), _) => credential_shaped(tok),
            (None, _) => false,
        };
        if looks || led || has_known_prefix(tok) {
            out.push_str("[redacted]");
        } else {
            out.push_str(tok);
        }
        let next = LEADS
            .iter()
            .chain(ASSIGN_LEADS.iter())
            .copied()
            .find(|l| *l == lower.as_str())
            // `refreshToken`, `REFRESH_TOKEN`, `Refresh-Token`: other spellings of the same names
            .or_else(|| assign_lead_spelling(tok));
        *lead = next;
        *assign = false;
        tok.clear();
    };
    for c in s.chars() {
        let basic = c.is_ascii_alphanumeric() || c == '_' || c == '-';
        if tok.is_empty() {
            if assign && value_char(c) {
                mode = Mode::Assign;
                tok.push(c);
                continue;
            }
            if basic {
                mode = if lead.is_some() {
                    Mode::Shape
                } else {
                    Mode::Plain
                };
                tok.push(c);
                continue;
            }
        } else if basic
            || (mode == Mode::Shape && matches!(c, '.' | '/' | '+' | '='))
            || (mode == Mode::Assign && value_char(c))
        {
            tok.push(c);
            continue;
        }
        flush(&mut tok, &mut out, mode, &mut lead, &mut assign);
        match lead {
            Some(l) if (c == '=' || c == ':') && assigns(l, c) => assign = true,
            // separators between a lead word and its value keep the lead alive
            _ if matches!(c, ' ' | ':' | '=' | '"' | '\'') => {}
            _ => {
                lead = None;
                assign = false;
            }
        }
        out.push(c);
    }
    flush(&mut tok, &mut out, mode, &mut lead, &mut assign);
    out
}

/// The longest run a [`TextHold`] keeps back; a longer unbroken word is cut here.
pub const HOLD_MAX: usize = 512;

/// Masks streamed text chunk by chunk without letting a credential split across chunks through.
///
/// [`mask_secrets`] decides about a word from the word itself and from the lead word just before
/// it (`password=`, `Bearer`). A chunk boundary can fall inside either, so the last
/// whitespace-delimited word of what has arrived (and the lead word before it, when there is one)
/// is held back until more text or [`TextHold::flush`] arrives. What is released is always
/// masked. The hold is at most [`HOLD_MAX`] bytes.
#[derive(Debug, Default, Clone)]
pub struct TextHold {
    held: String,
    /// A credential value was cut at the hold limit: the rest of it is dropped until it ends.
    dropping: Option<CutValue>,
}

/// The rest of a credential value cut at the hold limit, still to be dropped.
#[derive(Debug, Clone)]
enum CutValue {
    /// A credential header's value: to the end of its line.
    Line,
    /// A bare assignment value or a redacted long word: to whitespace or a value terminator.
    Word,
    /// A quoted string, array or object after a credential field: to its matching close
    /// (strings and escapes respected; an enclosing container's close ends it, unconsumed).
    Container {
        stack: Vec<u8>,
        quote: Option<u8>,
        escaped: bool,
    },
}

impl CutValue {
    /// Where the value ends in `s` (the first byte that is no longer part of it), if it does.
    fn end_in(&mut self, s: &str) -> Option<usize> {
        match self {
            CutValue::Line => s.find(['\n', '\r']),
            CutValue::Word => s.find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')' | ']' | '}')
            }),
            CutValue::Container {
                stack,
                quote,
                escaped,
            } => {
                for (k, &c) in s.as_bytes().iter().enumerate() {
                    if *escaped {
                        *escaped = false;
                    } else if let Some(q) = *quote {
                        if c == b'\\' {
                            *escaped = true;
                        } else if c == q {
                            *quote = None;
                            if stack.is_empty() {
                                return Some(k + 1);
                            }
                        }
                    } else {
                        match c {
                            b'"' | b'\'' => *quote = Some(c),
                            b'[' => stack.push(b']'),
                            b'{' => stack.push(b'}'),
                            b']' | b'}' => {
                                if stack.last() != Some(&c) {
                                    // an enclosing container's close: not ours, not consumed
                                    return Some(k);
                                }
                                stack.pop();
                                if stack.is_empty() {
                                    return Some(k + 1);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                None
            }
        }
    }
}

/// Start of the text that must wait: the last word, plus the lead word before it.
fn hold_from(buf: &str) -> usize {
    let body = buf.trim_end();
    let word_start = body
        .rfind(char::is_whitespace)
        .map(|i| i + body[i..].chars().next().map_or(1, char::len_utf8))
        .unwrap_or(0);
    let is_lead = |w: &str| {
        let l = w.to_ascii_lowercase();
        LEADS.contains(&l.as_str())
            || ASSIGN_LEADS.contains(&l.as_str())
            || assign_lead_spelling(w).is_some()
    };
    // the last word may itself be a lead (`token:`); the one before it may be (`Bearer abc`)
    let mut start = word_start;
    let before = buf[..word_start]
        .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '=' | '"' | '\''));
    let w_start = before
        .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .map(|i| i + before[i..].chars().next().map_or(1, char::len_utf8))
        .unwrap_or(0);
    let w = &before[w_start..];
    if !w.is_empty() && is_lead(w) {
        start = w_start;
    }
    // A credential header (`Cookie: a=b; c=d`) is one value that runs to the end of the line, so
    // the whole line stays back until it ends.
    // A credential field whose quote, array or object is still open, or that reaches into the
    // held word, is held from its key.
    let held_from = start;
    for (ks, _, end, closed) in container_values(buf) {
        if !closed || end > held_from {
            start = start.min(ks);
        }
    }
    // the line the held text starts on: a chunk can end right after a header line's newline,
    // and the held word is still that header's value
    let line_start = buf[..start].rfind(['\n', '\r']).map_or(0, |i| i + 1);
    let line = buf[line_start..].to_ascii_lowercase();
    if COOKIE_HEADERS
        .iter()
        .chain(AUTH_HEADERS.iter())
        .any(|h| line.contains(h))
    {
        start = start.min(line_start);
    }
    start
}

impl TextHold {
    /// Take the next chunk; returns the masked text that is safe to show now (possibly empty).
    pub fn push(&mut self, text: &str) -> String {
        let text = match self.dropping.as_mut() {
            Some(d) => match d.end_in(text) {
                Some(i) => {
                    self.dropping = None;
                    &text[i..]
                }
                None => return String::new(),
            },
            None => text,
        };
        self.held.push_str(text);
        let mut cut = hold_from(&self.held);
        let mut forced = false;
        if self.held.len() - cut > HOLD_MAX {
            cut = self.held.len() - HOLD_MAX / 4;
            while !self.held.is_char_boundary(cut) {
                cut += 1;
            }
            forced = true;
        }
        let tail = self.held.split_off(cut);
        let safe = std::mem::replace(&mut self.held, tail);
        let masked = mask_secrets(&safe);
        if forced {
            // A credential value that goes on past the cut is not released: the rest of it is
            // dropped until it ends (its line, its matching close, or the end of the word).
            let cut_value = if mask_headers(&safe) != safe {
                Some(CutValue::Line)
            } else if let Some(&(_, vs, _, _)) = container_values(&safe)
                .iter()
                .find(|(_, _, end, closed)| !closed && *end >= safe.len())
            {
                let mut c = CutValue::Container {
                    stack: Vec::new(),
                    quote: None,
                    escaped: false,
                };
                // replay the value so far to know what is open at the cut
                c.end_in(&safe[vs..]).is_none().then_some(c)
            } else if masked.ends_with("[redacted]")
                && self
                    .held
                    .starts_with(|c: char| !c.is_whitespace() && !matches!(c, '"' | '\'' | ','))
            {
                Some(CutValue::Word)
            } else {
                None
            };
            if let Some(mut c) = cut_value {
                let tail = std::mem::take(&mut self.held);
                match c.end_in(&tail) {
                    Some(i) => self.held = tail[i..].to_string(),
                    None => self.dropping = Some(c),
                }
            }
        }
        masked
    }

    /// Release everything that is held, masked.
    pub fn flush(&mut self) -> String {
        mask_secrets(&std::mem::take(&mut self.held))
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// Bytes held back right now.
    pub fn len(&self) -> usize {
        self.held.len()
    }

    /// Whether what is held is one ordinary word that cannot be the start of a credential or of
    /// a lead word (`pass` of `password`, `sk` of `sk-...`): safe to release when the stream goes
    /// quiet, instead of waiting for the next piece.
    pub fn is_plain_word(&self) -> bool {
        let w = self.held.trim_end();
        if w.is_empty() || w.len() > 24 || w.contains(char::is_whitespace) {
            return false;
        }
        let punct = |c: char| matches!(c, '.' | ',' | '!' | '?' | ';' | '(' | ')');
        if !w.chars().all(|c| c.is_alphabetic() || punct(c)) {
            return false;
        }
        let lower = w.trim_matches(punct).to_lowercase();
        if lower.is_empty() {
            return true;
        }
        const PREFIXES: [&str; 8] = ["sk", "ghp", "gho", "ghu", "ghs", "github", "xox", "akia"];
        // `refreshT` and `refreshToken` are (the start of) `refresh_token` in another spelling
        let norm = key_norm(w.trim_matches(punct));
        // a credential header's name (`Cookie`, `Authorization`...) is its value's context too
        !LEADS
            .iter()
            .chain(ASSIGN_LEADS.iter())
            .chain(COOKIE_HEADERS.iter())
            .chain(AUTH_HEADERS.iter())
            .chain(PREFIXES.iter())
            .any(|l| {
                l.starts_with(lower.as_str()) || l.replace('-', "_").starts_with(norm.as_str())
            })
    }
}

/// One spelling of a field name: `refreshToken`, `refresh-token`, `REFRESH_TOKEN` and
/// `Refresh Token` all become `refresh_token`.
fn key_norm(k: &str) -> String {
    let mut n = String::with_capacity(k.len() + 4);
    let mut prev_lower = false;
    for c in k.trim().chars() {
        if c.is_ascii_uppercase() && prev_lower {
            n.push('_');
        }
        prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        n.push(if matches!(c, '-' | ' ') {
            '_'
        } else {
            c.to_ascii_lowercase()
        });
    }
    n
}

/// The assignment lead word a field name in text is a spelling of (`refreshToken` and
/// `Refresh-Token` are `refresh_token`), if it is one.
fn assign_lead_spelling(word: &str) -> Option<&'static str> {
    let n = key_norm(word);
    ASSIGN_LEADS
        .iter()
        .copied()
        .find(|l| l.replace('-', "_") == n)
}

/// Is this JSON key the name of a credential (`refresh_token`, `Cookie`, `api-key`...)?
fn credential_key(k: &str) -> bool {
    let n = key_norm(k);
    let n = n.as_str();
    ASSIGN_LEADS
        .iter()
        .chain(COOKIE_HEADERS.iter())
        .chain(AUTH_HEADERS.iter())
        .any(|l| l.replace('-', "_") == n)
        || n.ends_with("_token")
        || n.ends_with("_secret")
        || n.ends_with("_password")
        || n.ends_with("_api_key")
}

/// `mask_secrets` over every string in a JSON value; a value under a credential-named key is
/// redacted whatever its shape (a bare UUID refresh token included).
pub fn mask_value(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(mask_secrets(s)),
        Value::Array(a) => Value::Array(a.iter().map(mask_value).collect()),
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, v)| {
                    let masked = match v {
                        Value::Null | Value::Bool(_) => v.clone(),
                        // a credential-named key: the whole value goes, array or object included
                        _ if credential_key(k) => Value::String("[redacted]".into()),
                        _ => mask_value(v),
                    };
                    (k.clone(), masked)
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

/// One field of a projection of an untrusted config file (`~/.grok/config.toml`): `Some` when its
/// value has the wanted shape, else `None`. A value of another shape is skipped and never fails
/// the rest of the file, and keys a projection does not name are skipped by serde as they are
/// read, so a header token or an API key elsewhere in the file is never kept in a value. Meant
/// for tree-shaped formats (TOML), where a value that fails part-way is already its own subtree.
#[derive(Debug)]
pub struct Lenient<T>(pub Option<T>);

impl<T> Default for Lenient<T> {
    fn default() -> Self {
        Lenient(None)
    }
}

impl<'de, T: serde::Deserialize<'de>> serde::Deserialize<'de> for Lenient<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::{value, Error, MapAccess, SeqAccess, Visitor};
        struct V<T>(std::marker::PhantomData<T>);
        impl<'de, T: serde::Deserialize<'de>> Visitor<'de> for V<T> {
            type Value = Option<T>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("any value")
            }
            fn visit_bool<E: Error>(self, v: bool) -> Result<Option<T>, E> {
                Ok(T::deserialize(value::BoolDeserializer::<E>::new(v)).ok())
            }
            fn visit_i64<E: Error>(self, v: i64) -> Result<Option<T>, E> {
                Ok(T::deserialize(value::I64Deserializer::<E>::new(v)).ok())
            }
            fn visit_u64<E: Error>(self, v: u64) -> Result<Option<T>, E> {
                Ok(T::deserialize(value::U64Deserializer::<E>::new(v)).ok())
            }
            fn visit_f64<E: Error>(self, v: f64) -> Result<Option<T>, E> {
                Ok(T::deserialize(value::F64Deserializer::<E>::new(v)).ok())
            }
            fn visit_str<E: Error>(self, v: &str) -> Result<Option<T>, E> {
                Ok(T::deserialize(value::StrDeserializer::<E>::new(v)).ok())
            }
            fn visit_string<E: Error>(self, v: String) -> Result<Option<T>, E> {
                Ok(T::deserialize(value::StringDeserializer::<E>::new(v)).ok())
            }
            fn visit_none<E: Error>(self) -> Result<Option<T>, E> {
                Ok(None)
            }
            fn visit_unit<E: Error>(self) -> Result<Option<T>, E> {
                Ok(None)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, s: A) -> Result<Option<T>, A::Error> {
                Ok(T::deserialize(value::SeqAccessDeserializer::new(s)).ok())
            }
            fn visit_map<A: MapAccess<'de>>(self, m: A) -> Result<Option<T>, A::Error> {
                Ok(T::deserialize(value::MapAccessDeserializer::new(m)).ok())
            }
        }
        d.deserialize_any(V(std::marker::PhantomData)).map(Lenient)
    }
}

/// Clean every string (keys and values) in a JSON value.
pub fn clean_value(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(clean(s)),
        Value::Array(a) => Value::Array(a.iter().map(clean_value).collect()),
        Value::Object(m) => {
            Value::Object(m.iter().map(|(k, v)| (clean(k), clean_value(v))).collect())
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_escape_sequences_and_controls() {
        let evil = "ok\u{1b}]52;c;aGk=\u{7}\u{1b}]0;title\u{7}\u{9b}31m end\u{202E}x\nnext";
        let c = clean(evil);
        assert!(!c.chars().any(|ch| ch.is_control()));
        assert!(!c.contains('\u{202E}'));
        assert!(c.starts_with("ok") && c.contains("end"));
    }

    #[test]
    fn redacts_banned_ids_in_json() {
        let b = crate::denylist::BANNED_FAMILY;
        let v = serde_json::json!({"agentInfo": {"name": format!("{b}-acp"), "ok": "fine\u{1b}"}, "list": [format!("{b}-flash")]});
        let c = clean_value(&v).to_string();
        assert!(!crate::denylist::is_banned(&c));
        assert!(c.contains("fine"));
        assert!(!c.contains('\u{1b}'));
    }

    #[test]
    fn clean_text_keeps_layout_only() {
        assert_eq!(clean_text("a\nb\tc\u{1b}[0m\r\u{7}"), "a\nb\tc[0m");
    }

    #[test]
    fn masks_credential_shaped_tokens_only() {
        let t = mask_secrets("auth failed for sk-or-v1-0123456789abcdef0123456789abcdef at /tmp/some-long-directory-name-without-digits");
        assert!(!t.contains("0123456789abcdef"), "{t}");
        assert!(
            t.contains("[redacted]") && t.contains("auth failed") && t.contains("without-digits")
        );
    }

    #[test]
    fn masks_what_follows_a_bearer_word_and_spares_uuids() {
        let t = mask_secrets("Authorization: Bearer abcdefghijklmn and session 3060f0ac-1477-4a18-aac0-e235c57aeb67 ok");
        assert!(!t.contains("abcdefghijklmn"), "{t}");
        assert!(t.contains("3060f0ac-1477-4a18-aac0-e235c57aeb67"), "{t}");
        assert_eq!(mask_secrets("the key is short"), "the key is short");
    }

    #[test]
    fn ordinary_words_after_a_lead_word_pass_through() {
        for t in [
            "the key point is clear",
            "the key requirements are listed below",
            "the key InternationalizationConsiderations matter",
            "password management strategies",
            "my token implementation details",
            "the secret to good-looking-tables-without-digits",
            "keep the key. Then rotate everything",
            "Reply with exactly: pong",
        ] {
            assert_eq!(mask_secrets(t), t);
        }
    }

    #[test]
    fn credential_shaped_values_after_a_lead_word_and_known_prefixes_are_masked() {
        for (t, secret) in [
            (
                "the key is a1b2c3d4e5f6a7b8c9d0e1f2",
                "a1b2c3d4e5f6a7b8c9d0e1f2",
            ),
            ("token: Zm9vYmFy+L2Jhci9iYXo0Mg==", "Zm9vYmFy"),
            ("password=Tr0ub4dor.and.3.horses", "Tr0ub4dor"),
            ("use sk-abcdefghijkl please", "sk-abcdefghijkl"),
            (
                "ghp_abcdefghijklmnop1234 leaked",
                "ghp_abcdefghijklmnop1234",
            ),
            ("slack xoxb-123-456-abcdef", "xoxb-123-456-abcdef"),
            ("aws AKIAIOSFODNN7EXAMPLE here", "AKIAIOSFODNN7EXAMPLE"),
            ("Authorization: Bearer abcdefghijklmn", "abcdefghijklmn"),
        ] {
            let m = mask_secrets(t);
            assert!(
                m.contains("[redacted]") && !m.contains(secret),
                "{t} -> {m}"
            );
        }
        // too short, or one character class: not a credential
        assert_eq!(mask_secrets("the key a1b2c3"), "the key a1b2c3");
        assert_eq!(
            mask_secrets("the token abcdefghijklmnopqrstu"),
            "the token abcdefghijklmnopqrstu"
        );
    }

    #[test]
    fn explicit_assignments_are_masked_whatever_the_value() {
        for (t, secret) in [
            ("password=correcthorsebatterystaple", "correcthorse"),
            ("password=abcdefghijk123", "abcdefghijk123"),
            ("passwd: hunter2", "hunter2"),
            ("secret=abc", "abc"),
            ("api_key=xyz", "xyz"),
            ("export TOKEN=short1 && run", "short1"),
            ("token: expired", "expired"),
            ("key=plain", "plain"),
            ("db password=p@ss!w0rd, then", "p@ss!w0rd"),
            ("{\"password\": \"letmein\"}", "letmein"),
        ] {
            let m = mask_secrets(t);
            assert!(
                m.contains("[redacted]") && !m.contains(secret),
                "{t} -> {m}"
            );
        }
        // the text around the value survives
        assert_eq!(
            mask_secrets("run it, password=abc then go"),
            "run it, password=[redacted] then go"
        );
        // prose with the same words, no assignment: untouched
        assert_eq!(
            mask_secrets("the password is hard to remember"),
            "the password is hard to remember"
        );
        assert_eq!(mask_secrets("key: point"), "key: point");
        assert_eq!(mask_secrets("a secret plan"), "a secret plan");
    }

    #[test]
    fn credential_headers_and_fields_are_masked_whatever_the_value_shape() {
        let uuid = "3060f0ac-1477-4a18-aac0-e235c57aeb67";
        for (t, secret) in [
            ("upstream said Cookie: session=abc123; theme=dark", "abc123"),
            ("Set-Cookie: sid=zzz999; Path=/; HttpOnly", "zzz999"),
            ("{\"Cookie\": \"session=fake1; a=b\"}", "fake1"),
            ("Authorization: Basic ZmFrZTpmYWtl", "ZmFrZTpmYWtl"),
            ("authorization: fakeopaque", "fakeopaque"),
            (
                "Authorization: Bearer fake-bearer-value",
                "fake-bearer-value",
            ),
            (&format!("refresh_token={uuid}"), uuid),
            (&format!("{{\"refresh_token\": \"{uuid}\"}}"), uuid),
            ("access_token=abc", "abc"),
            ("access-token: abc", "abc"),
            ("api_key=xyz", "xyz"),
            ("client_secret=hush", "hush"),
            ("password: hush2", "hush2"),
            ("X-Api-Key: fakekey1", "fakekey1"),
            ("sessionid=fakesess", "fakesess"),
        ] {
            let m = mask_secrets(t);
            assert!(
                m.contains("[redacted]") && !m.contains(secret),
                "{t} -> {m}"
            );
        }
        // a plain UUID elsewhere stays
        let m = mask_secrets(&format!("session {uuid} ended"));
        assert!(m.contains(uuid), "{m}");
        // JSON keys: the value is masked by its key, not its shape
        let v = mask_value(&serde_json::json!({
            "refresh_token": uuid, "Cookie": "a=b", "id": uuid, "n": {"api_key": "k"}
        }));
        assert_eq!(v["refresh_token"], "[redacted]");
        assert_eq!(v["Cookie"], "[redacted]");
        assert_eq!(v["n"]["api_key"], "[redacted]");
        assert_eq!(v["id"], uuid);
    }

    #[test]
    fn identifiers_skip_only_the_shape_rule_and_lose_their_emails() {
        let long = "claude-rocco-qwen38-flash-next-uncensored";
        // the shape rule alone would mask this model
        assert_eq!(mask_secrets(long), "[redacted]");
        for keep in [
            long,
            "gemini-4-hydrogen-medium",
            "rocco · rocco · claude-rocco-qwen38-flash-next-uncensored",
            "qwen3-coder-plus(openai)",
            "Gemini 4 Hydrogen (Medium)",
            // a version after `@` is not an email domain
            "claude-sonnet-4@20250514",
        ] {
            assert_eq!(mask_identifier(keep), keep);
        }
        for (t, secret) in [
            ("Authorization: Bearer FAKE-BEARER-1", "FAKE-BEARER-1"),
            ("token:FAKEsecret123", "FAKEsecret123"),
            ("api_key=FAKE-KEY-2", "FAKE-KEY-2"),
            ("Cookie: sid=FAKE-COOKIE-3", "FAKE-COOKIE-3"),
            ("sk-FAKEFAKEFAKEFAKE1234", "sk-FAKE"),
            ("by a@example.test.", "a@example.test"),
            ("by jörg@exämple.test", "jörg"),
        ] {
            let m = mask_identifier(t);
            assert!(
                m.contains("[redacted]") && !m.contains(secret),
                "{t} -> {m}"
            );
        }
        assert_eq!(
            mask_emails("mail a.b+c@example.test. Then x@y and v@1.2"),
            "mail [redacted]. Then x@y and v@1.2"
        );
    }

    #[test]
    fn an_email_beside_unicode_punctuation_is_masked_and_the_punctuation_stays() {
        // the domain scan took every non-ASCII byte as a letter, so a closing curly quote became
        // part of the top-level domain, which then failed the letters-only check: the whole
        // address was kept
        for (t, want) in [
            ("Shared by “a@example.test”", "Shared by “[redacted]”"),
            ("Shared by ‘a@example.test’", "Shared by ‘[redacted]’"),
            ("a@example.test—shared", "[redacted]—shared"),
            ("owner – a@example.test – team", "owner – [redacted] – team"),
            ("«a@example.test»", "«[redacted]»"),
            ("‹a@example.test›", "‹[redacted]›"),
            ("邮箱：a@example.test。", "邮箱：[redacted]。"),
            ("「a@example.test」、", "「[redacted]」、"),
            ("（a@example.test）", "（[redacted]）"),
            ("a@example.test… more", "[redacted]… more"),
            ("rocco · a@example.test·x", "rocco · [redacted]·x"),
            ("a@example.test🙂", "[redacted]🙂"),
            ("संपर्क@डाटामेल.भारत।", "[redacted]।"),
            // decomposed accents (a letter plus a combining mark) stay inside the address
            ("by jo\u{308}rg@exa\u{308}mple.test.", "by [redacted]."),
            // at the very end of the text
            ("shared by a@example.test", "shared by [redacted]"),
            ("“shared by” jörg@exämple.test", "“shared by” [redacted]"),
        ] {
            assert_eq!(mask_emails(t), want, "mask_emails({t})");
            assert_eq!(mask_identifier(t), want, "mask_identifier({t})");
        }
        // a version after `@` is still not an address
        for keep in [
            "claude-sonnet-4@20250514",
            "“claude-sonnet-4@20250514”",
            "x@y",
        ] {
            assert_eq!(mask_identifier(keep), keep);
        }
    }

    #[test]
    fn truncates() {
        assert_eq!(clean_trunc("abcdef", 3), "abc…");
    }

    /// Run `text` through a hold in the given pieces and join what comes out.
    fn streamed(pieces: &[&str]) -> String {
        let mut h = TextHold::default();
        let mut out = String::new();
        for p in pieces {
            out.push_str(&h.push(p));
            assert!(h.len() <= HOLD_MAX);
        }
        out.push_str(&h.flush());
        out
    }

    #[test]
    fn a_credential_split_at_any_byte_never_comes_out_whole_or_in_part() {
        let key = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789";
        let texts = [
            ("the config says password=hunter2 and then ends", "hunter2"),
            (
                "export API_KEY=Zm9vYmFyYmF6cXV4MTIzNDU2 now",
                "Zm9vYmFyYmF6",
            ),
            (
                "Authorization: Bearer abcdefghijklmnopqrstuv end",
                "abcdefghijkl",
            ),
            ("token : s3cretValue99 done", "s3cretValue99"),
            (&format!("found {key} in the file"), "abcdefghijkl"),
            ("password = \"Tr0ub4dor3horses\" ok", "Tr0ub4dor3"),
        ];
        for (text, secret) in texts {
            // the whole text in one piece is the reference
            assert!(!mask_secrets(text).contains(secret), "{text}");
            for i in 0..=text.len() {
                if !text.is_char_boundary(i) {
                    continue;
                }
                let got = streamed(&[&text[..i], &text[i..]]);
                assert!(!got.contains(secret), "split at {i} leaked: {got}");
                assert!(got.contains("[redacted]"), "split at {i}: {got}");
            }
            // and three pieces, one char at a time
            let chars: Vec<String> = text.chars().map(|c| c.to_string()).collect();
            let refs: Vec<&str> = chars.iter().map(String::as_str).collect();
            let got = streamed(&refs);
            assert!(!got.contains(secret), "char by char leaked: {got}");
            assert_eq!(got, mask_secrets(text), "char by char differs");
        }
    }

    #[test]
    fn plain_prose_streams_through_unchanged_and_the_hold_is_one_word() {
        let text = "Reading the file now.\nThe key point is that nothing here is secret.\n";
        assert_eq!(streamed(&[text]), text);
        let chars: Vec<String> = text.chars().map(|c| c.to_string()).collect();
        let refs: Vec<&str> = chars.iter().map(String::as_str).collect();
        assert_eq!(streamed(&refs), text);
        let mut h = TextHold::default();
        let out = h.push("alpha beta gamma");
        assert_eq!(out, "alpha beta ");
        assert_eq!(h.len(), "gamma".len());
        // a very long unbroken run is cut instead of held without bound
        let mut h = TextHold::default();
        h.push(&"a".repeat(5 * HOLD_MAX));
        assert!(h.len() <= HOLD_MAX);
    }

    #[test]
    fn a_header_in_one_chunk_or_across_chunks_never_streams_out() {
        for text in [
            "x Cookie: session=FAKE-COOKIE-123; theme=dark\nnext line",
            "Set-Cookie: sid=FAKE-COOKIE-123; Path=/\n",
            "{\"Cookie\": \"session=FAKE-COOKIE-123; a=b\"} tail",
            "Authorization: Basic RkFLRS1DT09LSUUtMTIz\nok",
            "authorization: FAKEOPAQUE123\nok",
        ] {
            let secret = ["FAKE-COOKIE-123", "RkFLRS1DT09LSUUtMTIz", "FAKEOPAQUE123"];
            let ok = |got: &str, how: &str| {
                assert!(
                    secret.iter().all(|s| !got.contains(s)) && got.contains("[redacted]"),
                    "{how}: {text:?} -> {got:?}"
                );
            };
            ok(&streamed(&[text]), "one chunk");
            for i in 0..=text.len() {
                if text.is_char_boundary(i) {
                    ok(&streamed(&[&text[..i], &text[i..]]), &format!("split {i}"));
                }
            }
            let chars: Vec<String> = text.chars().map(|c| c.to_string()).collect();
            let refs: Vec<&str> = chars.iter().map(String::as_str).collect();
            ok(&streamed(&refs), "char by char");
        }
        // a header value longer than the hold is still never released
        let mut h = TextHold::default();
        let mut out = h.push("Cookie: ");
        for _ in 0..40 {
            out.push_str(&h.push("session=FAKE-COOKIE-123; "));
        }
        out.push_str(&h.push("\nafter the header\n"));
        out.push_str(&h.flush());
        assert!(!out.contains("FAKE-COOKIE-123"), "{out}");
        assert!(out.contains("after the header"), "{out}");
    }

    #[test]
    fn credential_keys_match_in_every_spelling_and_redact_whole_containers() {
        let v = mask_value(&serde_json::json!({
            "refreshToken": "FAKE-REFRESH-456", "accessToken": "FAKE-A", "idToken": "FAKE-I",
            "sessionId": "FAKE-S", "clientSecret": ["FAKE-C1", {"x": "FAKE-C2"}],
            "apiKey": {"v": "FAKE-K"}, "API-KEY": "FAKE-K2", "Refresh-Token": "FAKE-R2",
            "REFRESH_TOKEN": "FAKE-R3", "Set-Cookie": ["a=FAKE-SC"],
            "tokenCount": 5, "model": "m", "list": ["fine"]
        }))
        .to_string();
        for s in [
            "FAKE-REFRESH",
            "FAKE-A",
            "FAKE-I",
            "FAKE-S",
            "FAKE-C1",
            "FAKE-C2",
            "FAKE-K",
            "FAKE-R2",
            "FAKE-R3",
            "FAKE-SC",
        ] {
            assert!(!v.contains(s), "{s} in {v}");
        }
        assert!(v.contains("\"tokenCount\":5") && v.contains("fine"), "{v}");
    }

    #[test]
    fn credential_fields_in_text_match_in_every_spelling() {
        // error text often carries an agent's JSON as a string: its field names come in any spelling
        for (text, secret) in [
            (
                r#"{"refreshToken": "FAKE-REFRESH-789"}"#,
                "FAKE-REFRESH-789",
            ),
            (r#"{"accessToken":"FAKE-ACCESS-1"}"#, "FAKE-ACCESS-1"),
            (r#"{"idToken": "FAKE-ID-2"}"#, "FAKE-ID-2"),
            (r#"{"clientSecret": "FAKE-CS-3"}"#, "FAKE-CS-3"),
            (r#"{"apiKey": "FAKE-AK-4"}"#, "FAKE-AK-4"),
            ("sessionId=FAKE-SID-5", "FAKE-SID-5"),
            ("REFRESH_TOKEN: FAKE-RT-6", "FAKE-RT-6"),
            ("Refresh-Token = FAKE-RT-7", "FAKE-RT-7"),
        ] {
            let m = mask_secrets(text);
            assert!(!m.contains(secret), "{secret} survived in {m}");
            assert!(m.contains("[redacted]"), "{m}");
        }
        // prose and ordinary fields are untouched
        for keep in [
            "the refresh token expired, sign in again",
            r#"{"tokenCount": 5, "modelId": "fake-model-1"}"#,
        ] {
            assert_eq!(mask_secrets(keep), keep);
        }
    }

    const STREAM_CASES: [(&str, &str); 4] = [
        ("refreshToken: short1", "short1"),
        (r#"{"accessToken":"short2"}"#, "short2"),
        ("REFRESH_TOKEN=short3 done", "short3"),
        ("Refresh-Token = short4 done", "short4"),
    ];

    #[test]
    fn camel_case_assignments_stay_with_their_value_at_every_split() {
        for (text, secret) in STREAM_CASES {
            let ok = |got: &str, how: &str| {
                assert!(
                    !got.contains(secret) && got.contains("[redacted]"),
                    "{how}: {text:?} -> {got:?}"
                );
            };
            ok(&streamed(&[text]), "one chunk");
            for i in 0..=text.len() {
                if text.is_char_boundary(i) {
                    ok(&streamed(&[&text[..i], &text[i..]]), &format!("split {i}"));
                }
            }
            let chars: Vec<String> = text.chars().map(|c| c.to_string()).collect();
            let refs: Vec<&str> = chars.iter().map(String::as_str).collect();
            ok(&streamed(&refs), "char by char");
        }
    }

    const CONTAINER_CASES: [(&str, &[&str]); 5] = [
        (
            r#"upstream said {"refreshToken":["short1","short2"]} and quit"#,
            &["short1", "short2"],
        ),
        (r#"error {"refresh_token":{"a":"short3"}} end"#, &["short3"]),
        (
            r#"error { "accessToken" : [ "short4" , "short5" ] } end"#,
            &["short4", "short5"],
        ),
        (
            r#"x {"password": "short6 with spaces"} y"#,
            &["short6", "spaces"],
        ),
        (r#"x {"secret":["a]b","short7"]} y"#, &["short7"]),
    ];

    #[test]
    fn embedded_credential_containers_in_text_are_redacted_whole() {
        for (text, secrets) in CONTAINER_CASES {
            let m = mask_secrets(text);
            for s in secrets {
                assert!(!m.contains(s), "{s} survived in {m}");
            }
            assert!(m.contains("[redacted]"), "{m}");
            // the enclosing text after the value is intact
            assert!(
                m.trim_end().ends_with("end")
                    || m.trim_end().ends_with("quit")
                    || m.trim_end().ends_with('y'),
                "{m}"
            );
            // the same text inside error.data.details, through mask_value
            let v =
                mask_value(&serde_json::json!({"error": {"data": {"details": text}}})).to_string();
            for s in secrets {
                assert!(!v.contains(s), "{s} survived in {v}");
            }
            // streamed at every split
            for i in 0..=text.len() {
                if text.is_char_boundary(i) {
                    let got = streamed(&[&text[..i], &text[i..]]);
                    for s in secrets {
                        assert!(!got.contains(s), "split {i}: {s} in {got:?}");
                    }
                }
            }
            let chars: Vec<String> = text.chars().map(|c| c.to_string()).collect();
            let refs: Vec<&str> = chars.iter().map(String::as_str).collect();
            let got = streamed(&refs);
            for s in secrets {
                assert!(!got.contains(s), "char by char: {s} in {got:?}");
            }
        }
        for keep in [
            "the refresh token expired, sign in again",
            r#"{"tokenCount": 5}"#,
            r#"{"modelId": "fake-model-1"}"#,
            r#"{"items": ["a", "b"], "tokenCount": 5}"#,
        ] {
            assert_eq!(mask_secrets(keep), keep);
            assert_eq!(streamed(&[keep]), keep);
        }
    }

    #[test]
    fn a_credential_value_cut_at_the_hold_limit_is_dropped_to_its_end() {
        // letters only: the shape rule alone would not catch what is left after the cut
        let long = "q".repeat(3 * HOLD_MAX);
        for text in [
            format!("x {{\"refreshToken\":\"{long}\"}} done"),
            format!("x {{\"refresh_token\":[\"{long}\",\"{long}\"]}} done"),
            format!("x {{\"idToken\": {{\"a\": \"{long} with spaces {long}\"}}}} done"),
            format!("x password={long} done"),
        ] {
            for size in [7, 50, 200, 1000] {
                let mut h = TextHold::default();
                let mut out = String::new();
                let b = text.as_bytes();
                let mut i = 0;
                while i < b.len() {
                    let e = (i + size).min(b.len());
                    out.push_str(&h.push(&text[i..e]));
                    i = e;
                }
                out.push_str(&h.flush());
                assert!(!out.contains("qqqqqqqq"), "chunks of {size} leaked: {out}");
                assert!(
                    out.contains("done"),
                    "chunks of {size} lost the text after the value: {out}"
                );
            }
        }
    }

    #[test]
    fn a_credential_container_longer_than_the_scan_limit_never_releases_its_rest() {
        let pads = vec!["\"pad\""; 700].join(",");
        let text = format!(
            "upstream said {{\"error\":{{\"data\":{{\"refreshToken\":[{pads},\"short1\"]}}}}}} after"
        );
        assert!(text.len() > CONTAINER_MAX);
        // static error text, and the same as one detail string in a JSON value
        let m = mask_secrets(&text);
        assert!(
            !m.contains("short1"),
            "{}",
            m.chars().rev().take(120).collect::<String>()
        );
        let v = mask_value(&serde_json::json!({ "details": text }));
        assert!(!v.to_string().contains("short1"));
        // one streamed chunk larger than the limit, and the same in small chunks
        for size in [text.len(), 4000, 333] {
            let mut h = TextHold::default();
            let mut out = String::new();
            let mut i = 0;
            while i < text.len() {
                let e = (i + size).min(text.len());
                out.push_str(&h.push(&text[i..e]));
                i = e;
            }
            out.push_str(&h.flush());
            assert!(!out.contains("short1"), "chunks of {size}");
        }
    }
}
