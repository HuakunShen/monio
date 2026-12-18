use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Closed set of error codes (wire strings are camelCase).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorCode {
    Unsupported,
    ConsentNeeded,
    Denied,
    RestartSuggested,
    StaleTarget,
    StaleFrame,
    NotAuthorized,
    Busy,
    ResourceLimit,
    FreshUnavailable,
    ProtectedContent,
    ClientTooSlow,
    HostRestarted,
    VersionMismatch,
    OutcomeUnknown,
    BadRequest,
    NotFound,
    Stopped,
    /// The call is valid but not in the current state (e.g. `record.pause` while finalizing; reason `wrongState`).
    Conflict,
    /// The host or one of its providers failed (e.g. a recorder that could not finalize; see `reason`).
    Internal,
}

/// Structured error: code, stage, retryable, nextAction, correlationId, effect.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{code:?} at {stage}: {message}")]
#[serde(rename_all = "camelCase")]
pub struct RpcError {
    pub code: ErrorCode,
    pub stage: String,
    pub message: String,
    pub retryable: bool,
    pub next_action: Option<String>,
    pub correlation_id: String,
    /// "none" when nothing was dispatched; "unknown" after an ambiguous write.
    pub effect: String,
    /// Additive refinement of `code` (the code set stays closed), e.g. `notCompiledIn`, `backendUnavailable`
    /// (on `unsupported`), `staleElementToken` (on `staleTarget`), `unknownElementToken` (on `notFound`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl RpcError {
    pub fn new(code: ErrorCode, stage: &str, message: impl Into<String>) -> Self {
        Self {
            code,
            stage: stage.into(),
            message: message.into(),
            retryable: false,
            next_action: None,
            correlation_id: crate::protocol::random_hex(6),
            effect: "none".into(),
            reason: None,
        }
    }
    pub fn reason(mut self, r: &str) -> Self {
        self.reason = Some(r.into());
        self
    }
    pub fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }
    pub fn next(mut self, a: &str) -> Self {
        self.next_action = Some(a.into());
        self
    }
    pub fn effect(mut self, e: &str) -> Self {
        self.effect = e.into();
        self
    }
    /// JSON-RPC error object. Messages never contain window titles or other principals' data.
    pub fn to_json(&self) -> Value {
        json!({"code": -32000, "message": self.message, "data": self})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Wire strings of the codes added for the record group (R2): additive, camelCase like the rest.
    #[test]
    fn record_codes_have_camel_case_wire_strings() {
        assert_eq!(
            serde_json::to_value(ErrorCode::Conflict).unwrap(),
            json!("conflict")
        );
        assert_eq!(
            serde_json::to_value(ErrorCode::Internal).unwrap(),
            json!("internal")
        );
        let e = RpcError::new(ErrorCode::Conflict, "record.pause", "x").reason("wrongState");
        let back: RpcError = serde_json::from_value(e.to_json()["data"].clone()).unwrap();
        assert_eq!(back.code, ErrorCode::Conflict);
        assert_eq!(back.reason.as_deref(), Some("wrongState"));
    }

    #[test]
    fn existing_codes_are_unchanged() {
        assert_eq!(
            serde_json::to_value(ErrorCode::NotAuthorized).unwrap(),
            json!("notAuthorized")
        );
        assert_eq!(
            serde_json::to_value(ErrorCode::Stopped).unwrap(),
            json!("stopped")
        );
    }
}
