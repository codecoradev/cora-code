//! MCP server — JSON-RPC 2.0 server over stdio transport.
//!
//! Reads JSON-RPC requests from stdin, dispatches to tool handlers,
//! writes responses to stdout.

use std::io::{self, Read, Write};

use tracing::{debug, error, info};

use super::protocol::{
    InitializeResult, JsonRpcError, JsonRpcRequest, JsonRpcResponse, RequestId, ServerCapabilities,
    ServerInfo,
};
use super::resources;
use super::skills;
use super::tools;

/// Protocol versions this server implements, newest first. An `initialize`
/// handshake gets the highest version the client also offers; anything else
/// (unknown, newer, or no version at all) falls back to [`PROTOCOL_VERSION`],
/// so pre-extension clients keep working unchanged.
const SUPPORTED_PROTOCOL_VERSIONS: [&str; 5] = [
    "2026-07-28",
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
];

/// Fallback protocol version for clients that offer none of the supported
/// ones, and the answer when `initialize` carries no version at all.
const PROTOCOL_VERSION: &str = "2024-11-05";

/// JSON-RPC error code for a request whose `_meta` names a protocol version
/// this server does not implement (modern per-request negotiation).
const UNSUPPORTED_PROTOCOL_VERSION_ERROR: i64 = -32022;

/// `_meta` key that carries the per-request protocol version (2026-07-28 and
/// later; modern clients declare the version on every request instead of
/// negotiating once in `initialize`).
const PROTOCOL_VERSION_META_KEY: &str = "io.modelcontextprotocol/protocolVersion";

/// Highest version from [`SUPPORTED_PROTOCOL_VERSIONS`] the client also
/// offered; the fallback for unknown, newer or missing versions.
fn negotiate_protocol_version(requested: Option<&str>) -> String {
    requested
        .and_then(|v| SUPPORTED_PROTOCOL_VERSIONS.iter().find(|s| **s == v))
        .map(|s| (*s).to_string())
        .unwrap_or_else(|| PROTOCOL_VERSION.to_string())
}

/// The per-request protocol version from `params._meta`, when declared.
fn requested_meta_version(params: &serde_json::Value) -> Option<&str> {
    params
        .get("_meta")?
        .get(PROTOCOL_VERSION_META_KEY)?
        .as_str()
}
const SERVER_NAME: &str = "cora-mcp";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Maximum size of a single JSON-RPC message (bytes). Larger messages are
/// discarded with a parse error instead of growing memory without bound.
const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// Result of feeding bytes to the [`Framer`].
#[derive(Debug, PartialEq, Eq)]
enum Frame {
    /// A complete, UTF-8 decoded top-level JSON object.
    Message(String),
    /// Framing failed; the framer has already reset and recovered.
    Error(String),
}

/// Incremental stdin framer.
///
/// Accumulates raw bytes (never `byte as char`) and decodes UTF-8 once a
/// top-level `{ ... }` object is balanced. Supports both newline-delimited and
/// pretty-printed multi-line objects. Multi-byte UTF-8 sequences consist solely
/// of bytes >= 0x80, so they can never be confused with the ASCII structural
/// characters tracked here.
struct Framer {
    buf: Vec<u8>,
    depth: usize,
    in_string: bool,
    escape: bool,
    /// Current message exceeded the size cap; keep tracking depth, drop bytes.
    overflow: bool,
    /// After a framing error outside an object, ignore input up to next newline.
    skip_line: bool,
    max_bytes: usize,
}

impl Framer {
    fn new(max_bytes: usize) -> Self {
        Self {
            buf: Vec::new(),
            depth: 0,
            in_string: false,
            escape: false,
            overflow: false,
            skip_line: false,
            max_bytes,
        }
    }

    fn reset(&mut self) {
        self.buf.clear();
        self.depth = 0;
        self.in_string = false;
        self.escape = false;
        self.overflow = false;
    }

    fn push(&mut self, bytes: &[u8], out: &mut Vec<Frame>) {
        for &b in bytes {
            self.push_byte(b, out);
        }
    }

    fn push_byte(&mut self, b: u8, out: &mut Vec<Frame>) {
        if self.skip_line {
            if b == b'\n' {
                self.skip_line = false;
            }
            return;
        }

        if self.depth == 0 {
            // Between messages.
            match b {
                b' ' | b'\t' | b'\r' | b'\n' => {}
                b'{' => {
                    self.depth = 1;
                    self.buf.push(b);
                }
                other => {
                    let shown = if other.is_ascii_graphic() {
                        format!("'{}'", other as char)
                    } else {
                        format!("0x{other:02x}")
                    };
                    out.push(Frame::Error(format!(
                        "unexpected {shown} outside of a JSON object"
                    )));
                    self.reset();
                    self.skip_line = true;
                }
            }
            return;
        }

        // Inside an object.
        if !self.overflow {
            if self.buf.len() >= self.max_bytes {
                out.push(Frame::Error(format!(
                    "message exceeds maximum size of {} bytes",
                    self.max_bytes
                )));
                self.buf.clear();
                self.buf.shrink_to_fit();
                self.overflow = true;
            } else {
                self.buf.push(b);
            }
        }

        if self.in_string {
            if self.escape {
                self.escape = false;
            } else if b == b'\\' {
                self.escape = true;
            } else if b == b'"' {
                self.in_string = false;
            }
            return;
        }

        match b {
            b'"' => self.in_string = true,
            b'{' => self.depth += 1,
            b'}' => {
                self.depth -= 1;
                if self.depth == 0 {
                    if !self.overflow {
                        let bytes = std::mem::take(&mut self.buf);
                        match String::from_utf8(bytes) {
                            Ok(s) => out.push(Frame::Message(s)),
                            Err(e) => out.push(Frame::Error(format!("invalid UTF-8: {e}"))),
                        }
                    }
                    self.reset();
                }
            }
            _ => {}
        }
    }

    /// Signal EOF. Reports a truncated message, if any.
    fn finish(&mut self, out: &mut Vec<Frame>) {
        if self.depth > 0 && !self.overflow {
            out.push(Frame::Error("unexpected end of input".to_string()));
        }
        self.reset();
    }
}

fn error_response(id: Option<RequestId>, code: i64, message: String) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: None,
        error: Some(JsonRpcError {
            code,
            message,
            data: None,
        }),
    }
}

fn ok_response(id: Option<RequestId>, result: serde_json::Value) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: Some(result),
        error: None,
    }
}

/// Outcome of processing one framed message.
struct Processed {
    response: Option<JsonRpcResponse>,
    shutdown: bool,
}

/// Parse and dispatch a single JSON-RPC message.
fn process_message(text: &str) -> Processed {
    let value: serde_json::Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            error!(error = %e, "failed to parse request");
            return Processed {
                response: Some(error_response(None, -32700, format!("Parse error: {e}"))),
                shutdown: false,
            };
        }
    };

    let request: JsonRpcRequest = match serde_json::from_value(value.clone()) {
        Ok(req) => req,
        Err(e) => {
            // Valid JSON, but not a valid request (e.g. a stray response).
            // Only answer if it carried an id; otherwise it is notification-like.
            let id = value
                .get("id")
                .and_then(|v| serde_json::from_value::<RequestId>(v.clone()).ok());
            let response = id
                .is_some()
                .then(|| error_response(id, -32600, format!("Invalid Request: {e}")));
            return Processed {
                response,
                shutdown: false,
            };
        }
    };

    debug!(method = %request.method, "received request");

    // Notifications (no id) never get a response. Only an explicit
    // `shutdown` (or EOF) stops the server; `notifications/cancelled` only
    // cancels an in-flight request and must not terminate the session.
    if request.id.is_none() {
        handle_notification(&request);
        return Processed {
            response: None,
            shutdown: request.method == "shutdown",
        };
    }

    Processed {
        shutdown: request.method == "shutdown",
        response: Some(handle_request(&request)),
    }
}

fn handle_notification(request: &JsonRpcRequest) {
    match request.method.as_str() {
        "notifications/initialized" | "initialized" => debug!("client initialized"),
        "notifications/cancelled" => debug!("request cancelled by client"),
        m => debug!(method = m, "ignoring notification"),
    }
}

/// Drive the server loop over arbitrary reader/writer (stdio in production).
fn serve<R: Read, W: Write>(
    mut input: R,
    output: &mut W,
    max_message_bytes: usize,
) -> anyhow::Result<()> {
    let mut framer = Framer::new(max_message_bytes);
    let mut chunk = [0u8; 8192];
    let mut frames = Vec::new();

    loop {
        let n = match input.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        framer.push(&chunk[..n], &mut frames);
        if dispatch_frames(&mut frames, output)? {
            return Ok(());
        }
    }

    framer.finish(&mut frames);
    dispatch_frames(&mut frames, output)?;
    Ok(())
}

/// Handle queued frames. Returns true when the server should shut down.
fn dispatch_frames<W: Write>(frames: &mut Vec<Frame>, output: &mut W) -> anyhow::Result<bool> {
    for frame in std::mem::take(frames) {
        match frame {
            Frame::Error(msg) => {
                error!(error = %msg, "framing error");
                write_response(
                    output,
                    &error_response(None, -32700, format!("Parse error: {msg}")),
                )?;
            }
            Frame::Message(text) => {
                let processed = process_message(&text);
                if let Some(resp) = processed.response {
                    write_response(output, &resp)?;
                }
                if processed.shutdown {
                    info!("Shutting down MCP server");
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// Run the MCP server, reading from stdin and writing to stdout.
pub fn run_server() -> anyhow::Result<()> {
    info!("Starting cora MCP server on stdio");
    let stdout = io::stdout();
    let mut stdout_lock = stdout.lock();
    serve(io::stdin().lock(), &mut stdout_lock, MAX_MESSAGE_BYTES)
}

fn handle_request(request: &JsonRpcRequest) -> JsonRpcResponse {
    // Modern clients declare the protocol version on every request. Absent
    // `_meta` means a legacy client that negotiated in `initialize`; this
    // stdio server is stateless, so each request is judged on its own.
    if let Some(requested) = requested_meta_version(&request.params) {
        if !SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
            return JsonRpcResponse {
                jsonrpc: "2.0".to_string(),
                id: request.id.clone(),
                result: None,
                error: Some(JsonRpcError {
                    code: UNSUPPORTED_PROTOCOL_VERSION_ERROR,
                    message: "Unsupported protocol version".to_string(),
                    data: Some(serde_json::json!({
                        "supported": SUPPORTED_PROTOCOL_VERSIONS,
                        "requested": requested,
                    })),
                }),
            };
        }
    }

    match request.method.as_str() {
        "initialize" => handle_initialize(request),
        "server/discover" => handle_server_discover(request),
        "tools/list" => handle_tools_list(request),
        "tools/call" => handle_tools_call(request),
        "resources/list" => handle_resources_list(request),
        "resources/read" => handle_resources_read(request),
        "resources/directory/read" => handle_directory_read(request),
        "skills/list" => handle_skills_list(request),
        "skills/get" => handle_skills_get(request),
        "ping" | "shutdown" => JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: request.id.clone(),
            result: Some(serde_json::json!({})),
            error: None,
        },
        _ => error_response(
            request.id.clone(),
            -32601,
            format!("Method not found: {}", request.method),
        ),
    }
}

/// Added to the model's system prompt by clients that read server instructions.
const SERVER_INSTRUCTIONS: &str = "cora indexes this project's code so you can search it by meaning instead of guessing file names. \
Use it before you read or change code: cora.brain_search to find where something is done (ask in words: \
\"where do we retry a failed request\"), cora.search_symbols when you know the name, cora.find_callers and \
cora.find_impact before changing a function (what breaks), cora.find_affected_tests to choose the tests to run, \
cora.dead_code for unused code. If a tool says there is no index, run `cora index` in the project root. \
For a review of a diff use cora.review_prepare and cora.review_finalize.";

fn handle_initialize(request: &JsonRpcRequest) -> JsonRpcResponse {
    let result = InitializeResult {
        protocol_version: negotiate_protocol_version(
            request
                .params
                .get("protocolVersion")
                .and_then(|v| v.as_str()),
        ),
        capabilities: server_capabilities(),
        server_info: ServerInfo {
            name: SERVER_NAME.to_string(),
            version: SERVER_VERSION.to_string(),
        },
        instructions: Some(SERVER_INSTRUCTIONS.to_string()),
    };

    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id: request.id.clone(),
        result: Some(serde_json::to_value(result).unwrap_or_default()),
        error: None,
    }
}

/// Capabilities this server declares, in `initialize` and `server/discover`.
fn server_capabilities() -> ServerCapabilities {
    ServerCapabilities {
        tools: serde_json::json!({}),
        resources: Some(serde_json::json!({ "listChanged": false })),
        extensions: Some(serde_json::json!({
            "io.modelcontextprotocol/skills": { "directoryRead": true },
        })),
    }
}

/// `server/discover` (2026-07-28): identity, supported protocol versions and
/// capabilities in one stateless answer. Additive for older protocols —
/// legacy clients that probe it get the same result.
fn handle_server_discover(request: &JsonRpcRequest) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id: request.id.clone(),
        result: Some(serde_json::json!({
            "resultType": "complete",
            "supportedVersions": SUPPORTED_PROTOCOL_VERSIONS,
            "capabilities": server_capabilities(),
            "_meta": {
                "io.modelcontextprotocol/serverInfo": {
                    "name": SERVER_NAME,
                    "version": SERVER_VERSION,
                }
            },
            "instructions": SERVER_INSTRUCTIONS,
            "ttlMs": 3_600_000u64,
            "cacheScope": "public",
        })),
        error: None,
    }
}

fn handle_tools_list(request: &JsonRpcRequest) -> JsonRpcResponse {
    let tools = tools::list_tools();
    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id: request.id.clone(),
        result: Some(serde_json::json!({ "tools": tools })),
        error: None,
    }
}

fn handle_tools_call(request: &JsonRpcRequest) -> JsonRpcResponse {
    let tool_name = request
        .params
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    if tool_name.trim().is_empty() {
        return error_response(
            request.id.clone(),
            -32602,
            "Invalid params: missing or empty tool 'name'".to_string(),
        );
    }

    let args = request
        .params
        .get("arguments")
        .cloned()
        .unwrap_or(serde_json::json!({}));

    let result = tools::handle_tool_call(tool_name, &args);

    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id: request.id.clone(),
        result: Some(serde_json::to_value(result).unwrap_or_default()),
        error: None,
    }
}

fn handle_resources_list(request: &JsonRpcRequest) -> JsonRpcResponse {
    ok_response(
        request.id.clone(),
        serde_json::json!({ "resources": resources::list_resources() }),
    )
}

fn handle_resources_read(request: &JsonRpcRequest) -> JsonRpcResponse {
    let uri = request
        .params
        .get("uri")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    // Skill files (skill://) carry the skills extension's cache fields;
    // embedded cora:// docs answer as plain base-protocol resources.
    if let Some(contents) = skills::read_contents(uri).or_else(|| resources::read_contents(uri)) {
        ok_response(request.id.clone(), contents)
    } else {
        error_response(
            request.id.clone(),
            -32602,
            format!("Unknown resource: {uri}"),
        )
    }
}

/// `resources/directory/read` — declared via the skills extension's
/// `directoryRead: true`; only the skill namespaces are served.
fn handle_directory_read(request: &JsonRpcRequest) -> JsonRpcResponse {
    let uri = request
        .params
        .get("uri")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    match skills::directory_read(uri) {
        Some(result) => ok_response(request.id.clone(), result),
        None => error_response(
            request.id.clone(),
            -32602,
            format!("Unknown or invalid directory: {uri}"),
        ),
    }
}

fn handle_skills_list(request: &JsonRpcRequest) -> JsonRpcResponse {
    ok_response(request.id.clone(), skills::list_entries())
}

fn handle_skills_get(request: &JsonRpcRequest) -> JsonRpcResponse {
    let uri = request
        .params
        .get("uri")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    match skills::get_entry(uri) {
        Some(result) => ok_response(request.id.clone(), result),
        None => error_response(request.id.clone(), -32602, format!("Unknown skill: {uri}")),
    }
}

fn write_response<W: Write>(out: &mut W, response: &JsonRpcResponse) -> anyhow::Result<()> {
    let json = serde_json::to_string(response)?;
    debug!(output = %json, "sending response");
    writeln!(out, "{json}")?;
    out.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(input: &[u8]) -> Vec<serde_json::Value> {
        run_with_cap(input, MAX_MESSAGE_BYTES)
    }

    fn run_with_cap(input: &[u8], cap: usize) -> Vec<serde_json::Value> {
        let mut out = Vec::new();
        serve(input, &mut out, cap).unwrap();
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn handle_initialize_response() {
        let req = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Some(RequestId::Number(1)),
            method: "initialize".to_string(),
            params: serde_json::json!({}),
        };
        let resp = handle_request(&req);
        assert!(resp.result.is_some());
        assert!(resp.error.is_none());
        let result = resp.result.unwrap();
        assert_eq!(result["protocolVersion"], PROTOCOL_VERSION);
        assert!(
            result["instructions"]
                .as_str()
                .is_some_and(|i| i.contains("cora.brain_search") && i.contains("cora.find_impact")),
            "the server explains how to use its tools"
        );
        assert_eq!(result["serverInfo"]["name"], SERVER_NAME);
    }

    #[test]
    fn handle_tools_list_response() {
        let req = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Some(RequestId::Number(2)),
            method: "tools/list".to_string(),
            params: serde_json::json!({}),
        };
        let resp = handle_request(&req);
        assert!(resp.result.is_some());
        let result = resp.result.unwrap();
        let tools = result["tools"].as_array().unwrap();
        assert!(!tools.is_empty());
    }

    #[test]
    fn handle_tools_call_list_rules() {
        let req = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Some(RequestId::Number(3)),
            method: "tools/call".to_string(),
            params: serde_json::json!({
                "name": "cora.list_rules",
                "arguments": {}
            }),
        };
        let resp = handle_request(&req);
        assert!(resp.result.is_some());
        assert!(resp.error.is_none());
    }

    #[test]
    fn handle_unknown_method() {
        let req = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Some(RequestId::Number(99)),
            method: "unknown/method".to_string(),
            params: serde_json::json!({}),
        };
        let resp = handle_request(&req);
        assert!(resp.error.is_some());
        assert_eq!(resp.error.unwrap().code, -32601);
    }

    #[test]
    fn handle_ping() {
        let req = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Some(RequestId::Number(4)),
            method: "ping".to_string(),
            params: serde_json::json!({}),
        };
        let resp = handle_request(&req);
        assert!(resp.result.is_some());
        assert!(resp.error.is_none());
    }

    #[test]
    fn utf8_multibyte_roundtrips_intact() {
        // Japanese + emoji inside a string, delivered one byte at a time so
        // multi-byte sequences are split across reads.
        let msg = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"cora.check_snippet\",\"arguments\":{\"code\":\"let s = \\\"日本語🦀\\\";\"}}}\n";
        let mut framer = Framer::new(MAX_MESSAGE_BYTES);
        let mut frames = Vec::new();
        for b in msg.as_bytes() {
            framer.push(std::slice::from_ref(b), &mut frames);
        }
        assert_eq!(frames.len(), 1);
        match &frames[0] {
            Frame::Message(s) => {
                assert!(s.contains("日本語🦀"));
                assert!(serde_json::from_str::<serde_json::Value>(s).is_ok());
            }
            other => panic!("unexpected frame: {other:?}"),
        }

        let out = run(msg.as_bytes());
        assert_eq!(out.len(), 1);
        assert!(out[0]["error"].is_null());
    }

    #[test]
    fn braces_inside_strings_do_not_break_framing() {
        let msg =
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\",\"params\":{\"x\":\"}{ \\\" }\"}}\n";
        let out = run(msg.as_bytes());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["id"], 1);
    }

    #[test]
    fn pretty_printed_multiline_json() {
        let msg = "{\n  \"jsonrpc\": \"2.0\",\n  \"id\": 7,\n  \"method\": \"ping\",\n  \"params\": {\n    \"a\": {\n      \"b\": 1\n    }\n  }\n}\n";
        let out = run(msg.as_bytes());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["id"], 7);
        assert!(out[0]["result"].is_object());
    }

    #[test]
    fn two_messages_back_to_back() {
        let msg = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n";
        let out = run(msg.as_bytes());
        assert_eq!(out.len(), 2);
        assert_eq!(out[1]["id"], 2);
    }

    #[test]
    fn stray_closing_brace_recovers() {
        let input = "}\n{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"ping\"}\n";
        let out = run(input.as_bytes());
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["error"]["code"], -32700);
        assert_eq!(out[1]["id"], 5);
        assert!(out[1]["result"].is_object());
    }

    #[test]
    fn garbage_line_recovers_with_single_error() {
        let input = "not json at all }}}\n{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"ping\"}\n";
        let out = run(input.as_bytes());
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["error"]["code"], -32700);
        assert_eq!(out[1]["id"], 6);
    }

    #[test]
    fn invalid_json_object_returns_parse_error_then_recovers() {
        let input = "{\"jsonrpc\": oops}\n{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"ping\"}\n";
        let out = run(input.as_bytes());
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["error"]["code"], -32700);
        assert_eq!(out[1]["id"], 8);
    }

    #[test]
    fn invalid_utf8_returns_parse_error() {
        let mut input = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"p\xff\"}\n".to_vec();
        input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n");
        let out = run(&input);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["error"]["code"], -32700);
        assert_eq!(out[1]["id"], 2);
    }

    #[test]
    fn truncated_message_at_eof_reports_parse_error() {
        let out = run(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"meth");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["error"]["code"], -32700);
    }

    #[test]
    fn oversized_message_rejected_and_stream_recovers() {
        let big = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\",\"params\":{{\"pad\":\"{}\"}}}}\n",
            "x".repeat(500)
        );
        let input = format!("{big}{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}}\n");
        let out = run_with_cap(input.as_bytes(), 128);
        assert_eq!(out.len(), 2, "{out:?}");
        assert_eq!(out[0]["error"]["code"], -32700);
        assert!(
            out[0]["error"]["message"]
                .as_str()
                .unwrap()
                .contains("maximum size")
        );
        assert_eq!(out[1]["id"], 2);
    }

    #[test]
    fn notification_without_id_gets_no_response() {
        let input = "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n\
                     {\"jsonrpc\":\"2.0\",\"method\":\"notifications/whatever\",\"params\":{}}\n\
                     {\"jsonrpc\":\"2.0\",\"method\":\"unknown/notification\"}\n";
        let out = run(input.as_bytes());
        assert!(out.is_empty(), "{out:?}");
    }

    #[test]
    fn cancelled_notification_does_not_shut_down() {
        let input = "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":1}}\n\
                     {\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"ping\"}\n";
        let out = run(input.as_bytes());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["id"], 9);
    }

    #[test]
    fn shutdown_request_responds_then_stops() {
        let input = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"shutdown\"}\n\
                     {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n";
        let out = run(input.as_bytes());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["id"], 1);
    }

    #[test]
    fn tools_call_missing_name_is_invalid_params() {
        for params in [
            serde_json::json!({}),
            serde_json::json!({"name": ""}),
            serde_json::json!({"name": 5}),
        ] {
            let req = JsonRpcRequest {
                jsonrpc: "2.0".to_string(),
                id: Some(RequestId::Number(1)),
                method: "tools/call".to_string(),
                params,
            };
            let resp = handle_request(&req);
            assert_eq!(resp.error.unwrap().code, -32602);
        }
    }

    fn request(method: &str, params: serde_json::Value) -> JsonRpcRequest {
        JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Some(RequestId::Number(1)),
            method: method.to_string(),
            params,
        }
    }

    #[test]
    fn initialize_negotiates_every_supported_version() {
        for version in SUPPORTED_PROTOCOL_VERSIONS {
            let resp = handle_request(&request(
                "initialize",
                serde_json::json!({ "protocolVersion": version }),
            ));
            assert!(resp.error.is_none());
            assert_eq!(
                resp.result.unwrap()["protocolVersion"],
                serde_json::json!(version),
                "offering {version} must echo exactly that version"
            );
        }
    }

    #[test]
    fn initialize_highest_common_version_wins() {
        // A client that offers an older supported version gets that one, not
        // the server's newest.
        let resp = handle_request(&request(
            "initialize",
            serde_json::json!({ "protocolVersion": "2025-06-18" }),
        ));
        assert_eq!(resp.result.unwrap()["protocolVersion"], "2025-06-18");
    }

    #[test]
    fn initialize_falls_back_for_unknown_newer_and_missing_versions() {
        for params in [
            serde_json::json!({ "protocolVersion": "1999-01-01" }),
            serde_json::json!({ "protocolVersion": "2099-01-01" }),
            serde_json::json!({}),
            serde_json::json!({ "protocolVersion": 42 }),
        ] {
            let resp = handle_request(&request("initialize", params));
            assert!(resp.error.is_none());
            assert_eq!(resp.result.unwrap()["protocolVersion"], PROTOCOL_VERSION);
        }
    }

    #[test]
    fn server_discover_lists_versions_identity_and_capabilities() {
        let resp = handle_request(&request("server/discover", serde_json::json!({})));
        assert!(resp.error.is_none());
        let result = resp.result.unwrap();
        assert_eq!(result["resultType"], "complete");
        let versions = result["supportedVersions"].as_array().unwrap();
        assert_eq!(versions.len(), SUPPORTED_PROTOCOL_VERSIONS.len());
        assert_eq!(versions[0], "2026-07-28", "newest first");
        assert_eq!(result["capabilities"]["tools"], serde_json::json!({}));
        assert_eq!(
            result["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
            SERVER_NAME
        );
        assert!(result["instructions"].as_str().is_some());
        assert!(result["ttlMs"].as_u64().is_some());
        assert_eq!(result["cacheScope"], "public");
    }

    #[test]
    fn meta_with_unsupported_version_is_rejected_with_the_supported_list() {
        let resp = handle_request(&request(
            "tools/list",
            serde_json::json!({
                "_meta": { "io.modelcontextprotocol/protocolVersion": "1900-01-01" }
            }),
        ));
        let error = resp.error.expect("unsupported version must be an error");
        assert_eq!(error.code, UNSUPPORTED_PROTOCOL_VERSION_ERROR);
        assert!(error.message.to_lowercase().contains("protocol version"));
        let data = error.data.unwrap();
        assert_eq!(data["requested"], "1900-01-01");
        assert_eq!(
            data["supported"],
            serde_json::json!(SUPPORTED_PROTOCOL_VERSIONS)
        );
    }

    #[test]
    fn meta_with_supported_version_is_served_statelessly() {
        let resp = handle_request(&request(
            "tools/list",
            serde_json::json!({
                "_meta": { "io.modelcontextprotocol/protocolVersion": "2025-06-18" }
            }),
        ));
        assert!(resp.error.is_none());
        assert!(!resp.result.unwrap()["tools"].as_array().unwrap().is_empty());
    }

    #[test]
    fn initialize_and_discover_advertise_read_only_resources() {
        for method in ["initialize", "server/discover"] {
            let resp = handle_request(&request(method, serde_json::json!({})));
            let capabilities = resp.result.unwrap()["capabilities"].clone();
            assert_eq!(capabilities["resources"]["listChanged"], false, "{method}");
        }
    }

    #[test]
    fn resources_list_serves_the_embedded_docs() {
        let resp = handle_request(&request("resources/list", serde_json::json!({})));
        assert!(resp.error.is_none());
        let result = resp.result.unwrap();
        let items = result["resources"].as_array().unwrap();
        assert_eq!(items.len(), 4);
        let uris: Vec<_> = items.iter().map(|r| r["uri"].as_str().unwrap()).collect();
        assert_eq!(
            uris,
            [
                "cora://config/schema",
                "cora://docs/usage",
                "cora://docs/configuration",
                "cora://docs/cli-reference",
            ]
        );
    }

    #[test]
    fn resources_read_dispatches_by_uri() {
        let resp = handle_request(&request(
            "resources/read",
            serde_json::json!({ "uri": "cora://docs/cli-reference" }),
        ));
        assert!(resp.error.is_none());
        let content = &resp.result.unwrap()["contents"][0];
        assert_eq!(content["uri"], "cora://docs/cli-reference");
        assert_eq!(content["mimeType"], "text/markdown");
        assert!(content["text"].as_str().unwrap().contains("CLI Reference"));
    }

    #[test]
    fn resources_read_unknown_uri_is_invalid_params() {
        let resp = handle_request(&request(
            "resources/read",
            serde_json::json!({ "uri": "cora://docs/nope" }),
        ));
        assert_eq!(resp.error.unwrap().code, -32602);
    }

    #[test]
    fn initialize_and_discover_declare_the_skills_extension() {
        for method in ["initialize", "server/discover"] {
            let resp = handle_request(&request(method, serde_json::json!({})));
            let capabilities = resp.result.unwrap()["capabilities"].clone();
            assert_eq!(
                capabilities["extensions"]["io.modelcontextprotocol/skills"]["directoryRead"], true,
                "{method}"
            );
        }
    }

    #[test]
    fn skills_list_returns_the_three_embedded_skills() {
        let resp = handle_request(&request("skills/list", serde_json::json!({})));
        assert!(resp.error.is_none());
        let result = resp.result.unwrap();
        assert_eq!(result["resultType"], "complete");
        assert_eq!(result["cacheScope"], "server");
        assert!(result["ttlMs"].as_u64().is_some());
        let skills = result["skills"].as_array().unwrap();
        assert_eq!(skills.len(), 3);
        for skill in skills {
            assert!(skill["uri"].as_str().unwrap().starts_with("skill://"));
            assert!(!skill["frontmatter"]["name"].as_str().unwrap().is_empty());
            assert!(
                !skill["frontmatter"]["description"]
                    .as_str()
                    .unwrap()
                    .is_empty()
            );
            let manifest = skill["resources"].as_array().unwrap();
            assert!(!manifest.is_empty());
            for file in manifest {
                assert!(file["digest"].as_str().unwrap().starts_with("sha256:"));
                assert!(file["size"].as_u64().unwrap() > 0);
            }
        }
    }

    #[test]
    fn skills_get_returns_one_skill_and_unknown_is_invalid_params() {
        let resp = handle_request(&request(
            "skills/get",
            serde_json::json!({ "uri": "skill://cora-review-workflow/SKILL.md" }),
        ));
        assert!(resp.error.is_none());
        let skill = resp.result.unwrap()["skill"].clone();
        assert_eq!(skill["frontmatter"]["name"], "cora-review-workflow");

        let resp = handle_request(&request(
            "skills/get",
            serde_json::json!({ "uri": "skill://nope/SKILL.md" }),
        ));
        assert_eq!(resp.error.unwrap().code, -32602);
    }

    #[test]
    fn resources_read_serves_skill_files_with_cache_fields() {
        let resp = handle_request(&request(
            "resources/read",
            serde_json::json!({ "uri": "skill://findings-triage/SKILL.md" }),
        ));
        assert!(resp.error.is_none());
        let result = resp.result.unwrap();
        assert_eq!(result["cacheScope"], "server");
        let content = &result["contents"][0];
        assert_eq!(content["uri"], "skill://findings-triage/SKILL.md");
        assert_eq!(content["mimeType"], "text/markdown");
        assert!(
            content["text"]
                .as_str()
                .unwrap()
                .starts_with("---\nname: findings-triage\n"),
            "SKILL.md must begin with its YAML frontmatter"
        );
    }

    #[test]
    fn directory_read_lists_skill_files() {
        let resp = handle_request(&request(
            "resources/directory/read",
            serde_json::json!({ "uri": "skill://cora-review-workflow" }),
        ));
        assert!(resp.error.is_none());
        let result = resp.result.unwrap();
        let resources = result["resources"].as_array().unwrap();
        assert_eq!(resources[0]["uri"], "skill://cora-review-workflow/SKILL.md");

        let resp = handle_request(&request(
            "resources/directory/read",
            serde_json::json!({ "uri": "skill://nope" }),
        ));
        assert_eq!(resp.error.unwrap().code, -32602);
    }
}
