//! Shared cancellable SSE transport and Anthropic Messages decoder.
//!
//! [`AnthropicStreamState`] turns the buffered [`BufferedSseParser`] events of
//! the Anthropic Messages wire dialect into [`CompletionChunk`]s, handling the
//! four event types `content_block_start`, `content_block_delta`,
//! `content_block_stop`, and `message_stop`.
//!
//! Two connectors speak that dialect and share this one implementation so
//! their event handling can never drift apart:
//!
//! - `crate::anthropic` (`api.anthropic.com/v1/messages`)
//! - `crate::opencode` (the Zen/Go relay's Anthropic-Messages path)
//!
//! The module is intentionally crate-private: moving the machine out of
//! `crate::anthropic` must not widen that connector's public API surface.
//!
//! No dialect switch exists here on purpose. The two former copies were
//! verified byte-equivalent modulo doc wording, a blank line, and one local
//! variable rename (`args_json`/`args`) — there is no anthropic-vs-opencode
//! behavioral difference to parameterize.

use std::collections::{HashMap, VecDeque};

use concerto_core::error::{IncompleteReason, ProviderError};
use concerto_core::traits::CompletionStream;
use concerto_core::types::{CompletionChunk, CompletionUsage, ToolCall};
use concerto_core::CancellationToken;

use crate::sse::BufferedSseParser;

/// Read one completion, including connections kept open after the final
/// event. Stop polling immediately at cancellation, failure or the first
/// terminal chunk. EOF alone cannot certify a complete response.
pub(crate) fn decode_sse<S, B, E, F>(
    bytes: S,
    cancel: CancellationToken,
    mut reduce: F,
) -> CompletionStream
where
    S: futures::Stream<Item = Result<B, E>> + Send + 'static,
    B: AsRef<[u8]> + Send + 'static,
    E: std::error::Error + Send + 'static,
    F: FnMut(crate::sse::SseEvent) -> VecDeque<Result<CompletionChunk, ProviderError>>
        + Send
        + 'static,
{
    use futures::StreamExt;
    async_stream::stream! {
        let mut parser = BufferedSseParser::new();
        let mut bytes = Box::pin(bytes);
        loop {
            let chunk = tokio::select! {
                biased;
                _ = cancel.cancelled() => { yield Err(ProviderError::Cancelled); return; }
                chunk = bytes.next() => chunk,
            };
            let data = match chunk {
                Some(Ok(data)) => data,
                Some(Err(error)) => {
                    yield Err(ProviderError::StreamTransport(format!(
                        "connection dropped mid-stream: {}",
                        concerto_core::error::describe_error_chain(&error)
                    )));
                    return;
                }
                None => {
                    yield Err(ProviderError::StreamTransport(
                        "completion stream ended before its terminal event".into()
                    ));
                    return;
                }
            };
            for event in parser.push_bytes(data.as_ref()) {
                for item in reduce(event) {
                    let terminal = match &item { Ok(chunk) => chunk.is_final, Err(_) => true };
                    yield item;
                    if terminal {
                        return;
                    }
                }
            }
        }
    }
    .boxed()
}

#[derive(Default)]
struct AnthropicParseState {
    text_acc: HashMap<usize, String>,
    tool_acc: HashMap<usize, (String, String, String)>,
}

/// The shared Messages decoder for Anthropic and OpenCode.
pub(crate) struct AnthropicStreamState {
    parse: AnthropicParseState,
    pending: VecDeque<Result<CompletionChunk, ProviderError>>,
    /// Whether the request that produced this stream was rendered with
    /// loose (weak-model) tool schemas. When set, emitted tool-call
    /// arguments are re-nested from dot-notation back into the tools'
    /// original nested shape (see `crate::adapters::schema_loose`).
    pub(crate) tool_adapted: bool,
    /// Provider-reported usage merged from the events that carry it (ADR-48
    /// §4): `message_start` reports `message.usage.input_tokens`, and
    /// `message_delta` reports the cumulative `usage.output_tokens`. Attached
    /// to the `message_stop` terminal chunk only.
    usage: Option<CompletionUsage>,
    /// Set when a completed tool_use block carried unrepairable arguments.
    /// The typed error is deferred to `message_stop` so the stream still
    /// terminates with a real error instead of silently emitting a tool call
    /// with empty arguments (which the executor would run as `{}`).
    tool_parse_error: bool,
    tool_required: bool,
    pending_calls: Vec<CompletionChunk>,
    terminal_emitted: bool,
}

impl AnthropicStreamState {
    pub(crate) fn new() -> Self {
        Self {
            parse: AnthropicParseState::default(),
            pending: VecDeque::new(),
            tool_adapted: false,
            usage: None,
            tool_parse_error: false,
            tool_required: false,
            pending_calls: Vec::new(),
            terminal_emitted: false,
        }
    }

    /// Merge provider-reported token counts into the accumulated usage.
    ///
    /// Anthropic splits usage across events: `message_start` carries
    /// `message.usage.input_tokens`, `message_delta` carries the cumulative
    /// `usage.output_tokens`, and newer-API `content_block_stop` events can
    /// carry a full usage object. Only counts actually present on the wire
    /// are recorded — `None` and `0` are both legitimate reports, so no
    /// coalescing happens here (ADR-48 decision 4). The `message_start`
    /// `output_tokens` placeholder (`1`) is overwritten by the later real
    /// cumulative total.
    fn capture_usage(&mut self, data: &serde_json::Value) {
        let raw = data.get("usage").or_else(|| data.get("message")?.get("usage"));
        let Some(raw) = raw else { return };
        let input_tokens = raw["input_tokens"].as_u64();
        let output_tokens = raw["output_tokens"].as_u64();
        let reads = raw["cache_read_input_tokens"].as_u64();
        let writes = raw["cache_creation_input_tokens"].as_u64();
        let short = raw["cache_creation"]["ephemeral_5m_input_tokens"].as_u64();
        let long = raw["cache_creation"]["ephemeral_1h_input_tokens"].as_u64();
        if input_tokens.is_none()
            && output_tokens.is_none()
            && reads.is_none()
            && writes.is_none()
            && short.is_none()
            && long.is_none()
        {
            return;
        }
        let usage = self.usage.get_or_insert_with(CompletionUsage::default);
        if let Some(input) = input_tokens {
            usage.uncached_prompt_tokens = Some(input);
        }
        if let Some(reads) = reads {
            usage.cache_read_tokens = Some(reads);
        }
        if let Some(writes) = writes {
            usage.cache_write_tokens = Some(writes);
        }
        if let Some(short) = short {
            usage.cache_write_5m_tokens = Some(short);
        }
        if let Some(long) = long {
            usage.cache_write_1h_tokens = Some(long);
        }
        // Snapshots are cumulative: replace each reported component, then
        // derive the inclusive total. Never add snapshots across events.
        usage.prompt_tokens =
            match (usage.uncached_prompt_tokens, usage.cache_read_tokens, usage.cache_write_tokens)
            {
                (Some(input), Some(reads), Some(writes)) => {
                    input.checked_add(reads).and_then(|total| total.checked_add(writes))
                }
                // Legacy APIs with no cache fields report ordinary input only.
                (input, None, None) => input,
                _ => None,
            };
        if let Some(output) = output_tokens {
            usage.completion_tokens = Some(output);
        }
    }

    pub(crate) fn into_stream(
        mut self,
        response: reqwest::Response,
        cancel: CancellationToken,
    ) -> CompletionStream {
        decode_sse(response.bytes_stream(), cancel, move |event| {
            self.handle_event(event);
            std::mem::take(&mut self.pending)
        })
    }

    fn fail(&mut self, reason: IncompleteReason) {
        self.terminal_emitted = true;
        self.pending_calls.clear();
        self.pending.push_back(Err(ProviderError::incomplete_response(reason, self.usage.take())));
    }

    fn handle_event(&mut self, event: crate::sse::SseEvent) {
        if self.terminal_emitted {
            return;
        }
        if event.keepalive {
            // Liveness signal (SSE comment line): emit an empty chunk so the
            // stream stays active and the orchestrator idle timeout does not
            // fire during long keep-alive-only periods.
            self.pending.push_back(Ok(CompletionChunk {
                gemini_replay: None,
                reasoning: None,
                delta: String::new(),
                tool_call: None,
                is_final: false,
                usage: None,
            }));
            return;
        }
        let data_str = match event.data {
            Some(d) => d,
            None => return,
        };

        if data_str.trim().is_empty() || event.event.as_deref() == Some("ping") {
            return;
        }
        let data = match serde_json::from_str::<serde_json::Value>(&data_str) {
            Ok(v) if v.is_object() => v,
            _ => return self.fail(IncompleteReason::Malformed),
        };
        self.capture_usage(&data);

        let event_type = event.event.as_deref().or_else(|| data["type"].as_str()).unwrap_or("");
        if event_type == "error" || !data["error"].is_null() {
            return self.fail(IncompleteReason::Failed);
        }
        // A complete tool block can be followed by an explicit refusal
        // or token limit. Only message_stop commits a successful turn.
        for value in [&data["delta"]["stop_reason"], &data["stop_reason"]] {
            let code = match crate::termination::stop_code(value) {
                Ok(code) => code,
                Err(reason) => return self.fail(reason),
            };
            self.tool_required |= code == Some("tool_use");
            if let Some(reason) = code.and_then(crate::termination::anthropic) {
                return self.fail(reason);
            }
        }

        match event_type {
            "content_block_start" => {
                let index = data["index"].as_u64().unwrap_or(0) as usize;
                let ctype = data["content_block"]["type"].as_str().unwrap_or("");
                if ctype == "text" {
                    self.parse.text_acc.insert(index, String::new());
                } else if ctype == "tool_use" {
                    let id = data["content_block"]["id"].as_str().unwrap_or("").to_string();
                    let name = data["content_block"]["name"].as_str().unwrap_or("").to_string();
                    self.parse.tool_acc.insert(index, (id, name, String::new()));
                }
            }
            "content_block_delta" => {
                let index = data["index"].as_u64().unwrap_or(0) as usize;
                let delta = &data["delta"];
                if let Some(text) = delta.get("text").and_then(|v| v.as_str()) {
                    if let Some(acc) = self.parse.text_acc.get_mut(&index) {
                        acc.push_str(text);
                    }
                }
                if let Some(partial) = delta.get("partial_json").and_then(|v| v.as_str()) {
                    if let Some((_id, _name, args)) = self.parse.tool_acc.get_mut(&index) {
                        args.push_str(partial);
                    }
                }
            }
            "content_block_stop" => {
                let index = data["index"].as_u64().unwrap_or(0) as usize;
                if let Some(text) = self.parse.text_acc.remove(&index) {
                    self.pending.push_back(Ok(CompletionChunk {
                        gemini_replay: None,
                        reasoning: None,
                        delta: text,
                        tool_call: None,
                        is_final: false,
                        usage: None,
                    }));
                } else if let Some((id, name, args_str)) = self.parse.tool_acc.remove(&index) {
                    match crate::tool_args::parse_tool_arguments(&args_str) {
                        Ok(outcome) => {
                            let args_json = match outcome {
                                crate::tool_args::ToolArgumentParse::Value(value) => value,
                                crate::tool_args::ToolArgumentParse::Empty => {
                                    serde_json::Value::Null
                                }
                            };
                            let mut args_json = crate::protocol::ensure_arguments_object(args_json);
                            // Adaptive tool schemas: re-nest dot-notation
                            // arguments from loose-schema streams before the
                            // executor or the tool-call guard validates
                            // against the nested schema.
                            if self.tool_adapted {
                                crate::adapters::schema_loose::unflatten_tool_arguments(
                                    &mut args_json,
                                );
                            }
                            self.pending_calls.push(CompletionChunk {
                                tool_call: Some(ToolCall {
                                    id,
                                    name,
                                    arguments: args_json,
                                    ..Default::default()
                                }),
                                ..CompletionChunk::keepalive()
                            });
                        }
                        Err(error) => {
                            tracing::warn!(
                                    tool_name = %name,
                                    raw_len = error.raw_len,
                            parse_error = %error.source,
                                    "tool arguments could not be parsed"
                                );
                            self.tool_parse_error = true;
                        }
                    }
                }
            }
            "message_stop" => {
                self.terminal_emitted = true;
                if self.tool_parse_error
                    || !self.parse.tool_acc.is_empty()
                    || self.pending_calls.iter().any(|chunk| {
                        chunk.tool_call.as_ref().is_some_and(|call| call.name.trim().is_empty())
                    })
                    || (self.pending_calls.is_empty() && self.tool_required)
                {
                    self.fail(IncompleteReason::InvalidToolCall);
                } else if !self.parse.text_acc.is_empty() {
                    self.fail(IncompleteReason::Malformed);
                } else {
                    self.pending.extend(self.pending_calls.drain(..).map(Ok));
                    self.pending.push_back(Ok(CompletionChunk {
                        gemini_replay: None,
                        reasoning: None,
                        delta: String::new(),
                        tool_call: None,
                        is_final: true,
                        usage: self.usage.take(),
                    }));
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Tests — the machine's behavior, moved here verbatim from the two connectors
// that used to carry a private copy each (the two copies of
// `stream_captures_usage_on_final_chunk` collapsed into one).
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_anthropic_arguments_retain_late_usage_without_echoing_the_payload() {
        let mut state = AnthropicStreamState::new();
        for (name, body) in [
            (
                "content_block_start",
                r#"{"index":0,"content_block":{"type":"tool_use","id":"t","name":"write"}}"#,
            ),
            (
                "content_block_delta",
                r#"{"index":0,"delta":{"partial_json":"private-malformed-input"}}"#,
            ),
            ("content_block_stop", r#"{"index":0}"#),
            (
                "message_delta",
                r#"{"delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":7}}"#,
            ),
            ("message_stop", "{}"),
        ] {
            state.handle_event(crate::sse::SseEvent {
                event: Some(name.into()),
                data: Some(body.into()),
                id: None,
                keepalive: false,
            });
        }
        assert_eq!(state.pending.len(), 1);
        let error = state.pending[0].as_ref().unwrap_err();
        assert!(matches!(
            error,
            ProviderError::IncompleteResponse { reason: IncompleteReason::InvalidToolCall, .. }
        ));
        assert_eq!(error.reported_usage().unwrap().completion_tokens, Some(7));
        assert!(!error.to_string().contains("private"));
    }

    #[test]
    fn incomplete_response_anthropic_rejects_broken_frames_and_missing_blocks() {
        for (event, data, expected) in [
            ("error", r#"{"error":{"message":"private"}}"#, IncompleteReason::Failed),
            ("message_delta", r#"{"delta":{"stop_reason":false}}"#, IncompleteReason::Malformed),
            ("content_block_delta", "{", IncompleteReason::Malformed),
            (
                "message_delta",
                r#"{"delta":{"stop_reason":"tool_use"}}"#,
                IncompleteReason::InvalidToolCall,
            ),
            (
                "content_block_start",
                r#"{"index":0,"content_block":{"type":"text"}}"#,
                IncompleteReason::Malformed,
            ),
        ] {
            let mut state = AnthropicStreamState::new();
            for (name, body) in [(event, data), ("message_stop", "{}"), ("message_stop", "{}")] {
                state.handle_event(crate::sse::SseEvent {
                    event: Some(name.into()),
                    data: Some(body.into()),
                    id: None,
                    keepalive: false,
                });
            }
            assert_eq!(state.pending.len(), 1, "{event}");
            let error = state.pending[0].as_ref().unwrap_err();
            assert!(
                matches!(error, ProviderError::IncompleteResponse {reason, ..} if *reason == expected)
            );
            assert!(!error.to_string().contains("private"));
        }
    }

    #[tokio::test]
    async fn shared_sse_transport_handles_eof_idle_cancellation_and_open_terminal() {
        use futures::StreamExt;
        type Frame = Result<&'static [u8], std::io::Error>;
        let decode = |event: crate::sse::SseEvent| {
            let mut chunk = CompletionChunk::keepalive();
            chunk.is_final = event.data.as_deref() == Some("end");
            VecDeque::from([Ok(chunk)])
        };
        let mut empty =
            decode_sse(futures::stream::empty::<Frame>(), CancellationToken::new(), decode);
        assert!(matches!(empty.next().await, Some(Err(ProviderError::StreamTransport(_)))));
        assert!(empty.next().await.is_none());

        let cancel = CancellationToken::new();
        let mut idle = decode_sse(futures::stream::pending::<Frame>(), cancel.clone(), decode);
        assert!(futures::poll!(idle.next()).is_pending());
        cancel.cancel();
        assert!(matches!(
            futures::poll!(idle.next()),
            std::task::Poll::Ready(Some(Err(ProviderError::Cancelled)))
        ));
        let complete: Frame = Ok(b"data: end\n\ndata: late\n\n");
        let bytes = futures::stream::iter([complete]).chain(futures::stream::pending());
        let mut done = decode_sse(bytes, CancellationToken::new(), decode);
        assert!(
            matches!(futures::poll!(done.next()), std::task::Poll::Ready(Some(Ok(chunk))) if chunk.is_final)
        );
        assert!(matches!(futures::poll!(done.next()), std::task::Poll::Ready(None)));
    }

    #[test]
    fn cached_input_is_inclusive_and_snapshots_do_not_double_count() {
        let mut state = AnthropicStreamState::new();
        let start = serde_json::json!({"message": {"usage": {
            "input_tokens": 100, "cache_read_input_tokens": 300,
            "cache_creation_input_tokens": 600,
            "cache_creation": {"ephemeral_5m_input_tokens": 400,
                "ephemeral_1h_input_tokens": 200}
        }}});
        state.capture_usage(&start);
        state.capture_usage(&start);
        state.capture_usage(&serde_json::json!({"usage": {"output_tokens": 25}}));
        let usage = state.usage.unwrap();
        assert_eq!(usage.prompt_tokens, Some(1000));
        assert_eq!(usage.uncached_prompt_tokens, Some(100));
        assert_eq!(usage.cache_read_tokens, Some(300));
        assert_eq!(usage.cache_write_tokens, Some(600));
        assert_eq!(usage.cache_write_5m_tokens, Some(400));
        assert_eq!(usage.cache_write_1h_tokens, Some(200));
        assert_eq!(usage.completion_tokens, Some(25));
    }

    #[test]
    fn partial_cache_components_do_not_fabricate_an_input_total() {
        let mut state = AnthropicStreamState::new();
        state.capture_usage(&serde_json::json!({"usage": {
            "input_tokens": 10, "cache_read_input_tokens": 20
        }}));
        assert_eq!(state.usage.unwrap().prompt_tokens, None);
        state.capture_usage(&serde_json::json!({"usage": {"cache_creation_input_tokens": 0}}));
        assert_eq!(state.usage.unwrap().prompt_tokens, Some(30));
    }

    #[test]
    fn ttl_only_snapshot_preserves_write_breakdown() {
        let mut state = AnthropicStreamState::new();
        state.capture_usage(&serde_json::json!({"usage": {
            "cache_creation": {"ephemeral_5m_input_tokens": 20, "ephemeral_1h_input_tokens": 30}
        }}));
        let usage = state.usage.unwrap();
        assert_eq!(usage.cache_write_5m_tokens, Some(20));
        assert_eq!(usage.cache_write_1h_tokens, Some(30));
        assert_eq!(usage.prompt_tokens, None);
        assert_eq!(usage.cache_write_tokens, None);
    }

    #[test]
    fn parse_state_default_is_empty() {
        let state = AnthropicParseState::default();
        assert!(state.text_acc.is_empty());
        assert!(state.tool_acc.is_empty());
    }

    #[test]
    fn anthropic_stream_text_only() {
        let mut state = AnthropicStreamState::new();
        let event = |etype: &str, data: &str| crate::sse::SseEvent {
            event: Some(etype.to_string()),
            data: Some(data.to_string()),
            id: None,
            keepalive: false,
        };

        state.handle_event(event(
            "content_block_start",
            r#"{"index":0,"content_block":{"type":"text"}}"#,
        ));
        state.handle_event(event(
            "content_block_delta",
            r#"{"index":0,"delta":{"type":"text_delta","text":"Hello"}}"#,
        ));
        state.handle_event(event(
            "content_block_delta",
            r#"{"index":0,"delta":{"type":"text_delta","text":" world"}}"#,
        ));
        state.handle_event(event("content_block_stop", r#"{"index":0}"#));
        state.handle_event(event("message_stop", "{}"));

        let chunks: Vec<CompletionChunk> = state.pending.drain(..).map(|r| r.unwrap()).collect();
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].delta, "Hello world");
        assert!(!chunks[0].is_final);
        assert!(chunks[1].is_final);
    }

    #[test]
    fn incomplete_response_discards_even_closed_tool_blocks_after_a_stop() {
        use concerto_core::error::IncompleteReason;
        let event = |kind: &str, data: serde_json::Value| crate::sse::SseEvent {
            event: Some(kind.into()),
            data: Some(data.to_string()),
            id: None,
            keepalive: false,
        };
        for (code, expected) in [
            ("max_tokens", IncompleteReason::OutputLimit),
            ("refusal", IncompleteReason::Filtered),
            ("pause_turn", IncompleteReason::Paused),
        ] {
            let mut state = AnthropicStreamState::new();
            state.handle_event(event(
                "message_start",
                serde_json::json!({
                    "message":{"usage":{"input_tokens":13}}
                }),
            ));
            state.handle_event(event(
                "content_block_start",
                serde_json::json!({
                    "index":0, "content_block":{"type":"tool_use","id":"partial","name":"read"}
                }),
            ));
            state.handle_event(event("content_block_stop", serde_json::json!({"index":0})));
            assert!(state.pending.is_empty());
            state.handle_event(event(
                "message_delta",
                serde_json::json!({
                    "delta":{"stop_reason":code},"usage":{"output_tokens":7}
                }),
            ));
            state.handle_event(event("message_stop", serde_json::json!({})));
            assert_eq!(state.pending.len(), 1);
            let error = state.pending[0].as_ref().unwrap_err();
            assert!(matches!(error, ProviderError::IncompleteResponse {
                reason, ..
            } if *reason == expected));
            let usage = error.reported_usage().unwrap();
            assert_eq!((usage.prompt_tokens, usage.completion_tokens), (Some(13), Some(7)));
        }
    }

    #[test]
    fn anthropic_stream_tool_use() {
        let mut state = AnthropicStreamState::new();
        let event = |etype: &str, data: &str| crate::sse::SseEvent {
            event: Some(etype.to_string()),
            data: Some(data.to_string()),
            id: None,
            keepalive: false,
        };

        state.handle_event(event(
            "content_block_start",
            r#"{"index":0,"content_block":{"type":"tool_use","id":"call_1","name":"shell"}}"#,
        ));
        state.handle_event(event(
            "content_block_delta",
            r#"{"index":0,"delta":{"type":"input_json_delta","partial_json":"{\"command\":"}}"#,
        ));
        state.handle_event(event(
            "content_block_delta",
            r#"{"index":0,"delta":{"type":"input_json_delta","partial_json":"\"ls\"}"}}"#,
        ));
        state.handle_event(event("content_block_stop", r#"{"index":0}"#));
        state.handle_event(event("message_stop", "{}"));

        let chunks: Vec<CompletionChunk> = state.pending.drain(..).map(|r| r.unwrap()).collect();
        assert_eq!(chunks.len(), 2);
        let tc = chunks[0].tool_call.as_ref().unwrap();
        assert_eq!(tc.id, "call_1");
        assert_eq!(tc.name, "shell");
        assert_eq!(tc.arguments, serde_json::json!({"command": "ls"}));
        assert!(chunks[1].is_final);
    }

    #[test]
    fn anthropic_stream_keepalive_emits_empty_chunk() {
        let mut state = AnthropicStreamState::new();
        state.handle_event(crate::sse::SseEvent {
            event: None,
            data: None,
            id: None,
            keepalive: true,
        });
        assert_eq!(state.pending.len(), 1);
        let chunk = state.pending.pop_front().unwrap().unwrap();
        assert!(chunk.delta.is_empty());
        assert!(!chunk.is_final);
    }

    #[test]
    fn anthropic_stream_tool_empty_args_coerce_to_object() {
        let mut state = AnthropicStreamState::new();
        let event = |etype: &str, data: &str| crate::sse::SseEvent {
            event: Some(etype.to_string()),
            data: Some(data.to_string()),
            id: None,
            keepalive: false,
        };

        state.handle_event(event(
            "content_block_start",
            r#"{"index":0,"content_block":{"type":"tool_use","id":"call_2","name":"noop"}}"#,
        ));
        // No argument deltas — empty tool call.
        state.handle_event(event("content_block_stop", r#"{"index":0}"#));
        state.handle_event(event("message_stop", "{}"));

        let chunks: Vec<CompletionChunk> = state.pending.drain(..).map(|r| r.unwrap()).collect();
        let tc = chunks[0].tool_call.as_ref().unwrap();
        assert!(tc.arguments.is_object(), "empty args must coerce to object");
        assert_eq!(tc.arguments, serde_json::json!({}));
    }

    /// ADR-48 §4: `message_start` input_tokens and `message_delta`
    /// output_tokens are merged and attached to the `message_stop` terminal
    /// chunk only; intermediate content chunks carry no usage.
    #[test]
    fn stream_captures_usage_on_final_chunk() {
        let mut state = AnthropicStreamState::new();
        let event = |event_type: &str, data: &str| crate::sse::SseEvent {
            event: Some(event_type.to_string()),
            data: Some(data.to_string()),
            id: None,
            keepalive: false,
        };

        state.handle_event(event(
            "message_start",
            r#"{"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","model":"claude-4","content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":25,"output_tokens":1}}}"#,
        ));
        state.handle_event(event(
            "content_block_start",
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
        ));
        state.handle_event(event(
            "content_block_delta",
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hello"}}"#,
        ));
        state.handle_event(event(
            "content_block_stop",
            r#"{"type":"content_block_stop","index":0}"#,
        ));
        state.handle_event(event(
            "message_delta",
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":15}}"#,
        ));
        state.handle_event(event("message_stop", r#"{"type":"message_stop"}"#));

        let chunks: Vec<CompletionChunk> =
            state.pending.drain(..).map(|result| result.expect("chunk emitted")).collect();
        assert!(
            chunks[..chunks.len() - 1].iter().all(|chunk| !chunk.is_final),
            "only the final chunk is terminal"
        );
        assert_eq!(chunks[0].usage, None, "content deltas carry no usage");
        let terminal = chunks.last().expect("terminal chunk");
        assert!(terminal.is_final);
        assert_eq!(
            terminal.usage,
            Some(CompletionUsage {
                prompt_tokens: Some(25),
                completion_tokens: Some(15),
                uncached_prompt_tokens: Some(25),
                ..CompletionUsage::default()
            })
        );
        crate::testing::assert_terminal_usage_contract(&chunks);
    }

    /// A stream that reports usage but never reaches `message_stop` must not
    /// emit anything: the terminal chunk (the only one carrying usage) is
    /// produced by `message_stop` alone.
    #[test]
    fn message_delta_without_message_stop_emits_nothing() {
        let mut state = AnthropicStreamState::new();
        let event = crate::sse::SseEvent {
            event: Some("message_delta".to_string()),
            data: Some(r#"{"type":"message_delta","usage":{}}"#.to_string()),
            id: None,
            keepalive: false,
        };
        state.handle_event(event);
        assert!(state.usage.is_none(), "counts-less usage must stay None");
        assert!(
            state.pending.is_empty(),
            "message_delta alone emits no chunk; usage surfaces on message_stop"
        );
    }

    /// ADR-48 §4: usage objects with no token counts are not measurements
    /// and must not be surfaced as one (mirrors the OpenAI capture rule).
    #[test]
    fn stream_ignores_usage_without_counts() {
        let mut state = AnthropicStreamState::new();
        let event = |etype: &str, data: &str| crate::sse::SseEvent {
            event: Some(etype.to_string()),
            data: Some(data.to_string()),
            id: None,
            keepalive: false,
        };

        // Both usage-bearing event shapes arrive with empty usage objects:
        // no counts means no measurement, so usage stays `None`.
        state.handle_event(event(
            "message_start",
            r#"{"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","model":"claude-4","content":[],"stop_reason":null,"stop_sequence":null,"usage":{}}}"#,
        ));
        state.handle_event(event(
            "message_delta",
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{}}"#,
        ));
        state.handle_event(event("message_stop", r#"{"type":"message_stop"}"#));

        assert!(state.usage.is_none(), "counts-less usage must stay None");
        let chunks: Vec<CompletionChunk> =
            state.pending.drain(..).map(|result| result.unwrap()).collect();
        let terminal = chunks.last().unwrap();
        assert!(terminal.is_final);
        assert_eq!(
            terminal.usage, None,
            "counts-less usage must not surface on the terminal chunk"
        );
        crate::testing::assert_terminal_usage_contract(&chunks);
    }
}
