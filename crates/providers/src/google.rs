use async_stream::stream;
use async_trait::async_trait;
use concerto_core::error::{describe_error_chain, ProviderError};
use concerto_core::provider_replay::{
    GeminiReplay, MAX_GEMINI_REPLAY_BYTES, MAX_GEMINI_REPLAY_PARTS,
};
use concerto_core::traits::{CompletionStream, LlmProvider};
use concerto_core::types::{
    CompletionChunk, CompletionRequest, CompletionUsage, ModelInfo, TokenBudget, ToolCall,
};
use concerto_core::CancellationToken;
use concerto_core::SecretString;
use futures::stream::StreamExt;

use crate::adapters::{Dialect, GeminiChatDialect, ReasoningEcho};
use crate::sse::BufferedSseParser;

#[cfg(test)]
#[path = "google_replay_regressions.rs"]
mod replay_regressions;

pub struct GoogleProvider {
    api_key: SecretString,
    model: String,
    timeout_secs: u64,
    dialect: GeminiChatDialect,
    /// Tool-schema presentation tier (adaptive tool schemas, ADR-66 §4
    /// family). Weak Gemini models stall on strict nested JSON-Schema
    /// parameters, so the loose tier flattens nested properties to
    /// dot-notation leaves, enriches enums, and appends argument examples;
    /// emitted `functionCall.args` are re-nested on the way back. `Auto`
    /// (the default) keeps every non-weak model on the verbatim strict
    /// schema. See `crate::adapters::schema_loose`.
    tool_schema_mode: concerto_config::ToolSchemaMode,
    /// Provider-advertised per-model tool-calling capability (ADR-66 §3
    /// precedence level 2). `None` when the provider publishes no such
    /// metadata; when set it beats the last-resort name heuristic.
    advertised_tool_support: Option<bool>,
}

impl GoogleProvider {
    pub fn new(api_key: impl Into<SecretString>, model: String, timeout_secs: u64) -> Self {
        Self {
            api_key: api_key.into(),
            model,
            timeout_secs,
            dialect: GeminiChatDialect,
            tool_schema_mode: concerto_config::ToolSchemaMode::default(),
            advertised_tool_support: None,
        }
    }

    /// Scrub this connector's API key out of a diagnostic string.
    ///
    /// The Gemini REST URL carries the credential as a `?key=` query
    /// parameter and `reqwest::Error`'s `Display` renders the full request
    /// URL (`... for url (<url>)`), so an unscrubbed transport error would
    /// put the key into logs, the UI, and any persisted failure message.
    /// Applied to every error string this connector builds.
    fn scrub(&self, message: &str) -> String {
        scrub_message(message, &self.api_key)
    }

    /// Set the tool-schema presentation mode (adaptive tool schemas).
    ///
    /// Applies to the Gemini wire path: when the resolved model matches the
    /// loose tier, tool definitions are rewritten in place before the
    /// dialect renders the body and emitted function-call arguments are
    /// re-nested from dot-notation back into the tools' original nested
    /// shape. Strict models are untouched. See `crate::adapters::schema_loose`.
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

    /// Rewrite the request's tool definitions in place when the loose tier
    /// is active for `model`. Returns whether adaptation happened so the
    /// stream parser can re-nest emitted arguments.
    fn adapt_tools_for(&self, request: &mut CompletionRequest, model: &str) -> bool {
        let resolved_mode = crate::capability::resolve_tool_schema_mode(
            "google",
            model,
            self.tool_schema_mode,
            self.advertised_tool_support,
        );
        let tool_adapted =
            crate::adapters::schema_loose::adaptive_tool_schemas_active(resolved_mode, model);
        if tool_adapted {
            if let Some(tools) = request.tools.as_mut() {
                crate::adapters::schema_loose::adapt_tool_definitions(tools);
            }
        }
        tool_adapted
    }
}

/// Extract the `args` value of a Gemini `functionCall` part into a canonical
/// tool-call arguments value.
///
/// Gemini delivers `functionCall.args` as an already-parsed JSON value (never
/// as an accumulated JSON string), so this connector has no string-parse
/// failure path and cannot exhibit streamed-argument truncation; the shared
/// [`crate::tool_args`] repair module is therefore not wired here. Canonical
/// `ToolCall.arguments` feeds OpenAI-compatible serializers downstream that
/// require a JSON object; absent or non-object `args` (e.g. a raw string) are
/// coerced to `{}` so the wire never carries `"null"` / `"\"ls\""`
/// (`HTTP 400: function.arguments must be a JSON object`).
fn function_call_args(fc: &serde_json::Value) -> serde_json::Value {
    crate::protocol::ensure_arguments_object(
        fc.get("args").cloned().unwrap_or(serde_json::Value::Null),
    )
}

/// Read the opaque `thought_signature` from the *part-level sibling* keys of
/// a Gemini `functionCall` part — the confirmed native `generateContent`
/// placement, next to `functionCall` rather than inside it.
///
/// The wire spelling has varied: the API's own error text and early field
/// dumps use snake_case `thought_signature`, while the canonical IR names the
/// same field `thoughtSignature`. Both spellings are
/// accepted so a capture never silently drops a signature.
fn part_thought_signature(part: &serde_json::Value) -> Option<String> {
    ["thought_signature", "thoughtSignature"]
        .into_iter()
        .filter_map(|key| part.get(key))
        .find_map(|value| value.as_str().map(str::to_owned))
}

/// Read the opaque `thought_signature` from *inside* a Gemini `functionCall`
/// object (both spellings).
///
/// Legacy fallback only: native `generateContent` attaches the signature as a
/// part-level sibling (see [`part_thought_signature`]) and rejects the nested
/// spelling on replay, but a capture must never silently drop a signature a
/// model emitted in either shape.
fn fc_thought_signature(fc: &serde_json::Value) -> Option<String> {
    ["thought_signature", "thoughtSignature"]
        .into_iter()
        .filter_map(|key| fc.get(key))
        .find_map(|value| value.as_str().map(str::to_owned))
}

/// Resolve the opaque `thought_signature` for one `functionCall` part.
///
/// Primary location: the part-level sibling keys (both spellings) — the
/// confirmed native `generateContent` placement. The fc-nested keys (both
/// spellings) remain a *fallback* only, so a capture never silently drops a
/// signature emitted in a legacy or third-party shape.
fn function_call_thought_signature(
    fc: &serde_json::Value,
    part: &serde_json::Value,
) -> Option<String> {
    part_thought_signature(part).or_else(|| fc_thought_signature(fc))
}

/// Parse one Gemini `functionCall` part into a canonical [`ToolCall`].
///
/// Preserve a native call ID when present; otherwise `counter` mints
/// sequential `gc_<n>` ids for the stream. When the loose tool-schema tier was active for the
/// stream, `unflatten` re-nests dot-notation arguments back into the tools'
/// original nested shape (see [`crate::adapters::schema_loose`]).
///
/// The opaque `thought_signature` the model attached to the part is preserved
/// verbatim (part-level sibling preferred, the fc-nested spelling kept as a
/// legacy fallback, either wire spelling accepted; see
/// [`function_call_thought_signature`]): Google's API requires it to be
/// replayed on the next request that re-sends this function call, or the
/// request 400s (see [`crate::adapters::google`]). Per-part presence is
/// preserved exactly — no signature is backfilled onto sibling parts of the
/// same turn.
fn parse_function_call_part(
    fc: &serde_json::Value,
    part: &serde_json::Value,
    counter: &mut u64,
    unflatten: bool,
) -> ToolCall {
    let name = fc
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| "unknown".to_owned());
    let mut args = function_call_args(fc);
    if unflatten {
        crate::adapters::schema_loose::unflatten_tool_arguments(&mut args);
    }
    *counter += 1;
    let id = fc
        .get("id")
        .and_then(serde_json::Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("gc_{counter}"));
    let thought_signature = function_call_thought_signature(fc, part);
    ToolCall { id, name, arguments: args, thought_signature }
}

/// Streaming state for one Gemini `:streamGenerateContent` response.
///
/// Holds the SSE parser and the accumulated provider-reported usage so the
/// stream reducer is testable without network I/O (mirrors the state structs
/// of the OpenAI/Anthropic connectors).
struct GoogleStreamState {
    parser: BufferedSseParser,
    finish_seen: bool,
    incomplete: Option<concerto_core::error::IncompleteReason>,
    terminal_emitted: bool,
    /// Provider-reported usage captured from the final chunk's
    /// `usageMetadata` (ADR-48 §4); attached to the terminal chunk only.
    usage: Option<CompletionUsage>,
    /// Tool calls parsed from the current assistant turn, held out of the
    /// stream until the turn completes so a multi-call turn is always emitted
    /// as one group before the terminal chunk. Incomplete attempts must not
    /// expose buffered calls as a successful response.
    ///
    /// Gemini attaches the opaque `thought_signature` to exactly the parts the
    /// model signed (usually only the first of a parallel-call turn) and
    /// Google requires *that exact per-part presence* on replay — sibling
    /// parts that arrived bare must stay bare, because forcing a signature
    /// onto them is itself rejectable. Nothing is backfilled here.
    pending_tool_calls: Vec<CompletionChunk>,
    replay_parts: Vec<serde_json::Value>,
    replay_bytes: usize,
    replay_text: String,
    replay_reasoning: String,
    replay_calls: Vec<ToolCall>,
}

impl GoogleStreamState {
    fn new() -> Self {
        Self {
            parser: BufferedSseParser::new(),
            finish_seen: false,
            incomplete: None,
            terminal_emitted: false,
            usage: None,
            pending_tool_calls: Vec::new(),
            replay_parts: Vec::new(),
            replay_bytes: 2,
            replay_text: String::new(),
            replay_reasoning: String::new(),
            replay_calls: Vec::new(),
        }
    }

    fn finish_stream(&mut self) -> Vec<Result<CompletionChunk, ProviderError>> {
        if self.terminal_emitted {
            return Vec::new();
        }
        self.terminal_emitted = true;
        if let Some(reason) = self.incomplete {
            self.pending_tool_calls.clear();
            return vec![Err(ProviderError::incomplete_response(reason, self.usage.take()))];
        }
        let replay = GeminiReplay::capture(
            std::mem::take(&mut self.replay_parts),
            &self.replay_text,
            Some(&self.replay_reasoning),
            &self.replay_calls,
        );
        let replay = match replay {
            Ok(replay) => replay,
            Err(error) => return vec![Err(error)],
        };
        let mut items = self.flush_pending_tool_calls();
        items.push(Ok(CompletionChunk {
            gemini_replay: Some(replay),
            reasoning: None,
            delta: String::new(),
            tool_call: None,
            is_final: true,
            usage: self.usage.take(),
        }));
        items
    }

    /// Native Gemini can end after finishReason without a DONE sentinel.
    /// Defer STOP's terminal until EOF/DONE to retain trailing usage metadata.
    fn finish_at_eof(&mut self) -> Vec<Result<CompletionChunk, ProviderError>> {
        if self.terminal_emitted {
            Vec::new()
        } else if self.finish_seen {
            self.finish_stream()
        } else {
            vec![Err(ProviderError::StreamTransport(
                "Gemini completion stream ended before finishReason or DONE".into(),
            ))]
        }
    }

    /// Drain the turn's parsed tool calls unchanged.
    ///
    /// Every call keeps its exact captured `thought_signature` presence: the
    /// parts the model signed replay their signature, and sibling parts that
    /// arrived bare stay `None` (fail-open). No within-turn propagation
    /// happens — forcing a signature onto a sibling part is itself rejectable
    /// by Google.
    fn flush_pending_tool_calls(&mut self) -> Vec<Result<CompletionChunk, ProviderError>> {
        self.pending_tool_calls.drain(..).map(Ok).collect()
    }

    /// Capture Gemini's `usageMetadata` (ADR-48 §4).
    ///
    /// Gemini reports input/output tokens in the `usageMetadata` member of
    /// the final streamed chunk (`promptTokenCount` / `candidatesTokenCount`).
    /// Only counts actually present on the wire are recorded — `None` and
    /// `0` are both legitimate reports, so no coalescing happens here. A
    /// metadata object with no token counts is not a measurement and stays
    /// `None`.
    fn capture_usage(&mut self, parsed: &serde_json::Value) {
        let Some(metadata) = parsed.get("usageMetadata") else { return };
        let prompt_tokens = metadata["promptTokenCount"].as_u64();
        let reasoning_tokens = metadata["thoughtsTokenCount"].as_u64();
        let completion_tokens = metadata["candidatesTokenCount"]
            .as_u64()
            .and_then(|visible| visible.checked_add(reasoning_tokens.unwrap_or(0)));
        let cache_read_tokens = metadata["cachedContentTokenCount"].as_u64();
        let usage = CompletionUsage {
            prompt_tokens,
            completion_tokens,
            cache_read_tokens,
            reasoning_tokens,
            uncached_prompt_tokens: prompt_tokens
                .zip(cache_read_tokens)
                .and_then(|(total, reads)| total.checked_sub(reads)),
            ..CompletionUsage::default()
        };
        if usage.has_measurements() {
            self.usage = Some(usage);
        }
    }

    /// Capture native parts separately from executable calls: buffering calls
    /// until completion must not alter the original text/call replay order.
    fn capture_part(
        &mut self,
        part: &serde_json::Value,
        fc_counter: &mut u64,
        tool_adapted: bool,
    ) -> Result<Option<CompletionChunk>, ProviderError> {
        let bytes = serde_json::to_vec(part)
            .map_err(|error| ProviderError::Serialization(error.to_string()))?
            .len();
        // Array brackets were counted at initialization; commas separate parts.
        self.replay_bytes = self
            .replay_bytes
            .saturating_add(bytes)
            .saturating_add(usize::from(!self.replay_parts.is_empty()));
        if self.replay_bytes > MAX_GEMINI_REPLAY_BYTES
            || self.replay_parts.len() >= MAX_GEMINI_REPLAY_PARTS
        {
            return Err(ProviderError::InvalidResponse(
                "Gemini response exceeds native replay limits".into(),
            ));
        }
        self.replay_parts.push(part.clone());
        let text_chunk = part["text"].as_str().map(|text| {
            let thought = part["thought"].as_bool() == Some(true);
            if thought {
                self.replay_reasoning.push_str(text);
            } else {
                self.replay_text.push_str(text);
            }
            CompletionChunk {
                reasoning: thought.then(|| text.to_owned()),
                delta: if thought { String::new() } else { text.to_owned() },
                ..CompletionChunk::keepalive()
            }
        });
        if let Some(fc) = part.get("functionCall") {
            if fc["name"].as_str().is_none_or(|name| name.trim().is_empty()) {
                return Err(ProviderError::incomplete_response(
                    concerto_core::error::IncompleteReason::InvalidToolCall,
                    self.usage.take(),
                ));
            }
            let call = parse_function_call_part(fc, part, fc_counter, tool_adapted);
            self.replay_calls.push(call.clone());
            self.pending_tool_calls
                .push(CompletionChunk { tool_call: Some(call), ..CompletionChunk::keepalive() });
        }
        Ok(text_chunk)
    }

    /// Reduce one SSE event into canonical chunks to yield.
    fn handle_event(
        &mut self,
        event: crate::sse::SseEvent,
        fc_counter: &mut u64,
        tool_adapted: bool,
    ) -> Vec<Result<CompletionChunk, ProviderError>> {
        let mut items = Vec::new();
        if self.terminal_emitted {
            return items;
        }
        if event.keepalive {
            // Liveness signal (SSE comment line): emit an empty chunk so the
            // stream stays active and the orchestrator idle timeout does not
            // fire during long keep-alive-only periods.
            items.push(Ok(CompletionChunk {
                gemini_replay: None,
                reasoning: None,
                delta: String::new(),
                tool_call: None,
                is_final: false,
                usage: None,
            }));
            return items;
        }
        let Some(data) = event.data else { return items };
        if data == "[DONE]" {
            return self.finish_stream();
        }
        if data.trim().is_empty() || event.event.as_deref() == Some("ping") {
            return items;
        }
        let parsed = match serde_json::from_str::<serde_json::Value>(&data) {
            Ok(value) if value.is_object() => value,
            _ => {
                self.incomplete.get_or_insert(concerto_core::error::IncompleteReason::Malformed);
                self.finish_seen = true;
                return items;
            }
        };
        self.capture_usage(&parsed);
        if !parsed["error"].is_null() {
            self.incomplete.get_or_insert(concerto_core::error::IncompleteReason::Failed);
            self.finish_seen = true;
            return items;
        }
        if parsed["promptFeedback"]["blockReason"]
            .as_str()
            .is_some_and(|code| !code.is_empty() && code != "BLOCK_REASON_UNSPECIFIED")
        {
            self.finish_seen = true;
            self.incomplete.get_or_insert(concerto_core::error::IncompleteReason::Filtered);
            return items;
        }
        if let Some(candidates) = parsed["candidates"].as_array() {
            if let Some(candidate) = candidates.first() {
                let finish = match crate::termination::stop_code(&candidate["finishReason"]) {
                    Ok(code) => code.filter(|code| *code != "FINISH_REASON_UNSPECIFIED"),
                    Err(reason) => {
                        self.finish_seen = true;
                        self.incomplete.get_or_insert(reason);
                        return items;
                    }
                };
                if let Some(reason) = finish.and_then(crate::termination::gemini) {
                    self.finish_seen = true;
                    self.incomplete.get_or_insert(reason);
                }
                if self.finish_seen {
                    return items;
                }
                if let Some(content) = candidate["content"].as_object() {
                    // `content` is a `serde_json::Map`, whose `Index` impl
                    // panics on a missing key (unlike `Value` indexing, which
                    // yields Null). Gemini may omit "parts" (e.g.
                    // finishReason-only candidates).
                    if let Some(parts) = content.get("parts").and_then(serde_json::Value::as_array)
                    {
                        for part in parts {
                            match self.capture_part(part, fc_counter, tool_adapted) {
                                Ok(Some(chunk)) => items.push(Ok(chunk)),
                                Ok(None) => {}
                                Err(error) => {
                                    self.terminal_emitted = true;
                                    self.pending_tool_calls.clear();
                                    items.push(Err(error));
                                    return items;
                                }
                            }
                        }
                    }
                }
                if finish.is_some() {
                    // A later frame may still invalidate the turn.
                    self.finish_seen = true;
                }
            }
        }
        items
    }
}

/// Decode the wire stream independently of HTTP setup, retaining cancellation
/// and transport errors instead of completing a partially assembled response.
fn decode_google_stream<S, B>(
    bytes: S,
    tool_adapted: bool,
    cancel: CancellationToken,
) -> CompletionStream
where
    S: futures::Stream<Item = Result<B, ProviderError>> + Send + 'static,
    B: AsRef<[u8]> + Send + 'static,
{
    stream! {
        let mut state = GoogleStreamState::new();
        let mut fc_counter = 0;
        let mut byte_stream = Box::pin(bytes);
        loop {
            let chunk = tokio::select! {
                biased;
                _ = cancel.cancelled() => { yield Err(ProviderError::Cancelled); return; }
                chunk = byte_stream.next() => chunk,
            };
            let Some(chunk) = chunk else { break; };
            match chunk {
                Ok(bytes) => {
                    for event in state.parser.push_bytes(bytes.as_ref()) {
                        for item in state.handle_event(event, &mut fc_counter, tool_adapted) {
                            yield item;
                        }
                        if state.terminal_emitted {
                            return;
                        }
                    }
                }
                Err(_) if state.incomplete.is_some() => break,
                Err(error) => { yield Err(error); return; }
            }
        }
        for item in state.finish_at_eof() {
            yield item;
        }
    }
    .boxed()
}

/// Substitution written in place of every representation of the API key.
const REDACTED: &str = "[REDACTED]";

/// Remove every representation of `key` from `message`. See
/// [`GoogleProvider::scrub`].
///
/// A key containing query-special characters (`=`, `/`, `+`, `%`, `&`, …) is
/// percent-encoded in the URL that `reqwest::Error` renders, so scrubbing only
/// the raw key would leak the encoded form. Every candidate rendering is
/// removed **case-insensitively**, which also covers upper- and lower-case
/// percent-escape hex digits.
fn scrub_message(message: &str, key: &SecretString) -> String {
    let key = key.expose();
    if key.is_empty() {
        return message.to_string();
    }
    let mut out = message.to_string();
    for candidate in key_representations(key) {
        out = replace_all_case_insensitive(&out, &candidate, REDACTED);
    }
    out
}

/// Every rendering of `key` that a transport error could carry.
///
/// Includes the raw key, the exact percent-encoding the `url` crate applies to
/// a query component (reqwest serialises request URLs through that crate, so
/// this is byte-for-byte what its `Error` would print), and a conservative
/// RFC-3986 unreserved-only encoding for any layer that encodes more
/// aggressively than `url` does. Duplicates are harmless: the first pass
/// removes the span, later passes find nothing.
fn key_representations(key: &str) -> Vec<String> {
    let mut forms = vec![key.to_string()];
    // Round-trip the key through the same URL parser reqwest uses. A parse
    // failure (control characters, an over-long key) simply leaves this
    // candidate out; the strict form below still covers it.
    const PREFIX: &str = "https://example.invalid/?key=";
    if let Ok(url) = reqwest::Url::parse(&format!("{PREFIX}{key}")) {
        if let Some(encoded) = url.as_str().strip_prefix(PREFIX) {
            forms.push(encoded.to_string());
        }
    }
    forms.push(percent_encode_strict(key));
    forms
}

/// Percent-encode every byte outside the RFC-3986 unreserved set
/// (`ALPHA / DIGIT / "-" / "." / "_" / "~"`). Uppercase hex; case-insensitive
/// matching covers lowercase escapes.
fn percent_encode_strict(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &byte in input.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push_str(&format!("{byte:02X}"));
        }
    }
    out
}

/// Replace every ASCII-case-insensitive occurrence of `needle` in `haystack`
/// with `replacement`.
///
/// `to_ascii_lowercase` never changes byte length, so indices found in the
/// lowered copy align with the original bytes. An empty `needle` is a no-op.
fn replace_all_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return haystack.to_string();
    }
    let lower_haystack = haystack.to_ascii_lowercase();
    let lower_needle = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(haystack.len());
    let mut copied_to = 0;
    let mut search_from = 0;
    while let Some(offset) = lower_haystack[search_from..].find(&lower_needle) {
        let start = search_from + offset;
        let end = start + needle.len();
        out.push_str(&haystack[copied_to..start]);
        out.push_str(replacement);
        copied_to = end;
        search_from = end;
    }
    out.push_str(&haystack[copied_to..]);
    out
}

#[async_trait]
impl LlmProvider for GoogleProvider {
    async fn test_connection(&self, _cancel: CancellationToken) -> Result<(), ProviderError> {
        let client = crate::new_client(self.timeout_secs);
        let url = format!(
            "https://generativelanguage.googleapis.com/v1beta/models?key={}",
            self.api_key.expose()
        );
        crate::probe_connection(client.get(&url), "google", &[401, 403], |message| {
            self.scrub(message)
        })
        .await
    }

    async fn list_models(
        &self,
        _cancel: CancellationToken,
    ) -> Result<Vec<ModelInfo>, ProviderError> {
        let client = crate::new_client(self.timeout_secs);
        let url = format!(
            "https://generativelanguage.googleapis.com/v1beta/models?key={}",
            self.api_key.expose()
        );
        crate::list_models_json(
            client.get(&url),
            "google",
            |message| self.scrub(message),
            |json| {
                json["models"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| {
                                let full_name = v["name"].as_str()?;
                                // Strip "models/" prefix for the model ID
                                let id = full_name
                                    .strip_prefix("models/")
                                    .unwrap_or(full_name)
                                    .to_string();
                                let name = v["displayName"].as_str().map(String::from);
                                let owned_by = Some("google".to_string());
                                Some(ModelInfo { id, name, owned_by, supports_tool_calling: None })
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            },
        )
        .await
    }

    async fn stream_completion(
        &self,
        request: CompletionRequest,
        cancel: CancellationToken,
    ) -> Result<CompletionStream, ProviderError> {
        let span = tracing::info_span!(
            "provider.stream_completion",
            provider = "google",
            model = %request.model,
        );
        let _guard = span.enter();

        let client = crate::new_client(self.timeout_secs);
        let model =
            if request.model.is_empty() { self.model.clone() } else { request.model.clone() };
        let url = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{}:streamGenerateContent?alt=sse&key={}",
            model, self.api_key.expose()
        );

        // Adaptive tool schemas (weak-model tier, ADR-66 §4 family): when
        // the resolved model matches the loose tier, rewrite the request's
        // tool definitions in place before the dialect renders the body.
        // Strict models are untouched — their wire output stays
        // byte-identical.
        let mut request = request;
        let tool_adapted = self.adapt_tools_for(&mut request, &model);

        // Request-body rendering now lives in `crate::adapters::google`
        // (`GeminiChatDialect`); stream parsing remains here in the connector.
        let body = self.dialect.render_chat_body(&request, &model, ReasoningEcho::IfPresent);

        // Clone cancel token for use inside the stream later
        let cancel = cancel.clone();
        // The completion stream is `'static`, so it cannot borrow `self` to
        // scrub mid-stream transport errors (whose `Display` can carry the
        // request URL, which embeds the key). It carries its own zero-on-drop
        // copy instead of a plain `String`, so the extra buffer is wiped with
        // the stream rather than left behind when it drops.
        let scrub_key = self.api_key.clone();
        let response = tokio::select! {
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            result = async {
                let r = client
                    .post(&url)
                    .header("Content-Type", "application/json")
                    .json(&body)
                    .send()
                    .await
                    .map_err(|e| ProviderError::Network(format!("request failed: {}", self.scrub(&describe_error_chain(&e)))))?;

                if !r.status().is_success() {
                    let status = r.status();
                    // Extract optional retry-after / retry-after-ms header
                    let retry_after = crate::retry::parse_retry_after(r.headers());
                    let text = r.text().await.unwrap_or_default();
                    return Err(crate::retry::map_http_error(status, &self.scrub(&text), retry_after));
                }
                Ok(r)
            } => {
                result?
            }
        };

        let byte_stream = response.bytes_stream().map(move |result| {
            result.map_err(|error| {
                ProviderError::StreamTransport(format!(
                    "connection dropped mid-stream: {}",
                    scrub_message(&describe_error_chain(&error), &scrub_key)
                ))
            })
        });
        Ok(decode_google_stream(byte_stream, tool_adapted, cancel))
    }

    fn context_capacity(&self, model: &str) -> TokenBudget {
        crate::budget::budget_for_model(model, 4_000)
    }

    fn approximate_cost(&self, tokens_in: u64, tokens_out: u64) -> f64 {
        // Gemini pricing per 1M tokens (input / output, USD).
        // https://ai.google.dev/pricing
        let (in_rate, out_rate) = if self.model.contains("2.0-flash") {
            (0.10, 0.40)
        } else if self.model.contains("2.0") {
            (1.00, 2.00)
        } else if self.model.contains("1.5-pro") {
            (3.50, 10.50)
        } else if self.model.contains("1.5-flash") {
            (0.35, 1.05)
        } else if self.model.contains("1.0-pro") {
            (0.50, 1.50)
        } else {
            // Conservative default for unknown Gemini models.
            (1.00, 2.00)
        };
        (tokens_in as f64 / 1_000_000.0) * in_rate + (tokens_out as f64 / 1_000_000.0) * out_rate
    }

    fn provider_name(&self) -> &'static str {
        "google"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use concerto_core::types::ToolDefinition;

    #[test]
    fn google_provider_new_sets_fields() {
        let p = GoogleProvider::new("test-key".to_string(), "gemini-2.0-flash".into(), 30);
        assert_eq!(p.api_key.expose(), "test-key");
        assert_eq!(p.model, "gemini-2.0-flash");
        assert_eq!(p.timeout_secs, 30);
    }

    /// The Gemini URL carries the key as `?key=` and `reqwest::Error`
    /// renders the request URL, so every diagnostic this connector builds is
    /// scrubbed. Fixture is synthetic.
    #[test]
    fn scrub_strips_the_api_key_from_diagnostics() {
        const SYNTHETIC: &str = "sk-synthetic-google-fixture";
        let p = GoogleProvider::new(SYNTHETIC.to_string(), "gemini-2.0-flash".into(), 30);

        let raw = format!("error sending request for url (https://example.test/?key={SYNTHETIC})");
        let scrubbed = p.scrub(&raw);
        assert!(!scrubbed.contains(SYNTHETIC), "api_key leaked into diagnostics: {scrubbed}");
        assert!(scrubbed.contains("[REDACTED]"), "redaction marker missing: {scrubbed}");

        // A message that never contained the key passes through byte-identical.
        assert_eq!(p.scrub("plain transport failure"), "plain transport failure");
    }

    #[test]
    fn scrub_of_an_empty_key_is_a_noop() {
        let p = GoogleProvider::new(String::new(), "gemini-2.0-flash".into(), 30);
        assert_eq!(p.scrub("no key configured"), "no key configured");
    }

    /// A key containing query-special characters is percent-encoded in the
    /// URL reqwest renders; every encoded form must be scrubbed, not just the
    /// raw key. Fixture is synthetic.
    #[test]
    fn scrub_strips_percent_encoded_api_key_forms() {
        // Contains every character class named by the finding: `=`, `/`, `+`,
        // `%`, `&`.
        const KEY: &str = "sk-A=1/B+2%3&C";
        let p = GoogleProvider::new(KEY.to_string(), "gemini-2.0-flash".into(), 30);

        let raw = format!("error for url (https://example.test/?key={KEY})");
        // Full percent-encoding, the form a URL/form encoder produces when it
        // escapes every non-unreserved byte (`=` `/` `+` `%` `&`).
        let strict = "error for url (https://example.test/?key=sk-A%3D1%2FB%2B2%253%26C)";
        // Same, with lowercase hex escapes (case-insensitive matching).
        let lower_hex = "error for url (https://example.test/?key=sk-a%3d1%2fb%2b2%253%26c)";

        for message in [raw.as_str(), strict, lower_hex] {
            let scrubbed = p.scrub(message);
            assert!(!scrubbed.contains(KEY), "raw api_key leaked from {message:?}: {scrubbed}");
            assert!(
                !scrubbed.contains("sk-A%3D1%2FB%2B2%253%26C"),
                "uppercase strict encoding leaked from {message:?}: {scrubbed}"
            );
            assert!(
                !scrubbed.contains("sk-a%3d1%2fb%2b2%253%26c"),
                "lowercase encoding leaked from {message:?}: {scrubbed}"
            );
            assert!(
                scrubbed.contains(REDACTED),
                "redaction marker missing for {message:?}: {scrubbed}"
            );
        }
    }

    /// A fully percent-encoded key is generated as a candidate and scrubbed;
    /// guards the strict encoder used for the encoded forms the finding named.
    #[test]
    fn scrub_covers_strict_percent_encoding() {
        const KEY: &str = "sk-A=1/B+2%3&C";
        let p = GoogleProvider::new(KEY.to_string(), "gemini-2.0-flash".into(), 30);
        let encoded = key_representations(KEY)
            .into_iter()
            .find(|form| form != KEY && form.contains('%'))
            .expect("a percent-encoded representation is generated");
        assert!(
            encoded.contains("%3D") && encoded.contains("%2F") && encoded.contains("%2B"),
            "the strict encoder must escape the named characters: {encoded}"
        );
        let message = format!("error for url (https://example.test/?key={encoded})");
        let scrubbed = p.scrub(&message);
        assert!(!scrubbed.contains(&encoded), "strict encoding {encoded:?} leaked: {scrubbed}");
        assert!(scrubbed.contains(REDACTED));
    }

    #[test]
    fn google_provider_name() {
        let p = GoogleProvider::new("k".to_string(), "m".into(), 30);
        assert_eq!(p.provider_name(), "google");
    }

    #[test]
    fn google_context_capacity_returns_budget() {
        let p = GoogleProvider::new("k".to_string(), "gemini-1.5-pro".into(), 30);
        let budget = p.context_capacity("gemini-1.5-pro");
        assert!(budget.capacity > 0);
    }

    #[test]
    fn google_approximate_cost_flash() {
        let p = GoogleProvider::new("k".to_string(), "gemini-2.0-flash".into(), 30);
        // 1M input, 1M output tokens
        let cost = p.approximate_cost(1_000_000, 1_000_000);
        // 0.10 + 0.40 = 0.50
        assert!((cost - 0.50).abs() < 0.001);
    }

    #[test]
    fn google_approximate_cost_1_5_pro() {
        let p = GoogleProvider::new("k".to_string(), "gemini-1.5-pro".into(), 30);
        let cost = p.approximate_cost(1_000_000, 1_000_000);
        // 3.50 + 10.50 = 14.00
        assert!((cost - 14.00).abs() < 0.001);
    }

    #[test]
    fn google_approximate_cost_1_5_flash() {
        let p = GoogleProvider::new("k".to_string(), "gemini-1.5-flash".into(), 30);
        let cost = p.approximate_cost(1_000_000, 1_000_000);
        // 0.35 + 1.05 = 1.40
        assert!((cost - 1.40).abs() < 0.001);
    }

    #[test]
    fn google_approximate_cost_1_0_pro() {
        let p = GoogleProvider::new("k".to_string(), "gemini-1.0-pro".into(), 30);
        let cost = p.approximate_cost(1_000_000, 1_000_000);
        // 0.50 + 1.50 = 2.00
        assert!((cost - 2.00).abs() < 0.001);
    }

    #[test]
    fn google_approximate_cost_unknown_model_uses_default() {
        let p = GoogleProvider::new("k".to_string(), "gemini-unknown-model".into(), 30);
        let cost = p.approximate_cost(1_000_000, 1_000_000);
        // default: 1.00 + 2.00 = 3.00
        assert!((cost - 3.00).abs() < 0.001);
    }

    #[test]
    fn google_approximate_cost_zero_tokens() {
        let p = GoogleProvider::new("k".to_string(), "gemini-2.0-flash".into(), 30);
        let cost = p.approximate_cost(0, 0);
        assert!((cost - 0.0).abs() < 0.0001);
    }

    #[test]
    fn google_context_capacity_uses_model_name() {
        let p = GoogleProvider::new("k".to_string(), "gemini-1.5-pro".into(), 30);
        let budget = p.context_capacity("unknown-model");
        // Should fall back to default budget of 4000
        assert!(budget.capacity > 0);
    }

    /// Gemini `functionCall.args` reduces to a canonical JSON object: a
    /// non-object (raw string) or absent `args` coerces to `{}` so it never
    /// reaches an OpenAI-compatible wire as the string `"null"` / `"\"ls\""`;
    /// a well-formed object passes through unchanged.
    #[test]
    fn function_call_args_enforce_object_on_canonical_side() {
        // Raw string arg (`"not-an-object"` upstream) -> `{}`.
        let fc = serde_json::json!({"name": "shell", "args": "not-an-object"});
        assert!(function_call_args(&fc).is_object(), "non-object args must coerce to an object");
        assert_eq!(function_call_args(&fc), serde_json::json!({}));

        // Absent `args` -> `{}` (never `Value::Null`).
        let fc = serde_json::json!({"name": "shell"});
        assert_eq!(function_call_args(&fc), serde_json::json!({}));
        assert!(function_call_args(&fc).is_object(), "absent args must coerce to an object");

        // Well-formed object args -> unchanged.
        let fc = serde_json::json!({"name": "shell", "args": {"command": "ls"}});
        assert_eq!(function_call_args(&fc), serde_json::json!({"command": "ls"}));
    }

    /// Gemini 3.x `functionCall` parts carry an opaque `thoughtSignature` — the
    /// confirmed camel wire spelling, placed as a *part-level sibling* of
    /// `functionCall`; the snake `thought_signature` variant from early dumps
    /// and the fc-nested legacy shapes must keep parsing too. Whatever shape
    /// the model emitted is preserved for replay on the next request; a part
    /// with no signature anywhere parses to `None` (fail-open, the legacy
    /// single-call wire shape).
    #[test]
    fn function_call_part_preserves_thought_signature() {
        let mut counter = 0u64;
        // Part-level camel sibling — the confirmed native placement.
        let part = serde_json::json!({
            "functionCall": {"name": "shell", "args": {"command": "ls"}},
            "thoughtSignature": "sig-9f2a"
        });
        let tc = parse_function_call_part(&part["functionCall"], &part, &mut counter, false);
        assert_eq!(tc.name, "shell");
        assert_eq!(tc.arguments, serde_json::json!({"command": "ls"}));
        assert_eq!(tc.thought_signature.as_deref(), Some("sig-9f2a"));
        assert_eq!(tc.id, "gc_1", "sequential stream id minted once");

        // The legacy snake spelling inside `functionCall` must still parse
        // verbatim (the API error text and early field dumps use it) — a
        // capture never silently drops a signature just because its key
        // spelling and location differed.
        let legacy = serde_json::json!({"name": "shell", "args": {"command": "ls"}, "thought_signature": "sig-legacy"});
        let part = serde_json::json!({"functionCall": legacy});
        let tc = parse_function_call_part(&part["functionCall"], &part, &mut counter, false);
        assert_eq!(
            tc.thought_signature.as_deref(),
            Some("sig-legacy"),
            "fc-nested snake fallback still parses"
        );

        // A part without a signature parses to `None` — no replay key emitted.
        let part =
            serde_json::json!({"functionCall": {"name": "shell", "args": {"command": "ls"}}});
        let tc = parse_function_call_part(&part["functionCall"], &part, &mut counter, false);
        assert_eq!(tc.thought_signature, None);
        assert_eq!(tc.id, "gc_3", "counter advances across parts");
    }

    /// The capture 2x2 matrix must not depend on the field's wire spelling or
    /// location. Native `generateContent` places the signature as a
    /// *part-level sibling* of `functionCall` (primary, both spellings — the
    /// confirmed camel `thoughtSignature` and the snake `thought_signature`
    /// from early dumps); the fc-nested location (both spellings) remains a
    /// legacy fallback. A part-level sibling wins over a conflicting
    /// fc-level value; absent everywhere resolves to `None` (fail-open).
    #[test]
    fn thought_signature_is_read_in_either_spelling_and_location() {
        let mut counter = 0u64;

        // Part-level sibling, camelCase — the confirmed native placement.
        let part = serde_json::json!({
            "functionCall": {"name": "shell", "args": {"command": "ls"}},
            "thoughtSignature": "sib-camel"
        });
        let tc = parse_function_call_part(&part["functionCall"], &part, &mut counter, false);
        assert_eq!(tc.thought_signature.as_deref(), Some("sib-camel"));

        // Part-level sibling, snake_case (early dumps).
        let part = serde_json::json!({
            "functionCall": {"name": "shell", "args": {"command": "ls"}},
            "thought_signature": "sib-snake"
        });
        let tc = parse_function_call_part(&part["functionCall"], &part, &mut counter, false);
        assert_eq!(tc.thought_signature.as_deref(), Some("sib-snake"));

        // fc-nested camel — legacy fallback.
        let fc = serde_json::json!({"name": "shell", "args": {"command": "ls"}, "thoughtSignature": "fc-camel"});
        let part = serde_json::json!({"functionCall": fc});
        let tc = parse_function_call_part(&part["functionCall"], &part, &mut counter, false);
        assert_eq!(tc.thought_signature.as_deref(), Some("fc-camel"));

        // fc-nested snake — legacy fallback.
        let fc = serde_json::json!({"name": "shell", "args": {"command": "ls"}, "thought_signature": "fc-snake"});
        let part = serde_json::json!({"functionCall": fc});
        let tc = parse_function_call_part(&part["functionCall"], &part, &mut counter, false);
        assert_eq!(tc.thought_signature.as_deref(), Some("fc-snake"));

        // The part-level sibling value wins over a conflicting fc-level value.
        let part = serde_json::json!({
            "functionCall": {"name": "shell", "args": {}, "thought_signature": "fc-snake"},
            "thoughtSignature": "sib-camel"
        });
        assert_eq!(
            function_call_thought_signature(&part["functionCall"], &part).as_deref(),
            Some("sib-camel")
        );

        // Absent everywhere -> `None` (fail-open, the legacy single-call shape).
        let part = serde_json::json!({"functionCall": {"name": "shell", "args": {}}});
        assert_eq!(function_call_thought_signature(&part["functionCall"], &part), None);
    }

    /// A parallel-call turn usually carries the opaque `thoughtSignature` on the
    /// first `functionCall` part only; the parts that arrived bare must stay
    /// bare. Native `generateContent` rejects a *forged* signature on a
    /// sibling as readily as it rejects a missing one, so the stream preserves
    /// per-part presence exactly — no within-turn propagation.
    #[test]
    fn stream_preserves_per_part_signature_presence() {
        let mut state = GoogleStreamState::new();
        let mut fc_counter = 0u64;
        let event = |data: &str| crate::sse::SseEvent {
            event: None,
            data: Some(data.to_string()),
            id: None,
            keepalive: false,
        };

        let payload = serde_json::json!({
            "candidates": [{
                "content": {
                    "parts": [
                        {"functionCall": {"name": "shell", "args": {"command": "ls"}}, "thoughtSignature": "sig-9f2a"},
                        {"functionCall": {"name": "read_file", "args": {"path": "Cargo.toml"}}},
                        {"functionCall": {"name": "grep", "args": {"pattern": "fn"}}}
                    ]
                },
                "finishReason": "STOP"
            }]
        });
        let chunks: Vec<CompletionChunk> = state
            .handle_event(event(&payload.to_string()), &mut fc_counter, false)
            .into_iter()
            .chain(state.finish_at_eof())
            .map(|r| r.expect("chunk emitted"))
            .collect();

        let calls: Vec<&ToolCall> = chunks.iter().filter_map(|c| c.tool_call.as_ref()).collect();
        assert_eq!(calls.len(), 3, "all three parts parse to tool calls");
        assert_eq!(calls[0].id, "gc_1", "sequential per-part ids minted in order");
        assert_eq!(calls[2].id, "gc_3");
        assert_eq!(
            calls[0].thought_signature.as_deref(),
            Some("sig-9f2a"),
            "the part the model signed keeps its signature: {calls:?}"
        );
        assert_eq!(
            calls[1].thought_signature, None,
            "a sibling that arrived bare must stay None, never backfilled: {calls:?}"
        );
        assert_eq!(
            calls[2].thought_signature, None,
            "a sibling that arrived bare must stay None, never backfilled: {calls:?}"
        );
    }

    /// The known signature from an earlier part of the turn is *not* carried
    /// forward to a sibling part streamed in a later event: per-part presence
    /// is preserved verbatim, so the bare sibling stays `None` on replay.
    /// (Delayed emission until the turn closes is retained only so a
    /// multi-call turn is emitted as one group before the terminal chunk.)
    #[test]
    fn stream_does_not_propagate_signature_across_events_within_turn() {
        let mut state = GoogleStreamState::new();
        let mut fc_counter = 0u64;
        let event = |data: &str| crate::sse::SseEvent {
            event: None,
            data: Some(data.to_string()),
            id: None,
            keepalive: false,
        };

        let first = serde_json::json!({
            "candidates": [{
                "content": {
                    "parts": [
                        {"functionCall": {"name": "shell", "args": {"command": "ls"}}, "thoughtSignature": "sig-9f2a"}
                    ]
                }
            }]
        });
        let mut chunks: Vec<CompletionChunk> = state
            .handle_event(event(&first.to_string()), &mut fc_counter, false)
            .into_iter()
            .map(|r| r.expect("chunk emitted"))
            .collect();

        let second = serde_json::json!({
            "candidates": [{
                "content": {
                    "parts": [
                        {"functionCall": {"name": "grep", "args": {"pattern": "fn"}}}
                    ]
                },
                "finishReason": "STOP"
            }]
        });
        chunks.extend(
            state
                .handle_event(event(&second.to_string()), &mut fc_counter, false)
                .into_iter()
                .chain(state.finish_at_eof())
                .map(|r| r.expect("chunk emitted")),
        );

        let calls: Vec<&ToolCall> = chunks.iter().filter_map(|c| c.tool_call.as_ref()).collect();
        assert_eq!(calls.len(), 2, "one chunk per part, emitted at turn close");
        assert_eq!(calls[0].id, "gc_1");
        assert_eq!(calls[1].id, "gc_2");
        assert_eq!(
            calls[0].thought_signature.as_deref(),
            Some("sig-9f2a"),
            "the signed part keeps its signature: {calls:?}"
        );
        assert_eq!(
            calls[1].thought_signature, None,
            "a sibling emitted later in the same turn must not inherit the signature: {calls:?}"
        );
    }

    /// A turn whose parts carry no signature anywhere emits its calls with
    /// `None` unchanged (fail-open, the legacy single-call wire shape) — no
    /// signature is ever fabricated just because a turn happened to carry
    /// multiple calls.
    #[test]
    fn stream_without_signature_emits_none_sibling_calls() {
        let mut state = GoogleStreamState::new();
        let mut fc_counter = 0u64;
        let event = |data: &str| crate::sse::SseEvent {
            event: None,
            data: Some(data.to_string()),
            id: None,
            keepalive: false,
        };

        let payload = serde_json::json!({
            "candidates": [{
                "content": {
                    "parts": [
                        {"functionCall": {"name": "shell", "args": {"command": "ls"}}},
                        {"functionCall": {"name": "grep", "args": {"pattern": "fn"}}}
                    ]
                },
                "finishReason": "STOP"
            }]
        });
        let chunks: Vec<CompletionChunk> = state
            .handle_event(event(&payload.to_string()), &mut fc_counter, false)
            .into_iter()
            .chain(state.finish_at_eof())
            .map(|r| r.expect("chunk emitted"))
            .collect();

        let calls: Vec<&ToolCall> = chunks.iter().filter_map(|c| c.tool_call.as_ref()).collect();
        assert_eq!(calls.len(), 2);
        for call in &calls {
            assert_eq!(
                call.thought_signature, None,
                "a turn with no signature anywhere must stay None, never fabricated: {call:?}"
            );
        }
    }

    /// A signature carried as a part-level sibling key (next to
    /// `functionCall`, not inside it) is captured off the stream and carried
    /// on the emitted tool call. Both wire spellings are accepted — snake_case
    /// (early dumps) and the confirmed camel `thoughtSignature`.
    #[test]
    fn stream_captures_part_level_sibling_signature() {
        let mut state = GoogleStreamState::new();
        let mut fc_counter = 0u64;
        let event = |data: &str| crate::sse::SseEvent {
            event: None,
            data: Some(data.to_string()),
            id: None,
            keepalive: false,
        };

        // snake_case sibling.
        let payload = serde_json::json!({
            "candidates": [{
                "content": {
                    "parts": [
                        {"functionCall": {"name": "shell", "args": {}}, "thought_signature": "sib-snake"}
                    ]
                },
                "finishReason": "STOP"
            }]
        });
        let chunks: Vec<CompletionChunk> = state
            .handle_event(event(&payload.to_string()), &mut fc_counter, false)
            .into_iter()
            .chain(state.finish_at_eof())
            .map(|r| r.expect("chunk emitted"))
            .collect();
        let calls: Vec<&ToolCall> = chunks.iter().filter_map(|c| c.tool_call.as_ref()).collect();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].thought_signature.as_deref(), Some("sib-snake"));

        // A completed choice accepts only trailing usage. A second
        // signature spelling belongs to a separate response.
        assert!(state.handle_event(event(&payload.to_string()), &mut fc_counter, false).is_empty());
        assert!(state.finish_at_eof().is_empty());
        let mut state = GoogleStreamState::new();
        let mut fc_counter = 0;
        // camelCase sibling — the confirmed wire spelling.
        let payload = serde_json::json!({
            "candidates": [{
                "content": {
                    "parts": [
                        {"functionCall": {"name": "read_file", "args": {}}, "thoughtSignature": "sib-camel"}
                    ]
                },
                "finishReason": "STOP"
            }]
        });
        let chunks: Vec<CompletionChunk> = state
            .handle_event(event(&payload.to_string()), &mut fc_counter, false)
            .into_iter()
            .chain(state.finish_at_eof())
            .map(|r| r.expect("chunk emitted"))
            .collect();
        let calls: Vec<&ToolCall> = chunks.iter().filter_map(|c| c.tool_call.as_ref()).collect();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].thought_signature.as_deref(), Some("sib-camel"));
    }

    /// ADR-66 §4 family: the loose tier flattens nested properties for the
    /// active tier and the adapted arguments re-nest into the tools'
    /// original nested shape. (Note: every `gemini-*` name contains the
    /// weak-tier "mini" hint — "ge**mini**" — so under `Auto` all Gemini
    /// models adapt; the explicit dials pin the tier for this test.)
    #[test]
    fn google_loose_schema_tier_resolves_and_round_trips() {
        let strict_provider = GoogleProvider::new("k".to_string(), "gemini-2.0-flash".into(), 30)
            .with_tool_schema_mode(concerto_config::ToolSchemaMode::Strict);
        let loose_provider = GoogleProvider::new("k".to_string(), "gemini-2.0-flash".into(), 30)
            .with_tool_schema_mode(concerto_config::ToolSchemaMode::Loose);

        let mut request = CompletionRequest {
            session_id: None,
            stable_system_prefix_bytes: None,
            tools: Some(vec![ToolDefinition {
                name: "runner".into(),
                description: String::new(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "config": {
                            "type": "object",
                            "properties": {"mode": {"type": "string"}},
                            "required": ["mode"]
                        }
                    },
                    "required": ["config"]
                }),
            }]),
            ..Default::default()
        };

        // Strict dial: request untouched.
        assert!(!strict_provider.adapt_tools_for(&mut request, "gemini-2.0-flash"));
        assert!(
            request
                .tools
                .as_ref()
                .and_then(|t| t.first())
                .is_some_and(|tool| tool.parameters["properties"].get("config").is_some()),
            "strict model keeps the nested schema"
        );

        // Loose tier: flattens the nested property.
        assert!(loose_provider.adapt_tools_for(&mut request, "gemini-2.0-flash"));
        let tool = request.tools.as_ref().and_then(|t| t.first()).expect("tool present");
        assert!(
            tool.parameters["properties"].get("config.mode").is_some(),
            "loose tier flattens nested properties: {}",
            tool.parameters
        );

        // The wire round trip: dotted arguments emitted by the weak model
        // re-nest into the original nested shape.
        let fc = serde_json::json!({"name": "runner", "args": {"config.mode": "fast"}});
        let mut args = function_call_args(&fc);
        crate::adapters::schema_loose::unflatten_tool_arguments(&mut args);
        assert_eq!(args, serde_json::json!({"config": {"mode": "fast"}}));
    }

    /// Explicit `Strict` dials win over the weak-model name heuristic.
    #[test]
    fn google_strict_dial_disables_adaptation() {
        let strict = GoogleProvider::new("k".to_string(), "gemini-2.0-flash".into(), 30)
            .with_tool_schema_mode(concerto_config::ToolSchemaMode::Strict);
        let loose = GoogleProvider::new("k".to_string(), "gemini-2.0-flash".into(), 30)
            .with_tool_schema_mode(concerto_config::ToolSchemaMode::Loose);
        let mut request = CompletionRequest {
            session_id: None,
            stable_system_prefix_bytes: None,
            tools: Some(vec![ToolDefinition {
                name: "t".into(),
                description: String::new(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "opts": {"type": "object", "properties": {"x": {"type": "string"}}}
                    }
                }),
            }]),
            ..Default::default()
        };
        assert!(!strict.adapt_tools_for(&mut request, "mimo-v2.5"));
        assert!(loose.adapt_tools_for(&mut request, "gemini-2.0-flash"));
    }

    /// Regression (ADR-75): a `*-free` route name no longer selects the loose
    /// tier. Under `Auto`, a genuine whole `mini` token (e.g.
    /// `gemini-2.0-flash-mini`) still does, while family names that merely
    /// contain a hint as a substring (`gemini`, `minimax`) and a strong model
    /// served behind a free route are left on the verbatim strict schema.
    #[test]
    fn google_free_route_name_is_not_weak() {
        let provider = GoogleProvider::new("k".to_string(), "space-bunny-free".into(), 30)
            .with_tool_schema_mode(concerto_config::ToolSchemaMode::Auto);
        let mut request = CompletionRequest {
            session_id: None,
            stable_system_prefix_bytes: None,
            tools: Some(vec![ToolDefinition {
                name: "t".into(),
                description: String::new(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "opts": {"type": "object", "properties": {"x": {"type": "string"}}}
                    }
                }),
            }]),
            ..Default::default()
        };
        assert!(!provider.adapt_tools_for(&mut request, "space-bunny-free"));
    }

    /// ADR-75 / ADR-66 §3 precedence level 2: an advertised `supports_tool_calling`
    /// flag beats the last-resort name heuristic. A model whose name carries
    /// the weak `mini` token as a whole dash-delimited token is kept on the
    /// reliable strict tier when the provider advertises native tool support.
    #[test]
    fn google_advertised_support_beats_name_heuristic() {
        let advertised = GoogleProvider::new("k".to_string(), "gemini-2.0-flash-mini".into(), 30)
            .with_tool_schema_mode(concerto_config::ToolSchemaMode::Auto)
            .with_advertised_tool_support(Some(true));
        let heuristic = GoogleProvider::new("k".to_string(), "gemini-2.0-flash-mini".into(), 30)
            .with_tool_schema_mode(concerto_config::ToolSchemaMode::Auto);
        let make_request = || CompletionRequest {
            session_id: None,
            stable_system_prefix_bytes: None,
            tools: Some(vec![ToolDefinition {
                name: "t".into(),
                description: String::new(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "opts": {"type": "object", "properties": {"x": {"type": "string"}}}
                    }
                }),
            }]),
            ..Default::default()
        };
        let mut advertised_request = make_request();
        let mut heuristic_request = make_request();
        // Advertised true → strict (no adaptation) despite the whole `mini`
        // token in the name...
        assert!(!advertised.adapt_tools_for(&mut advertised_request, "gemini-2.0-flash-mini"));
        // ...while the bare heuristic adapts.
        assert!(heuristic.adapt_tools_for(&mut heuristic_request, "gemini-2.0-flash-mini"));
        // The family marker alone is not a hint: a Gemini name WITHOUT a
        // whole `mini` token never matches the heuristic (ADR-66 §5 token
        // boundary — `gemini` merely *contains* `mini` as a substring).
        let mut plain_request = make_request();
        assert!(!heuristic.adapt_tools_for(&mut plain_request, "gemini-2.0-flash"));
    }

    fn eof_wire(value: serde_json::Value) -> Vec<u8> {
        format!("data: {value}\n\n").into_bytes()
    }

    #[tokio::test]
    async fn premature_eof_google_rejects_missing_completion_evidence() {
        let partial = eof_wire(serde_json::json!({"candidates":[{"content":{"parts":[
            {"text":"partial"}, {"functionCall":{"name":"shell","args":{}}}
        ]}}]}));
        for frames in [
            vec![],
            vec![partial.clone()],
            vec![
                partial.clone(),
                eof_wire(
                    serde_json::json!({"candidates":[{"finishReason":"FINISH_REASON_UNSPECIFIED"}]}),
                ),
            ],
            vec![partial, b"data: {\"candidates\":[{\"finishReason\":\"STOP\"}]}\n".to_vec()],
        ] {
            let chunks = decode_google_stream(
                futures::stream::iter(frames.into_iter().map(Ok)),
                false,
                CancellationToken::new(),
            )
            .collect::<Vec<_>>()
            .await;
            assert!(
                matches!(chunks.last(), Some(Err(ProviderError::StreamTransport(_)))),
                "{chunks:?}"
            );
            assert!(chunks
                .iter()
                .filter_map(|c| c.as_ref().ok())
                .all(|c| !c.is_final && c.tool_call.is_none()));
        }
    }

    #[tokio::test]
    async fn premature_eof_google_accepts_stop_and_preserves_trailing_usage_once() {
        for done_count in 0..=2 {
            let mut frames = vec![
                eof_wire(serde_json::json!({"candidates":[{"content":{"parts":[
                    {"functionCall":{"name":"shell","args":{}},"thoughtSignature":"signed"}
                ]},"finishReason":"STOP"}]})),
                eof_wire(
                    serde_json::json!({"usageMetadata":{"promptTokenCount":17,"candidatesTokenCount":4}}),
                ),
            ];
            frames.extend((0..done_count).map(|_| b"data: [DONE]\n\n".to_vec()));
            let chunks = decode_google_stream(
                futures::stream::iter(frames.into_iter().map(Ok)),
                false,
                CancellationToken::new(),
            )
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
            crate::testing::assert_terminal_usage_contract(&chunks);
            assert_eq!(chunks.iter().filter(|c| c.is_final).count(), 1);
            assert_eq!(chunks.iter().filter(|c| c.tool_call.is_some()).count(), 1);
            assert_eq!(
                chunks[0].tool_call.as_ref().unwrap().thought_signature.as_deref(),
                Some("signed")
            );
            assert_eq!(chunks.last().unwrap().usage.as_ref().unwrap().prompt_tokens, Some(17));
            assert_eq!(chunks.last().unwrap().usage.as_ref().unwrap().completion_tokens, Some(4));
        }
    }

    #[tokio::test]
    async fn premature_eof_google_non_stop_terminal_is_not_duplicated() {
        use concerto_core::error::IncompleteReason;
        for (done, first_stop) in [(false, None), (true, None), (true, Some("STOP"))] {
            let mut frames = vec![
                eof_wire(serde_json::json!({"candidates":[{"content":{"parts":[
                    {"functionCall":{"name":"read","args":{"path":"note"}}}
                ]},"finishReason":first_stop}]})),
                eof_wire(serde_json::json!({"candidates":[{"finishReason":"MAX_TOKENS"}]})),
                eof_wire(serde_json::json!({"usageMetadata":{"candidatesTokenCount":4}})),
            ];
            if done {
                frames.push(b"data: [DONE]\n\n".to_vec());
            }
            let chunks = decode_google_stream(
                futures::stream::iter(frames.into_iter().map(Ok)),
                false,
                CancellationToken::new(),
            )
            .collect::<Vec<_>>()
            .await;
            assert_eq!(chunks.len(), 1, "no partial tool, replay or second terminal");
            let error = chunks[0].as_ref().unwrap_err();
            assert!(matches!(
                error,
                ProviderError::IncompleteResponse { reason: IncompleteReason::OutputLimit, .. }
            ));
            assert_eq!(error.reported_usage().unwrap().completion_tokens, Some(4));
        }
    }

    #[tokio::test]
    async fn incomplete_response_gemini_error_ends_at_done_even_on_open_transport() {
        let error = eof_wire(serde_json::json!({"error":{"message":"private details"}}));
        let mut chunks = decode_google_stream(
            futures::stream::iter([Ok(error), Ok(b"data: [DONE]\n\n".to_vec())])
                .chain(futures::stream::pending()),
            false,
            CancellationToken::new(),
        );
        let result = chunks.next().await.unwrap().unwrap_err();
        assert!(matches!(
            result,
            ProviderError::IncompleteResponse {
                reason: concerto_core::error::IncompleteReason::Failed,
                ..
            }
        ));
        assert!(!result.to_string().contains("private details"));
        assert!(matches!(futures::poll!(chunks.next()), std::task::Poll::Ready(None)));
    }

    #[tokio::test]
    async fn premature_eof_google_preserves_transport_errors_and_cancellation() {
        let stop = eof_wire(
            serde_json::json!({"candidates":[{"content":{"parts":[{"text":"partial"}]},"finishReason":"STOP"}]}),
        );
        let chunks = decode_google_stream(
            futures::stream::iter(vec![
                Ok(stop.clone()),
                Err(ProviderError::StreamTransport("reset".into())),
            ]),
            false,
            CancellationToken::new(),
        )
        .collect::<Vec<_>>()
        .await;
        assert!(
            matches!(chunks.last(), Some(Err(ProviderError::StreamTransport(message))) if message == "reset")
        );
        assert!(chunks.iter().filter_map(|c| c.as_ref().ok()).all(|c| !c.is_final));

        let cancel = CancellationToken::new();
        let mut stream = decode_google_stream(
            futures::stream::iter([Ok(stop)]).chain(futures::stream::pending()),
            false,
            cancel.clone(),
        );
        assert_eq!(stream.next().await.unwrap().unwrap().delta, "partial");
        cancel.cancel();
        let chunks = stream.collect::<Vec<_>>().await;
        assert_eq!(chunks.len(), 1);
        assert!(matches!(chunks[0], Err(ProviderError::Cancelled)));
    }

    /// ADR-48 §4: Gemini's `usageMetadata` (`promptTokenCount` /
    /// `candidatesTokenCount`, reported on the final streamed chunk) is
    /// captured and attached to the terminal chunk only; intermediate chunks
    /// carry no usage.
    #[test]
    fn stream_captures_usage_on_final_chunk() {
        let mut state = GoogleStreamState::new();
        let mut fc_counter = 0u64;
        let event = |data: &str| crate::sse::SseEvent {
            event: None,
            data: Some(data.to_string()),
            id: None,
            keepalive: false,
        };

        let mut chunks: Vec<CompletionChunk> = Vec::new();
        // Content delta (no usage on intermediate chunks).
        chunks.extend(
            state
                .handle_event(
                    event(r#"{"candidates":[{"content":{"parts":[{"text":"hello"}]}}]}"#),
                    &mut fc_counter,
                    false,
                )
                .into_iter()
                .map(|r| r.expect("chunk emitted")),
        );
        // The final data chunk carries usageMetadata; Gemini ends the stream
        // with finishReason "STOP"; compatible gateways may also send [DONE].
        chunks.extend(
            state
                .handle_event(
                    event(r#"{"candidates":[{"content":{"parts":[{"text":" world"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":11,"candidatesTokenCount":5}}"#),
                    &mut fc_counter,
                    false,
                )
                .into_iter()
                .map(|r| r.expect("chunk emitted")),
        );
        chunks.extend(
            state
                .handle_event(event("[DONE]"), &mut fc_counter, false)
                .into_iter()
                .map(|r| r.expect("chunk emitted")),
        );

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
                prompt_tokens: Some(11),
                completion_tokens: Some(5),
                ..CompletionUsage::default()
            })
        );
        crate::testing::assert_terminal_usage_contract(&chunks);
    }

    #[test]
    fn incomplete_response_preserves_gemini_usage_on_non_stop_finish() {
        use concerto_core::error::IncompleteReason;
        for (payload, reason) in [
            (serde_json::json!({"finishReason":false}), IncompleteReason::Malformed),
            (serde_json::json!({"finishReason":"MAX_TOKENS"}), IncompleteReason::OutputLimit),
            (serde_json::json!({"finishReason":"SAFETY"}), IncompleteReason::Filtered),
            (
                serde_json::json!({"finishReason":"MALFORMED_FUNCTION_CALL"}),
                IncompleteReason::InvalidToolCall,
            ),
        ] {
            let mut state = GoogleStreamState::new();
            let data = serde_json::json!({
                "candidates":[payload],
                "usageMetadata":{"promptTokenCount":9,"candidatesTokenCount":3}
            });
            let event = crate::sse::SseEvent {
                event: None,
                data: Some(data.to_string()),
                id: None,
                keepalive: false,
            };
            let mut next_call = 0;
            assert!(state.handle_event(event, &mut next_call, false).is_empty());
            let items = state.finish_at_eof();
            assert_eq!(items.len(), 1);
            let error = items[0].as_ref().unwrap_err();
            assert!(matches!(error, ProviderError::IncompleteResponse {
                reason: actual, ..
            } if *actual == reason));
            assert_eq!(
                error.reported_usage(),
                Some(CompletionUsage {
                    prompt_tokens: Some(9),
                    completion_tokens: Some(3),
                    ..CompletionUsage::default()
                })
            );
            assert!(state.finish_stream().is_empty());
        }
    }

    #[tokio::test]
    async fn incomplete_response_rejects_blocked_prompts_without_candidates() {
        let data = eof_wire(serde_json::json!({"promptFeedback":{"blockReason":"SAFETY"}}));
        let result = decode_google_stream(
            futures::stream::iter([Ok(data)]),
            false,
            CancellationToken::new(),
        )
        .collect::<Vec<_>>()
        .await;
        assert!(matches!(
            result.as_slice(),
            [Err(ProviderError::IncompleteResponse {
                reason: concerto_core::error::IncompleteReason::Filtered,
                ..
            })]
        ));
    }

    /// ADR-48 §4: a `usageMetadata` object with no token counts is not a
    /// measurement and must not be surfaced as one (mirrors the OpenAI /
    /// Anthropic capture rule).
    #[test]
    fn stream_ignores_usage_without_counts() {
        let mut state = GoogleStreamState::new();
        let mut fc_counter = 0u64;
        let event = |data: &str| crate::sse::SseEvent {
            event: None,
            data: Some(data.to_string()),
            id: None,
            keepalive: false,
        };

        let mut chunks: Vec<CompletionChunk> = Vec::new();
        chunks.extend(
            state
                .handle_event(
                    event(r#"{"candidates":[],"usageMetadata":{}}"#),
                    &mut fc_counter,
                    false,
                )
                .into_iter()
                .map(|r| r.expect("chunk emitted")),
        );
        chunks.extend(
            state
                .handle_event(event("[DONE]"), &mut fc_counter, false)
                .into_iter()
                .map(|r| r.expect("chunk emitted")),
        );
        let terminal = chunks.last().expect("terminal chunk");
        assert!(terminal.is_final);
        assert_eq!(terminal.usage, None, "counts-less usageMetadata must stay None");
        crate::testing::assert_terminal_usage_contract(&chunks);
    }
}
