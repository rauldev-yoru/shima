//! Plugin protocol v1 (spec: `docs/plugin-protocol.md`): JSON-RPC 2.0, one message per line
//! (NDJSON, like MCP stdio). stdout carries only protocol, stderr only logs; no batches; at most
//! [`MAX_LINE`] bytes per line in both directions. Shared by the host, the conformance runner and
//! the Rust SDK.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::Read;

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_LINE: usize = 256 * 1024;

pub const INITIALIZE_TIMEOUT_MS: i64 = 10_000;
/// Any other request (e.g. a plugin's `alert/raise`).
pub const REQUEST_TIMEOUT_MS: i64 = 15_000;
pub const PING_TIMEOUT_MS: i64 = 5_000;
pub const SHUTDOWN_TIMEOUT_MS: i64 = 2_000;
/// The host pings only after this long without any line from the plugin.
pub const PING_IDLE_MS: i64 = 60_000;

/// JSON-RPC 2.0 codes plus Shima's own (application range).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    Parse = -32700,
    InvalidRequest = -32600,
    MethodNotFound = -32601,
    InvalidParams = -32602,
    RequestCancelled = -32800,
    PermissionDenied = -32001,
    NotInitialized = -32002,
    RateLimited = -32003,
    PayloadTooLarge = -32004,
    /// A host service failed (e.g. the secret store could not decrypt).
    Unavailable = -32005,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self { code: code as i64, message: message.into(), data: None }
    }

    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }

    pub fn is(&self, code: Code) -> bool {
        self.code == code as i64
    }
}

/// One decoded line. `params` is `null` when absent.
#[derive(Clone, Debug, PartialEq)]
pub enum Msg {
    Request { id: Value, method: String, params: Value },
    Notification { method: String, params: Value },
    Response { id: Value, result: Result<Value, RpcError> },
}

/// Decode one line. `Err` carries the id to answer with (`null` when unknown) and the error.
pub fn parse(line: &[u8]) -> Result<Msg, (Value, RpcError)> {
    let v: Value = serde_json::from_slice(line).map_err(|e| (Value::Null, RpcError::new(Code::Parse, e.to_string())))?;
    let invalid = |id: Value, why: &str| Err((id, RpcError::new(Code::InvalidRequest, why)));
    let Value::Object(mut m) = v else {
        return invalid(Value::Null, if v.is_array() { "batches are not supported" } else { "not an object" });
    };
    let id = m.remove("id");
    if m.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return invalid(id.unwrap_or_default(), "jsonrpc must be \"2.0\"");
    }
    // Ids are strings or integers (null and fractions are discouraged by JSON-RPC 2.0).
    if id.as_ref().is_some_and(|i| !(i.is_string() || i.is_i64() || i.is_u64())) {
        return invalid(Value::Null, "id must be a string or an integer");
    }
    let params = m.remove("params").unwrap_or_default();
    match (m.remove("method"), id) {
        (Some(Value::String(method)), Some(id)) => Ok(Msg::Request { id, method, params }),
        (Some(Value::String(method)), None) => Ok(Msg::Notification { method, params }),
        (Some(_), id) => invalid(id.unwrap_or_default(), "method must be a string"),
        (None, Some(id)) => match (m.remove("result"), m.remove("error")) {
            (Some(r), None) => Ok(Msg::Response { id, result: Ok(r) }),
            (None, Some(e)) => match serde_json::from_value(e) {
                Ok(e) => Ok(Msg::Response { id, result: Err(e) }),
                Err(_) => invalid(id, "malformed error object"),
            },
            _ => invalid(id, "a response has exactly one of result / error"),
        },
        (None, None) => invalid(Value::Null, "neither a request nor a response"),
    }
}

/// Encoders return one line without the trailing `\n` (compact JSON never contains a newline).
pub fn request(id: i64, method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}

pub fn notification(method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string()
}

pub fn response(id: &Value, result: Result<Value, RpcError>) -> String {
    match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
    }
    .to_string()
}

/// `initialize` params (host -> plugin).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
    pub protocol_version: u32,
    pub host: Info,
    pub plugin: PluginRef,
    /// Host feature flags, e.g. `{"alerts": {}}` when the manifest declares `alerts`.
    pub capabilities: Value,
    pub locale: String,
    pub theme: String,
    /// The plugin's effective settings (never secrets) and the user's `muted` list.
    #[serde(default)]
    pub settings: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Info {
    pub name: String,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRef {
    pub id: String,
    /// A folder the plugin may keep its own data in (created by the host).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_dir: Option<String>,
}

/// `initialize` result (plugin -> host).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    pub protocol_version: u32,
    #[serde(default)]
    pub capabilities: Value,
    pub plugin_info: Info,
}

/// What the plugin answers to an `initialize` it cannot speak: `-32602` with the versions it has.
pub fn version_mismatch(requested: u64) -> RpcError {
    RpcError::new(Code::InvalidParams, "unsupported protocol version").with_data(json!({"supported": [PROTOCOL_VERSION], "requested": requested}))
}

/// One framed line, or the fact that a line went over [`MAX_LINE`] (its bytes are dropped).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    Line(Vec<u8>),
    Oversize,
}

/// NDJSON splitter with the line cap. Trailing `\r` is dropped and blank lines are skipped.
#[derive(Debug, Default)]
pub struct LineBuf {
    buf: Vec<u8>,
    skipping: bool,
}

impl LineBuf {
    pub fn push(&mut self, mut data: &[u8], out: &mut Vec<Frame>) {
        while !data.is_empty() {
            let nl = data.iter().position(|&b| b == b'\n');
            let chunk = &data[..nl.unwrap_or(data.len())];
            if !self.skipping {
                self.buf.extend_from_slice(chunk);
                if self.buf.len() > MAX_LINE {
                    self.buf = Vec::new();
                    self.skipping = true;
                    out.push(Frame::Oversize);
                }
            }
            let Some(nl) = nl else { return };
            data = &data[nl + 1..];
            if std::mem::take(&mut self.skipping) {
                continue;
            }
            let mut line = std::mem::take(&mut self.buf);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if !line.iter().all(u8::is_ascii_whitespace) {
                out.push(Frame::Line(line));
            }
        }
    }
}

/// What a reader thread delivers: frames, then one `Eof` (also after a read error).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Incoming {
    Frame(Frame),
    Eof,
}

/// Frame `r` on a small named thread until EOF or until `f` returns false. Used for the host's
/// plugin stdout/stderr, the SDK's stdin and the conformance runner.
pub fn spawn_reader(name: &str, r: impl Read + Send + 'static, mut f: impl FnMut(Incoming) -> bool + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new().name(name.into()).stack_size(64 * 1024).spawn(move || {
        let mut open = true;
        read_frames(r, |fr| {
            open = f(Incoming::Frame(fr));
            open
        });
        if open {
            f(Incoming::Eof);
        }
    })?;
    Ok(())
}

/// Read frames until EOF or a read error, or until `f` returns false.
fn read_frames(mut r: impl Read, mut f: impl FnMut(Frame) -> bool) {
    let (mut lb, mut buf, mut out) = (LineBuf::default(), vec![0u8; 16 * 1024], Vec::new());
    loop {
        match r.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                lb.push(&buf[..n], &mut out);
                for fr in out.drain(..) {
                    if !f(fr) {
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err_code(line: &str) -> i64 {
        parse(line.as_bytes()).unwrap_err().1.code
    }

    #[test]
    fn decodes_the_three_kinds_and_rejects_malformed_lines() {
        assert!(matches!(parse(br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#), Ok(Msg::Request { method, params: Value::Null, .. }) if method == "ping"));
        assert!(matches!(parse(br#"{"jsonrpc":"2.0","method":"log","params":{}}"#), Ok(Msg::Notification { .. })));
        assert!(matches!(parse(br#"{"jsonrpc":"2.0","id":"a","error":{"code":-32800,"message":"x"}}"#),
            Ok(Msg::Response { result: Err(e), .. }) if e.is(Code::RequestCancelled)));
        assert_eq!(err_code("not json"), Code::Parse as i64);
        assert_eq!(err_code(r#"[{"jsonrpc":"2.0","method":"log"}]"#), Code::InvalidRequest as i64);
        assert_eq!(err_code(r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#), Code::InvalidRequest as i64);
        assert_eq!(err_code(r#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#), Code::InvalidRequest as i64);
    }

    #[test]
    fn framing_splits_lines_and_caps_their_size() {
        let (mut lb, mut out) = (LineBuf::default(), Vec::new());
        lb.push(b"{\"a\":1}\r\n\n{\"b\"", &mut out);
        lb.push(b":2}\n", &mut out);
        assert_eq!(out, [Frame::Line(b"{\"a\":1}".to_vec()), Frame::Line(b"{\"b\":2}".to_vec())]);
        out.clear();
        lb.push(&vec![b'x'; MAX_LINE + 1], &mut out);
        lb.push(b"tail of the long line\nok\n", &mut out);
        assert_eq!(out, [Frame::Oversize, Frame::Line(b"ok".to_vec())]);
    }
}
