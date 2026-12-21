use async_stream::stream;
use async_trait::async_trait;
use concerto_core::error::{describe_error_chain, IncompleteReason, ProviderError};
use concerto_core::traits::{CompletionStream, LlmProvider};
use concerto_core::types::{
    CompletionChunk, CompletionRequest, CompletionUsage, ModelInfo, TokenBudget,
};
use concerto_core::CancellationToken;
use futures::stream::StreamExt;

use crate::adapters::{Dialect, OllamaChatDialect, ReasoningEcho};

pub struct OllamaProvider {
    base_url: String,
    model: String,
    timeout_secs: u64,
    dialect: OllamaChatDialect,
    /// Tool-schema presentation tier (adaptive tool schemas). Resolved per
    /// request against the actual model name; `Auto` (default) keeps every
    /// non-weak model on the verbatim strict schema.
    tool_schema_mode: concerto_config::ToolSchemaMode,
    /// Provider-advertised per-model tool-calling capability (ADR-66 §3
    /// precedence level 2) — Ollama publishes `capabilities` containing
    /// `"tools"` in its model listing. `None` when unknown; beats the
    /// last-resort name heuristic.
    advertised_tool_support: Option<bool>,
}

impl OllamaProvider {
    pub fn new(model: String, timeout_secs: u64) -> Self {
        Self {
            base_url: "http://localhost:11434".to_string(),
            model,
            timeout_secs,
            dialect: OllamaChatDialect,
            tool_schema_mode: concerto_config::ToolSchemaMode::default(),
            advertised_tool_support: None,
        }
    }

    pub fn with_base_url(mut self, base_url: String) -> Self {
        self.base_url = base_url;
        self
    }

    /// Set the tool-schema presentation mode (adaptive tool schemas).
    ///
    /// Defaults to [`concerto_config::ToolSchemaMode::Auto`]: weak
    /// tool-calling models (name heuristic) get loose schemas (flattened
    /// nested objects, enum descriptions, argument examples) and the
    /// connector re-nests dot-notation arguments on the way back; every
    /// other model keeps the verbatim strict schema and byte-identical wire
    /// output. See `crate::adapters::schema_loose`.
    pub fn with_tool_schema_mode(mut self, mode: concerto_config::ToolSchemaMode) -> Self {
        self.tool_schema_mode = mode;
        self
    }

    /// Set the provider-advertised per-model tool-calling capability
    /// (ADR-66 §3 precedence level 2).
    pub fn with_advertised_tool_support(mut self, advertised: Option<bool>) -> Self {
        self.advertised_tool_support = advertised;
        self
    }
}

#[async_trait]
impl LlmProvider for OllamaProvider {
    async fn test_connection(&self, _cancel: CancellationToken) -> Result<(), ProviderError> {
        let client = crate::new_client(self.timeout_secs);
        let url = format!("{}/api/tags", self.base_url);
        let resp = client.get(&url).send().await.map_err(|e| {
            ProviderError::Other(format!("ollama connection failed: {}", describe_error_chain(&e)))
        })?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(ProviderError::Other(format!("ollama returned {}", resp.status())))
        }
    }

    async fn list_models(
        &self,
        _cancel: CancellationToken,
    ) -> Result<Vec<ModelInfo>, ProviderError> {
        let client = crate::new_client(self.timeout_secs);
        let url = format!("{}/api/tags", self.base_url);
        let resp = client.get(&url).send().await.map_err(|e| {
            ProviderError::Other(format!("ollama list_models failed: {}", describe_error_chain(&e)))
        })?;

        if !resp.status().is_success() {
            return Err(ProviderError::Other(format!(
                "ollama list_models returned {}",
                resp.status()
            )));
        }

        let json: serde_json::Value = resp.json().await.map_err(|e| {
            ProviderError::Other(format!(
                "ollama list_models parse failed: {}",
                describe_error_chain(&e)
            ))
        })?;

        let models = json["models"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| {
                        let name = v["name"].as_str()?;
                        // ADR-66 §3 level 2: Ollama advertises per-model
                        // capability flags on `/api/tags` (`capabilities`:
                        // ["completion", "tools", ...]). `None` when the
                        // entry carries no capabilities array (older
                        // servers) — resolution then falls through to the
                        // family table / provider default.
                        let supports_tool_calling = v["capabilities"].as_array().map(|caps| {
                            caps.iter().filter_map(serde_json::Value::as_str).any(|c| c == "tools")
                        });
                        Some(ModelInfo {
                            id: name.to_string(),
                            name: Some(name.to_string()),
                            owned_by: None,
                            supports_tool_calling,
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        Ok(models)
    }

    async fn stream_completion(
        &self,
        request: CompletionRequest,
        cancel: CancellationToken,
    ) -> Result<CompletionStream, ProviderError> {
        let span = tracing::info_span!(
            "provider.stream_completion",
            provider = "ollama",
            model = %request.model,
        );
        let _guard = span.enter();

        let client = crate::new_client(self.timeout_secs);
        let url = format!("{}/api/chat", self.base_url);
        let model =
            if request.model.is_empty() { self.model.clone() } else { request.model.clone() };

        // Adaptive tool schemas + non-streamed transport (weak-model tier):
        // when the resolved model matches the loose tier, rewrite the
        // request's tool definitions in place before the dialect renders the
        // body AND request the completion non-streamed so tool-call
        // arguments arrive whole. Strict models are untouched — their wire
        // output stays byte-identical (streamed).
        let mut request = request;
        let resolved_mode = crate::capability::resolve_tool_schema_mode(
            "ollama",
            &model,
            self.tool_schema_mode,
            self.advertised_tool_support,
        );
        let tool_adapted =
            crate::adapters::schema_loose::non_streaming_transport_active(resolved_mode, &model);
        if tool_adapted {
            if let Some(tools) = request.tools.as_mut() {
                crate::adapters::schema_loose::adapt_tool_definitions(tools);
                tracing::debug!(
                    model = %model,
                    tools = tools.len(),
                    "weak-model loose tool schemas applied (flattened + examples)"
                );
            }
            request.stream = false;
            tracing::info!(
                model = %model,
                "weak tool-calling model: requesting non-streamed completion (stream=false)"
            );
        }

        // Request-body rendering now lives in `crate::adapters::ollama`
        // (`OllamaChatDialect`); stream parsing remains here in the connector.
        let body = self.dialect.render_chat_body(&request, &model, ReasoningEcho::IfPresent);

        let response = {
            let client = &client;
            let url = &url;
            let body = &body;
            tokio::select! {
                _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
                result = async {
                    let r = client
                        .post(url)
                        .header("Content-Type", "application/json")
                        .json(body)
                        .send()
                        .await
                        .map_err(|e| ProviderError::Network(format!("request failed: {}", describe_error_chain(&e))))?;

                    if !r.status().is_success() {
                        let status = r.status();
                        let retry_after = crate::retry::parse_retry_after(r.headers());
                        let text = r.text().await.unwrap_or_default();
                        return Err(crate::retry::map_http_error(
                            status,
                            &text,
                            retry_after,
                        ));
                    }
                    Ok(r)
                } => { result? }
            }
        };

        let cancel = cancel.clone();
        let s = stream! {
            let mut byte_stream = response.bytes_stream();
            let mut buf: Vec<u8> = Vec::new();
            let mut state = OllamaStreamState::default();
            loop {
                let chunk = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => { yield Err(ProviderError::Cancelled); return; }
                    chunk = byte_stream.next() => chunk,
                };
                let Some(chunk) = chunk else { break };
                let items = match chunk {
                    Ok(bytes) => {
                        buf.extend_from_slice(&bytes);
                        let mut items = Vec::new();
                        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                            // Strip a trailing '\r' from CRLF line endings.
                            let mut line_bytes = buf[..pos].to_vec();
                            if matches!(line_bytes.last(), Some(b'\r')) {
                                line_bytes.pop();
                            }
                            buf.drain(..pos + 1);
                            let Ok(line) = String::from_utf8(line_bytes) else {
                                yield Err(ProviderError::incomplete_response(IncompleteReason::Malformed, state.usage));
                                return;
                            };
                            if line.is_empty() { continue; }
                            items.extend(state.handle_line(&line, tool_adapted));
                            if state.terminal { break; }
                        }
                        items
                    }
                    // Stream-retry: a transport fault
                    // mid-stream is retriable (tools execute only
                    // post-assembly — re-issue is side-effect-free within
                    // the bounded attempt budget); framing/parse failures
                    // inside a healthy stream stay fatal.
                    Err(e) => vec![Err(ProviderError::StreamTransport(format!(
                        "connection dropped mid-stream: {}",
                        describe_error_chain(&e)
                    )))]
                };
                for item in items {
                    if item.is_err() { state.terminal = true; }
                    yield item;
                }
                if state.terminal { return; }
            }
            // A non-streamed response body (`stream: false`, the weak-model
            // tier) is a single JSON object that may arrive without a
            // trailing newline: flush the residual buffer as the final line
            // so its full message and `done: true` are not dropped.
            if !buf.is_empty() {
                let Ok(residual) = std::str::from_utf8(&buf) else {
                    yield Err(ProviderError::incomplete_response(IncompleteReason::Malformed, state.usage));
                    return;
                };
                if !residual.trim().is_empty() {
                    for item in state.handle_line(residual.trim(), tool_adapted) {
                        yield item;
                    }
                }
            }
            if !state.terminal {
                yield Err(ProviderError::StreamTransport("Ollama stream ended before done".into()));
            }
        }
        .boxed();

        Ok(s)
    }

    fn context_capacity(&self, _model: &str) -> TokenBudget {
        TokenBudget::new(8_192, 1_024)
    }

    fn approximate_cost(&self, _tokens_in: u64, _tokens_out: u64) -> f64 {
        // Ollama is local/self-hosted; no provider-billed API cost is recorded.
        0.0
    }

    fn provider_name(&self) -> &'static str {
        "ollama"
    }
}

/// A later NDJSON line can mark earlier tool calls as truncated.
/// Hold those calls until the final record confirms normal termination.
#[derive(Default)]
struct OllamaStreamState {
    pending_calls: Vec<CompletionChunk>,
    usage: Option<CompletionUsage>,
    terminal: bool,
}

impl OllamaStreamState {
    fn handle_line(
        &mut self,
        line: &str,
        adapted: bool,
    ) -> Vec<Result<CompletionChunk, ProviderError>> {
        let mut items = Vec::new();
        if self.terminal {
            return items;
        }
        for item in ollama_line_to_chunks(line, adapted, &mut self.usage) {
            match item {
                Err(error) => {
                    self.terminal = true;
                    self.pending_calls.clear();
                    items.push(Err(error));
                }
                Ok(chunk) if chunk.is_final => {
                    self.terminal = true;
                    items.extend(self.pending_calls.drain(..).map(Ok));
                    items.push(Ok(chunk));
                }
                Ok(chunk) if chunk.tool_call.is_some() => self.pending_calls.push(chunk),
                Ok(chunk) => items.push(Ok(chunk)),
            }
        }
        items
    }
}

/// Reduce one Ollama response line into canonical completion chunks.
///
/// Both transports share this shape: streaming emits one NDJSON object per
/// line, and a non-streamed response (`stream: false`, the weak-model tier)
/// is a single JSON object carrying the full `message` and `done: true`.
/// Tool-call arguments arrive as complete, already-parsed JSON values in both
/// cases (Ollama never accumulates a JSON *string* from fragments), so this
/// connector has no string-parse failure path and cannot exhibit
/// streamed-argument truncation; the shared [`crate::tool_args`] repair module
/// is therefore not wired here. Loose-schema dot-notation keys are re-nested
/// whenever the request was rendered with adapted schemas.
///
/// `usage` accumulates the provider-reported token counts (ADR-48 §4) across
/// lines: Ollama emits `prompt_eval_count` / `eval_count` on every streamed
/// object, so the last observation (the final `done: true` line) wins. The
/// terminal chunk attached to the `done: true` line takes the accumulated
/// value, leaving it drained for the stream.
fn ollama_line_to_chunks(
    line: &str,
    tool_adapted: bool,
    usage: &mut Option<CompletionUsage>,
) -> Vec<Result<CompletionChunk, ProviderError>> {
    let mut items = Vec::new();
    match serde_json::from_str::<serde_json::Value>(line) {
        Ok(json) => {
            // ADR-48 §4: Ollama reports input/output tokens as
            // `prompt_eval_count` / `eval_count`. Only counts actually present
            // on the wire are recorded — `None` and `0` are both legitimate
            // reports, so no coalescing happens here. A line with no counts
            // is not a measurement and leaves the accumulator untouched.
            let prompt_tokens = json["prompt_eval_count"].as_u64();
            let completion_tokens = json["eval_count"].as_u64();
            if prompt_tokens.is_some() || completion_tokens.is_some() {
                let counts = usage.get_or_insert_with(CompletionUsage::default);
                counts.prompt_tokens = prompt_tokens.or(counts.prompt_tokens);
                counts.completion_tokens = completion_tokens.or(counts.completion_tokens);
            }
            if !json["error"].is_null() {
                return vec![Err(ProviderError::incomplete_response(
                    IncompleteReason::Failed,
                    usage.take(),
                ))];
            }
            let done = json["done"].as_bool().unwrap_or(false);
            let failure = match crate::termination::stop_code(&json["done_reason"]) {
                Ok(code) => code.and_then(crate::termination::ollama),
                Err(reason) => Some(reason),
            };
            if let Some(reason) = failure {
                return vec![Err(ProviderError::incomplete_response(reason, usage.take()))];
            }
            if let Some(content) = json["message"]["content"].as_str() {
                if !content.is_empty() {
                    items.push(Ok(CompletionChunk {
                        gemini_replay: None,
                        reasoning: None,
                        delta: content.to_string(),
                        tool_call: None,
                        is_final: false,
                        usage: None,
                    }));
                }
            }
            // Parse tool calls from the message (Ollama follows
            // OpenAI's format: tool_calls[].function.{name, arguments}).
            if let Some(tcs) = json["message"]["tool_calls"].as_array() {
                for tc in tcs {
                    let func = &tc["function"];
                    let Some(name) = func["name"].as_str().filter(|name| !name.trim().is_empty())
                    else {
                        return vec![Err(ProviderError::incomplete_response(
                            IncompleteReason::InvalidToolCall,
                            usage.take(),
                        ))];
                    };
                    let mut args =
                        func.get("arguments").cloned().unwrap_or(serde_json::Value::Null);
                    // Adaptive tool schemas: re-nest dot-notation
                    // arguments from loose-schema responses before the
                    // executor or tool-call guard sees them.
                    if tool_adapted {
                        crate::adapters::schema_loose::unflatten_tool_arguments(&mut args);
                    }
                    // Separate two calls to the same tool within a turn.
                    let id = tc["id"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("oc_{}", concerto_core::ids::Ulid::new()));
                    items.push(Ok(CompletionChunk {
                        gemini_replay: None,
                        reasoning: None,
                        delta: String::new(),
                        tool_call: Some(concerto_core::types::ToolCall {
                            id,
                            name: name.to_string(),
                            arguments: args,

                            ..Default::default()
                        }),
                        is_final: false,
                        usage: None,
                    }));
                }
            }
            if done {
                items.push(Ok(CompletionChunk {
                    gemini_replay: None,
                    reasoning: None,
                    delta: String::new(),
                    tool_call: None,
                    is_final: true,
                    usage: usage.take(),
                }));
            }
        }
        Err(_) => {
            items.push(Err(ProviderError::incomplete_response(
                IncompleteReason::Malformed,
                usage.take(),
            )));
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A non-streamed response body (`stream: false`, the weak-model tier) is
    /// one JSON object with the full message: it reduces to content, ONE
    /// whole tool-call arguments object, and the terminal chunk — exactly the
    /// shapes the streaming transport emits.
    #[test]
    fn non_stream_body_reduces_to_whole_tool_call_and_final() {
        let body = serde_json::json!({
            "model": "mimo-v2.5:latest",
            "message": {
                "role": "assistant",
                "content": "Reading the file.",
                "tool_calls": [{
                    "function": {
                        "name": "filesystem",
                        "arguments": {"operation": "read", "path": "src/main.rs"}
                    }
                }]
            },
            "done": true,
            "done_reason": "stop"
        });

        let chunks: Vec<CompletionChunk> =
            ollama_line_to_chunks(&body.to_string(), false, &mut None)
                .into_iter()
                .map(|result| result.expect("chunk emitted"))
                .collect();

        assert_eq!(chunks.len(), 3, "content + tool call + final");
        assert_eq!(chunks[0].delta, "Reading the file.");
        let tool = chunks[1].tool_call.as_ref().expect("tool-call chunk");
        assert_eq!(tool.name, "filesystem");
        assert_eq!(
            tool.arguments,
            serde_json::json!({"operation": "read", "path": "src/main.rs"}),
            "arguments must arrive as ONE whole object, not truncated deltas"
        );
        assert!(chunks[2].is_final);
    }

    /// Dotted arguments emitted under loose schemas are re-nested before
    /// leaving the connector, on both transports.
    #[test]
    fn incomplete_response_defers_ollama_tool_calls_until_successful_done() {
        let call = serde_json::json!({"message":{"tool_calls":[{
            "function":{"name":"read","arguments":{"path":"source"}}
        }]},"done":false});
        for reason in ["length", "stop"] {
            let mut state = OllamaStreamState::default();
            assert!(state.handle_line(&call.to_string(), false).is_empty());
            let done = serde_json::json!({
                "done":true,"done_reason":reason,"prompt_eval_count":8,"eval_count":7
            });
            let items = state.handle_line(&done.to_string(), false);
            if reason == "length" {
                assert_eq!(items.len(), 1);
                let error = items[0].as_ref().unwrap_err();
                assert!(matches!(
                    error,
                    ProviderError::IncompleteResponse {
                        reason: concerto_core::error::IncompleteReason::OutputLimit,
                        ..
                    }
                ));
                assert_eq!(error.reported_usage().unwrap().completion_tokens, Some(7));
            } else {
                assert_eq!(items.len(), 2);
                assert!(items[0].as_ref().unwrap().tool_call.is_some());
                assert!(items[1].as_ref().unwrap().is_final);
            }
            assert!(state.handle_line(&done.to_string(), false).is_empty());
        }
    }

    #[test]
    fn tool_adapted_line_unflattens_dotted_arguments() {
        let line = serde_json::json!({
            "message": {"tool_calls": [{
                "function": {"name": "runner", "arguments": {"config.mode": "fast"}}
            }]},
            "done": false
        })
        .to_string();

        let chunks: Vec<CompletionChunk> = ollama_line_to_chunks(&line, true, &mut None)
            .into_iter()
            .map(|result| result.expect("chunk emitted"))
            .collect();
        let tool = chunks[0].tool_call.as_ref().expect("tool-call chunk");
        assert_eq!(tool.arguments, serde_json::json!({"config": {"mode": "fast"}}));
    }

    #[test]
    fn incomplete_response_ollama_discards_calls_and_keeps_split_usage() {
        for (last, expected) in [
            (r#"{"done":true,"eval_count":0,"error":"private"}"#, IncompleteReason::Failed),
            (
                r#"{"done":true,"eval_count":0,"message":{"tool_calls":[{}]}}"#,
                IncompleteReason::InvalidToolCall,
            ),
        ] {
            let mut state = OllamaStreamState::default();
            assert!(state.handle_line(
                r#"{"prompt_eval_count":4,"message":{"tool_calls":[{"function":{"name":"write"}}]}}"#,
                false,
            ).is_empty());
            let items = state.handle_line(last, false);
            assert_eq!(items.len(), 1);
            let error = items[0].as_ref().unwrap_err();
            assert!(
                matches!(error, ProviderError::IncompleteResponse {reason, ..} if *reason == expected)
            );
            assert!(!error.to_string().contains("private"));
            let used = error.reported_usage().unwrap();
            assert_eq!((used.prompt_tokens, used.completion_tokens), (Some(4), Some(0)));
        }
    }

    #[test]
    fn same_tool_calls_have_distinct_ids_and_explicit_ids_survive() {
        let mut state = OllamaStreamState::default();
        let items = state.handle_line(
            r#"{"done":true,"message":{"tool_calls":[
            {"function":{"name":"read"}},{"function":{"name":"read"}},
            {"id":"given","function":{"name":"read"}}
        ]}}"#,
            false,
        );
        let calls =
            items.into_iter().map(Result::unwrap).filter_map(|c| c.tool_call).collect::<Vec<_>>();
        assert_eq!(calls.len(), 3);
        assert_ne!(calls[0].id, calls[1].id);
        assert_eq!(calls[2].id, "given");
    }

    /// An unparseable line surfaces as a structured provider error, never a
    /// silent drop.
    #[test]
    fn unparseable_line_yields_error() {
        let items = ollama_line_to_chunks("not json", false, &mut None);
        assert_eq!(items.len(), 1);
        assert!(items[0].is_err());
    }

    /// ADR-48 §4: Ollama reports `prompt_eval_count` / `eval_count` on every
    /// streamed object; the final `done: true` line carries the cumulative
    /// totals, which are attached to the terminal chunk only.
    #[test]
    fn stream_captures_usage_on_final_chunk() {
        let mut usage: Option<CompletionUsage> = None;
        // Intermediate streamed objects carry partial counts — later
        // observations overwrite earlier ones (last observation wins).
        let mid: serde_json::Value = serde_json::json!({
            "message": {"content": "partial"},
            "done": false,
            "prompt_eval_count": 42,
            "eval_count": 3
        });
        let mid_chunks: Vec<CompletionChunk> =
            ollama_line_to_chunks(&mid.to_string(), false, &mut usage)
                .into_iter()
                .map(|result| result.expect("chunk emitted"))
                .collect();
        assert!(!mid_chunks.iter().any(|chunk| chunk.is_final));
        assert!(mid_chunks.iter().all(|chunk| chunk.usage.is_none()));

        // Terminal line carries the cumulative totals.
        let done: serde_json::Value = serde_json::json!({
            "message": {"content": "done speaking"},
            "done": true,
            "prompt_eval_count": 42,
            "eval_count": 7
        });
        let done_chunks: Vec<CompletionChunk> =
            ollama_line_to_chunks(&done.to_string(), false, &mut usage)
                .into_iter()
                .map(|result| result.expect("chunk emitted"))
                .collect();
        let terminal = done_chunks.iter().find(|chunk| chunk.is_final).expect("terminal chunk");
        assert_eq!(
            terminal.usage,
            Some(CompletionUsage {
                prompt_tokens: Some(42),
                completion_tokens: Some(7),
                ..CompletionUsage::default()
            })
        );
        assert_eq!(usage, None, "the terminal chunk drains the accumulator");
        let mut all = mid_chunks;
        all.extend(done_chunks);
        crate::testing::assert_terminal_usage_contract(&all);
    }

    /// ADR-48 §4: lines without token counts are not measurements; usage
    /// stays `None` on a counts-less terminal.
    #[test]
    fn stream_ignores_usage_without_counts() {
        let mut usage: Option<CompletionUsage> = None;
        let done: serde_json::Value =
            serde_json::json!({"message": {"content": "done"}, "done": true});
        let chunks: Vec<CompletionChunk> =
            ollama_line_to_chunks(&done.to_string(), false, &mut usage)
                .into_iter()
                .map(|result| result.expect("chunk emitted"))
                .collect();
        let terminal = chunks.iter().find(|chunk| chunk.is_final).expect("terminal chunk");
        assert_eq!(terminal.usage, None, "counts-less lines must not surface usage");
    }
}
