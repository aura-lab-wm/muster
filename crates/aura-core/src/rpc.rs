//! Hand-rolled newline-delimited JSON-RPC 2.0, as ACP, Codex app-server and Claude's
//! stream-json use it over stdio. One JSON value per line.

use serde_json::{json, Value};

/// A request line (with the trailing newline).
pub fn request(id: u64, method: &str, params: Value) -> String {
    format!(
        "{}\n",
        json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
    )
}

/// A notification line (no id).
pub fn notification(method: &str, params: Value) -> String {
    format!(
        "{}\n",
        json!({"jsonrpc": "2.0", "method": method, "params": params})
    )
}

/// A success response to an agent-initiated request.
pub fn response(id: &Value, result: Value) -> String {
    format!(
        "{}\n",
        json!({"jsonrpc": "2.0", "id": id, "result": result})
    )
}

/// An error response to an agent-initiated request.
pub fn error_response(id: &Value, code: i64, message: &str) -> String {
    format!(
        "{}\n",
        json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
    )
}

pub const METHOD_NOT_FOUND: i64 = -32601;

/// One decoded frame.
#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    Response {
        id: Value,
        result: Option<Value>,
        error: Option<Value>,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    /// A JSON object that is not JSON-RPC (Claude's stream-json events are these).
    Other(Value),
}

/// Why a line was not a frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotJson;

/// Decode one line. Err means the line was not a JSON object at all (stray text).
pub fn parse_line(line: &[u8]) -> Result<Frame, NotJson> {
    let text = std::str::from_utf8(line).map_err(|_| NotJson)?.trim();
    if text.is_empty() {
        return Err(NotJson);
    }
    let v: Value = serde_json::from_str(text).map_err(|_| NotJson)?;
    let Some(obj) = v.as_object() else {
        return Err(NotJson);
    };
    let method = obj
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_string);
    let id = obj.get("id").cloned().filter(|i| !i.is_null());
    let params = obj.get("params").cloned().unwrap_or(Value::Null);
    Ok(match (method, id) {
        (Some(method), Some(id)) => Frame::Request { id, method, params },
        (Some(method), None) => Frame::Notification { method, params },
        (None, Some(id)) if obj.contains_key("result") || obj.contains_key("error") => {
            Frame::Response {
                id,
                result: obj.get("result").cloned(),
                error: obj.get("error").cloned(),
            }
        }
        _ => Frame::Other(v),
    })
}

/// Splits a byte stream into lines, however the reads are chunked. A line longer than `cap`
/// is cut and flagged, so one hostile line cannot grow memory without bound.
#[derive(Debug, Default)]
pub struct LineBuf {
    cur: Vec<u8>,
    cap: usize,
    pub truncated: bool,
}

impl LineBuf {
    pub fn new(cap: usize) -> Self {
        LineBuf {
            cur: Vec::new(),
            cap,
            truncated: false,
        }
    }

    /// Feed bytes; get back every complete line (without its `\n`).
    pub fn push(&mut self, chunk: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for &b in chunk {
            if b == b'\n' {
                out.push(std::mem::take(&mut self.cur));
            } else if self.cur.len() < self.cap {
                self.cur.push(b);
            } else {
                self.truncated = true;
            }
        }
        out
    }

    /// The unterminated tail at end of stream, if any.
    pub fn finish(&mut self) -> Option<Vec<u8>> {
        if self.cur.is_empty() {
            None
        } else {
            Some(std::mem::take(&mut self.cur))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_is_one_line_of_jsonrpc_2() {
        let l = request(7, "initialize", json!({"protocolVersion": 1}));
        assert!(l.ends_with('\n') && l.matches('\n').count() == 1);
        let v: Value = serde_json::from_str(l.trim()).unwrap();
        assert_eq!(v["jsonrpc"], "2.0");
        assert_eq!(v["id"], 7);
        assert_eq!(v["method"], "initialize");
        assert_eq!(v["params"]["protocolVersion"], 1);
    }

    #[test]
    fn classifies_frames() {
        assert!(matches!(
            parse_line(br#"{"jsonrpc":"2.0","id":1,"result":{"a":1}}"#),
            Ok(Frame::Response { .. })
        ));
        assert!(matches!(
            parse_line(br#"{"id":1,"error":{"code":-1,"message":"x"}}"#),
            Ok(Frame::Response { .. })
        ));
        assert!(matches!(
            parse_line(br#"{"jsonrpc":"2.0","id":"a","method":"fs/read_text_file","params":{}}"#),
            Ok(Frame::Request { .. })
        ));
        assert!(matches!(
            parse_line(br#"{"jsonrpc":"2.0","method":"session/update"}"#),
            Ok(Frame::Notification { .. })
        ));
        assert!(matches!(
            parse_line(br#"{"type":"system","subtype":"init"}"#),
            Ok(Frame::Other(_))
        ));
    }

    #[test]
    fn rejects_stray_text() {
        for l in [
            &b"Loading..."[..],
            b"",
            b"   ",
            b"[1,2]",
            b"\xff\xfe",
            b"{not json",
        ] {
            assert_eq!(
                parse_line(l),
                Err(NotJson),
                "{:?}",
                String::from_utf8_lossy(l)
            );
        }
    }

    #[test]
    fn framing_survives_any_chunking() {
        let stream = b"{\"a\":1}\nGARBAGE\n{\"b\":2}\n{\"c\":3}";
        for size in 1..=stream.len() {
            let mut lb = LineBuf::new(1024);
            let mut lines = Vec::new();
            for ch in stream.chunks(size) {
                lines.extend(lb.push(ch));
            }
            lines.extend(lb.finish());
            assert_eq!(lines.len(), 4, "chunk size {size}");
            assert_eq!(lines[1], b"GARBAGE");
            assert_eq!(lines[3], b"{\"c\":3}");
        }
    }

    #[test]
    fn long_line_is_capped_and_flagged() {
        let mut lb = LineBuf::new(8);
        let lines = lb.push(b"0123456789abcdef\nok\n");
        assert_eq!(lines[0], b"01234567");
        assert_eq!(lines[1], b"ok");
        assert!(lb.truncated);
    }

    #[test]
    fn response_echoes_the_id_and_carries_the_result() {
        let l = response(&json!(7), json!({"outcome": {"outcome": "cancelled"}}));
        let v: Value = serde_json::from_str(l.trim()).unwrap();
        assert_eq!(
            (v["id"].clone(), v["result"]["outcome"]["outcome"].clone()),
            (json!(7), json!("cancelled"))
        );
    }

    #[test]
    fn error_response_echoes_the_id() {
        let l = error_response(&json!("abc"), METHOD_NOT_FOUND, "no");
        let v: Value = serde_json::from_str(l.trim()).unwrap();
        assert_eq!(v["id"], "abc");
        assert_eq!(v["error"]["code"], -32601);
    }
}
