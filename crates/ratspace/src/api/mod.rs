pub(crate) mod cli;
pub(crate) mod cost;
pub(crate) mod server;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use ratspace_component::workspace::{MAX_REQUEST, REQUEST_TIMEOUT};

#[derive(Deserialize)]
pub(crate) struct Request {
    pub jsonrpc: String,
    pub id: Value,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl Request {
    pub fn selector(&self) -> Result<Option<&str>, RpcError> {
        match self.params.get("id") {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(id)) => Ok(Some(id)),
            _ => Err(RpcError::invalid("id must be a string")),
        }
    }

    pub fn required_id(&self) -> Result<&str, RpcError> {
        self.selector()?
            .ok_or_else(|| RpcError::invalid("id is required"))
    }

    /// Only accept canonical IDs returned by list and get.
    pub fn numeric_id(&self, kind: &str) -> Result<u64, RpcError> {
        self.required_id()?
            .split_once('-')
            .filter(|(prefix, number)| {
                *prefix == kind && matches!(number.as_bytes().first(), Some(b'1'..=b'9'))
            })
            .and_then(|(_, number)| number.parse().ok())
            .ok_or_else(|| RpcError::new(-32602, format!("invalid {kind} id")))
    }
}

#[derive(Serialize)]
pub(crate) struct Response {
    pub jsonrpc: &'static str,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

#[derive(Serialize, Debug)]
pub(crate) struct RpcError {
    pub code: i32,
    pub message: String,
}

impl RpcError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn invalid(message: &str) -> Self {
        Self::new(-32602, message)
    }

    pub fn not_found(kind: &str) -> Self {
        Self::new(-32004, format!("{kind} not found"))
    }
}

impl From<anyhow::Error> for RpcError {
    fn from(error: anyhow::Error) -> Self {
        Self::new(-32000, error.to_string())
    }
}

impl From<rusqlite::Error> for RpcError {
    fn from(error: rusqlite::Error) -> Self {
        Self::new(-32000, error.to_string())
    }
}

impl Response {
    pub fn success(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn error(id: Value, code: i32, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(RpcError::new(code, message)),
        }
    }
}
