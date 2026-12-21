//! Normalize explicit provider stop codes without putting arbitrary wire
//! strings into diagnostics. Absence is handled by the stream's own framing.

use concerto_core::error::IncompleteReason;

/// A missing or null code can be legitimate on intermediate deltas.
/// Other JSON types must never masquerade as an absent stop code.
pub(crate) fn stop_code(value: &serde_json::Value) -> Result<Option<&str>, IncompleteReason> {
    match value {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::String(code) if code.is_empty() => Ok(None),
        serde_json::Value::String(code) => Ok(Some(code)),
        _ => Err(IncompleteReason::Malformed),
    }
}

pub(crate) fn openai(code: &str) -> Option<IncompleteReason> {
    match code {
        "stop" | "tool_calls" | "function_call" | "end_turn" | "stop_sequence" => None,
        "length" | "max_tokens" | "model_context_window_exceeded" => {
            Some(IncompleteReason::OutputLimit)
        }
        "content_filter" | "refusal" | "safety" => Some(IncompleteReason::Filtered),
        _ => Some(IncompleteReason::Unknown),
    }
}

pub(crate) fn anthropic(code: &str) -> Option<IncompleteReason> {
    match code {
        "end_turn" | "stop_sequence" | "tool_use" => None,
        "max_tokens" | "model_context_window_exceeded" => Some(IncompleteReason::OutputLimit),
        "refusal" => Some(IncompleteReason::Filtered),
        "pause_turn" => Some(IncompleteReason::Paused),
        _ => Some(IncompleteReason::Unknown),
    }
}

pub(crate) fn gemini(code: &str) -> Option<IncompleteReason> {
    match code {
        "STOP" => None,
        "MAX_TOKENS" => Some(IncompleteReason::OutputLimit),
        "SAFETY"
        | "RECITATION"
        | "BLOCKLIST"
        | "PROHIBITED_CONTENT"
        | "SPII"
        | "IMAGE_SAFETY"
        | "IMAGE_PROHIBITED_CONTENT"
        | "IMAGE_RECITATION" => Some(IncompleteReason::Filtered),
        "MALFORMED_FUNCTION_CALL" | "UNEXPECTED_TOOL_CALL" | "TOO_MANY_TOOL_CALLS" => {
            Some(IncompleteReason::InvalidToolCall)
        }
        _ => Some(IncompleteReason::Unknown),
    }
}

pub(crate) fn ollama(code: &str) -> Option<IncompleteReason> {
    match code {
        "stop" => None,
        "length" => Some(IncompleteReason::OutputLimit),
        _ => Some(IncompleteReason::Unknown),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted_stops_are_protocol_specific() {
        for reason in ["stop", "tool_calls", "function_call"] {
            assert!(openai(reason).is_none());
        }
        for reason in ["end_turn", "stop_sequence", "tool_use"] {
            assert!(anthropic(reason).is_none());
        }
        assert!(ollama("stop").is_none());
        assert!(gemini("STOP").is_none());
        assert_eq!(anthropic("pause_turn"), Some(IncompleteReason::Paused));
        assert_eq!(gemini("MALFORMED_FUNCTION_CALL"), Some(IncompleteReason::InvalidToolCall));
        assert_eq!(anthropic("model_context_window_exceeded"), Some(IncompleteReason::OutputLimit));
        for error in [openai("unrecognized"), anthropic("stop"), gemini("OTHER"), ollama("load")] {
            assert_eq!(error, Some(IncompleteReason::Unknown));
        }
    }
}
