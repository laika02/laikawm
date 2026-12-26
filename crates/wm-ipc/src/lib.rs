//! JSON-RPC 2.0 over a Unix socket, one JSON value per line.

use serde::Serialize;
use serde_json::{Value, json};

/// Bumped on incompatible changes to methods or result shapes.
pub const PROTOCOL_VERSION: u32 = 1;
/// Longest accepted request line, in bytes.
pub const MAX_REQUEST: usize = 64 * 1024;
/// Environment variable holding the socket path.
pub const SOCKET_ENV: &str = "LAIKAWM_SOCKET";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
}

impl RpcError {
    fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
    pub fn invalid_request(m: impl Into<String>) -> Self {
        Self::new(-32600, m)
    }
    pub fn method_not_found(method: &str) -> Self {
        Self::new(-32601, format!("unknown method '{method}'"))
    }
    pub fn invalid_params(m: impl Into<String>) -> Self {
        Self::new(-32602, m)
    }
    /// The request was well-formed but could not be carried out.
    pub fn failed(m: impl Into<String>) -> Self {
        Self::new(-32000, m)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    /// `None` marks a notification, which gets no response.
    pub id: Option<Value>,
    pub method: String,
    pub params: Value,
}

/// Parses one line. On failure, returns the id to answer with.
pub fn parse_request(line: &[u8]) -> Result<Request, (Value, RpcError)> {
    let value: Value = serde_json::from_slice(line).map_err(|e| {
        (
            Value::Null,
            RpcError::new(-32700, format!("parse error: {e}")),
        )
    })?;
    let Value::Object(mut object) = value else {
        let message = "expected a request object (batches are not supported)";
        return Err((Value::Null, RpcError::invalid_request(message)));
    };
    let id = object.remove("id");
    let bad = |m: &str| {
        (
            id.clone().unwrap_or(Value::Null),
            RpcError::invalid_request(m),
        )
    };
    if !matches!(
        id,
        None | Some(Value::Null | Value::String(_) | Value::Number(_))
    ) {
        return Err((
            Value::Null,
            RpcError::invalid_request("id must be a string or number"),
        ));
    }
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(bad("jsonrpc must be \"2.0\""));
    }
    let Some(Value::String(method)) = object.remove("method") else {
        return Err(bad("method must be a string"));
    };
    let params = object.remove("params").unwrap_or_else(|| json!({}));
    Ok(Request { id, method, params })
}

/// Serialises a response, including the trailing newline.
pub fn response(id: &Value, result: Result<Value, RpcError>) -> String {
    let body = match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(error) => json!({ "jsonrpc": "2.0", "id": id, "error": error }),
    };
    format!("{body}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(line: &str) -> i32 {
        parse_request(line.as_bytes()).unwrap_err().1.code
    }

    #[test]
    fn requests() {
        let r = parse_request(br#"{"jsonrpc":"2.0","id":1,"method":"state.get"}"#).unwrap();
        assert_eq!((r.id, r.params), (Some(json!(1)), json!({})));
        let r = parse_request(br#"{"jsonrpc":"2.0","method":"x"}"#).unwrap();
        assert_eq!(r.id, None);
    }

    #[test]
    fn malformed_requests() {
        assert_eq!(code("{"), -32700);
        assert_eq!(code("[]"), -32600);
        assert_eq!(code(r#"{"id":1,"method":"x"}"#), -32600);
        assert_eq!(code(r#"{"jsonrpc":"2.0","id":{},"method":"x"}"#), -32600);
        assert_eq!(code(r#"{"jsonrpc":"2.0","id":1}"#), -32600);
    }
}
