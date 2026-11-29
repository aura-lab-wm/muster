//! `muster sessions statusline <id> [--cols N]`: the rows of the user's own Claude Code status
//! line command for a recorded session. The same code as `GET /api/v1/sessions/{id}/statusline`
//! (`muster_server::statusline_report`): the command comes only from the `statusLine` setting, the
//! input is rebuilt from the session's transcript, and the output keeps SGR colours only.

use anyhow::Result;
use std::process::ExitCode;

pub fn session_statusline(query: &str, cols: u32, json: bool) -> Result<ExitCode> {
    let home = muster_core::paths::muster_home();
    let id = crate::sessions::resolve_session(&home, query)?;
    let v = muster_server::statusline_report(&home, &muster_core::paths::home(), &id, cols)
        .map_err(|e| anyhow::anyhow!(e))?;
    if json {
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else if v["supported"] != true {
        eprintln!(
            "no status line: {}",
            v["reason"].as_str().unwrap_or("unsupported")
        );
        return Ok(ExitCode::FAILURE);
    } else if let Some(e) = v["error"].as_str() {
        eprintln!("the status line command failed: {e}");
        return Ok(ExitCode::FAILURE);
    } else {
        println!("{}", v["ansi"].as_str().unwrap_or(""));
    }
    Ok(ExitCode::SUCCESS)
}
