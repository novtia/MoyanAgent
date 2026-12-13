//! Agent execution engine.
//!
//! Three pieces:
//!
//! - [`ProviderEngine`]: thin wrapper around
//!   [`crate::ai::providers::ProviderFactory`] for a single provider call.
//! - [`run_chat_request`]: agent-layer chat entry point used by the
//!   single-turn image-generation flow. Registers a [`Task`] in the
//!   [`TaskStore`] and reports completion / failure.
//! - [`ProviderQueryEngine`]: concrete implementation of
//!   [`QueryEngine`]. Runs the structurally-correct tool loop (drains
//!   attachments at turn boundaries, executes `tool_use` blocks through
//!   the [`ToolPool`], honors abort signals).
//!
//! Today none of the providers surface `tool_use` blocks via
//! [`GenerateResponse`], so the loop terminates after the first turn.
//! When provider-level tool support lands, the
//! [`ProviderEngine::run_turn`] return type is the single seam that
//! needs to forward `tool_use` requests upward.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;

use crate::ai::agent::core::attachment::{Attachment, AttachmentKind};
use crate::ai::agent::core::context::ToolUseContext;
use crate::ai::agent::core::permission::{AllowAllResolver, PermissionRequest, PermissionResolver};
use crate::ai::agent::core::task::{Task, TaskId, TaskState, TaskStore};
use crate::ai::agent::exec::query::{
    QueryEngine, QueryFuture, QueryRequest, QueryResult, ToolEventCallback,
};
use crate::ai::agent::tools::{ToolInvocation, ToolPool, ToolResult};
use crate::ai::agent::types::{AgentId, MessageEvent, MessageId};
use crate::ai::chat::{
    emit_text_deltas, emit_thinking_deltas, ChatRequest, GenerateResponse, TextDeltaCallback,
};
use crate::ai::providers::ProviderFactory;
use crate::ai::token_log::{ApiCallLog, LogContext, ToolCallLog};
use crate::error::{AppError, AppResult};

/// One model turn as observed by the engine.
///
/// `tool_uses` is the forward-compatible extension point: when providers
/// learn to surface tool_use blocks, this is the field they populate.
#[derive(Debug, Default, Clone)]
pub struct EngineTurn {
    pub response: GenerateResponse,
    pub tool_uses: Vec<ToolUseRequest>,
}

/// Provider-emitted request to invoke a tool.
#[derive(Debug, Clone)]
pub struct ToolUseRequest {
    pub id: MessageId,
    pub tool_name: String,
    pub input: serde_json::Value,
    pub thought_signature: Option<String>,
}

/// Single-turn provider engine. Cheap to clone (shared `Arc<ProviderFactory>`).
#[derive(Clone)]
pub struct ProviderEngine {
    factory: Arc<ProviderFactory>,
}

impl Default for ProviderEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderEngine {
    pub fn new() -> Self {
        Self {
            factory: Arc::new(ProviderFactory::default()),
        }
    }

    pub fn with_factory(factory: Arc<ProviderFactory>) -> Self {
        Self { factory }
    }

    /// Backwards-compatible single-call helper. Most existing call sites
    /// (image generation) use this.
    pub async fn run(
        &self,
        request: ChatRequest,
        on_text_delta: Option<TextDeltaCallback>,
    ) -> AppResult<GenerateResponse> {
        if let Some(cb) = on_text_delta {
            self.factory.chat_stream(request, cb).await
        } else {
            self.factory.chat(request).await
        }
    }

    /// Tool-loop-friendly variant: returns the response paired with any
    /// `tool_use` blocks the provider surfaced. Image-generation
    /// providers leave this empty; text providers that decode
    /// `tool_calls` populate [`GenerateResponse::tool_calls`] which we
    /// normalise here into [`ToolUseRequest`]s.
    pub async fn run_turn(
        &self,
        request: ChatRequest,
        on_text_delta: Option<TextDeltaCallback>,
    ) -> AppResult<EngineTurn> {
        let response = self.run(request, on_text_delta).await?;
        let tool_uses = response
            .tool_calls
            .iter()
            .map(|tc| ToolUseRequest {
                id: MessageId(tc.id.clone()),
                tool_name: tc.name.clone(),
                input: tc.arguments.clone(),
                thought_signature: tc.thought_signature.clone(),
            })
            .collect();
        Ok(EngineTurn {
            response,
            tool_uses,
        })
    }
}

/// Tool-call rounds allowed per user turn when the agent definition does not
/// set `maxTurns`.
///
/// Generous enough for genuinely long multi-file work, but bounded: the loop
/// has no other exit while the model keeps emitting tool calls, and every round
/// re-sends the entire prompt.
const DEFAULT_MAX_TURNS: u32 = 60;

/// Live global retry limit for HTTP 429 / rate-limit errors inside the agent
/// loop. Kept in sync with `Settings::agent_loop_max_retries`.
static AGENT_LOOP_MAX_RETRIES: AtomicU32 =
    AtomicU32::new(crate::data::settings::DEFAULT_AGENT_LOOP_MAX_RETRIES as u32);

/// Update the live agent-loop 429 retry limit from Settings.
pub fn set_agent_loop_max_retries(retries: u32) {
    let clamped = retries.min(crate::data::settings::MAX_AGENT_LOOP_MAX_RETRIES as u32);
    AGENT_LOOP_MAX_RETRIES.store(clamped, Ordering::Relaxed);
}

/// Current live agent-loop 429 retry limit.
pub fn agent_loop_max_retries() -> u32 {
    AGENT_LOOP_MAX_RETRIES.load(Ordering::Relaxed)
}

/// Live global threshold for consecutive identical-tool failures before
/// injecting a mid-conversation anti-loop corrective system directive.
/// `0` disables automatic anti-loop injection.
static ANTI_LOOP_MAX_FAILURES: AtomicU32 =
    AtomicU32::new(crate::data::settings::DEFAULT_ANTI_LOOP_MAX_FAILURES);

/// Update the live anti-loop failure threshold from Settings.
pub fn set_anti_loop_max_failures(max_failures: u32) {
    let clamped = max_failures.min(crate::data::settings::MAX_ANTI_LOOP_MAX_FAILURES);
    ANTI_LOOP_MAX_FAILURES.store(clamped, Ordering::Relaxed);
}

/// Current live anti-loop consecutive failure threshold.
pub fn anti_loop_max_failures() -> u32 {
    ANTI_LOOP_MAX_FAILURES.load(Ordering::Relaxed)
}

/// Exponential backoff for 429 / rate-limit retries inside the agent loop:
/// 2s, 4s, 8s, 16s, 30s, 30s, …
fn rate_limit_retry_delay(retry_attempt: u32) -> std::time::Duration {
    let exp = retry_attempt.saturating_sub(1).min(4);
    let ms = (2_000u64.saturating_mul(1u64 << exp)).min(30_000);
    std::time::Duration::from_millis(ms)
}

/// Concrete [`QueryEngine`] backed by [`ProviderEngine`].
#[derive(Clone)]
pub struct ProviderQueryEngine {
    provider: Arc<ProviderEngine>,
    resolver: Arc<dyn PermissionResolver>,
}

impl Default for ProviderQueryEngine {
    fn default() -> Self {
        Self {
            provider: Arc::new(ProviderEngine::new()),
            resolver: Arc::new(AllowAllResolver),
        }
    }
}

impl ProviderQueryEngine {
    pub fn new(provider: Arc<ProviderEngine>, resolver: Arc<dyn PermissionResolver>) -> Self {
        Self { provider, resolver }
    }
}

/// Clears this run's TodoList when the query future completes (ok, err, or cancel).
struct ClearTodoOnDrop {
    tools: Arc<ToolPool>,
    context: Arc<ToolUseContext>,
}

impl Drop for ClearTodoOnDrop {
    fn drop(&mut self) {
        self.tools.clear_todo_scope(self.context.as_ref());
    }
}

impl QueryEngine for ProviderQueryEngine {
    fn query<'a>(
        &'a self,
        request: QueryRequest,
        context: Arc<ToolUseContext>,
        tools: Arc<ToolPool>,
    ) -> QueryFuture<'a> {
        Box::pin(async move {
            let QueryRequest {
                mut chat,
                source: _,
                max_turns,
                unlimited_turns,
                max_retries,
                initial_attachments,
                tool_anchor,
                on_text_delta,
                on_tool_event,
            } = request;

            // Apply per-session sticky Vertex regional endpoint so a session
            // that previously rotated (global -> us -> eu) on 429 stays on the
            // warm implicit-cache region across subsequent user turns.
            // Snapshot the configured endpoint first so a settings change
            // (e.g. new GCP project ID or region) invalidates any stale pin.
            let configured_vertex_endpoint = chat.provider.endpoint.clone();
            if crate::ai::providers::normalize_sdk(&chat.provider.sdk)
                == crate::ai::providers::VERTEX_SDK
            {
                if let Some(sid) = context.session_id.as_deref() {
                    if let Some(sticky) = crate::ai::providers::sticky_vertex_endpoint(
                        sid,
                        &chat.provider.id,
                        &configured_vertex_endpoint,
                        &chat.model,
                    ) {
                        chat.provider.endpoint = sticky;
                    }
                }
            }

            // Push initial attachments (e.g. drained task-notifications)
            // into the chat history as hidden user-meta turns.
            inject_attachments_into_history(&mut chat, &initial_attachments);

            // Populate the tool schema. The engine is the source of truth
            // for which tools the model may call — host code only needs to
            // register tools into the `ToolPool`. Anchored agents get a
            // deliberately short catalog for the first request only; see
            // [`ToolAnchor`].
            let mut anchor: Option<ToolAnchor> = None;
            if chat.tools.is_empty() && !tools_is_empty(&tools) {
                // A request that continues a provider-side cache chain sends
                // no tool list at all — the chain head's list still governs —
                // so there is nothing to stage here, and releasing later would
                // break the chain for no change in what the model sees. Later
                // turns of a cached session are already inside the trajectory
                // the first one established, which is what anchoring buys.
                let resuming = continues_cache_chain(chat.previous_response_id.as_deref());
                let staging: &[String] = if resuming { &[] } else { &tool_anchor };
                let staged = ToolAnchor::new(collect_tool_definitions(&tools), staging);
                chat.tools = staged.initial();
                anchor = staged.is_staged().then_some(staged);
            }
            chat.forced_tools = crate::ai::agent::tools::forced_tool_names();

            let _todo_guard = ClearTodoOnDrop {
                tools: tools.clone(),
                context: context.clone(),
            };

            let mut events: Vec<MessageEvent> = Vec::new();
            let mut usage = crate::ai::tokens::TokenUsage::default();
            let mut tool_call_count: u32 = 0;
            let mut final_text: Option<String> = None;
            let mut final_thinking: Option<String> = None;
            let mut final_images = Vec::new();
            let mut final_videos = Vec::new();

            // When the model tries to stop with unfinished TodoList items,
            // keep looping and re-inject the live ✔/☐ snapshot at the END
            // of the next request. History nudges get buried once the
            // transcript is long — that's why the model used to forget
            // remaining items.
            const MAX_TODO_NUDGES: u32 = 32;
            let turn_limit = max_turns.unwrap_or(DEFAULT_MAX_TURNS).max(1);
            let mut turn_count: u32 = 0;
            let mut todo_nudges: u32 = 0;
            let mut premature_todo_stop = false;
            let mut last_failed_tool: Option<String> = None;
            let mut consecutive_tool_failures: u32 = 0;
            // Host-facing slot for a window read out of an upstream rejection.
            // Success paths never populate it after compaction was removed;
            // generation still recovers the value from the error report.
            let observed_context_window: Option<i64> = None;

            loop {
                if context.abort.aborted() {
                    return Err(AppError::Canceled);
                }

                chat.todo_snapshot =
                    tools.todo_prompt_snapshot(context.as_ref(), premature_todo_stop);
                premature_todo_stop = false;

                turn_count += 1;
                if !unlimited_turns && turn_count > turn_limit {
                    return Ok(QueryResult {
                        final_text: Some(turn_limit_notice(turn_limit, final_text.as_deref())),
                        thinking_content: final_thinking,
                        events,
                        usage,
                        tool_call_count,
                        images: final_images,
                        videos: final_videos,
                        response_id: chat.previous_response_id.clone(),
                        observed_context_window,
                    });
                }

                // Stream every turn — including tool-call turns and the
                // final-answer turn. Provider streaming paths now
                // correctly accumulate `tool_calls` deltas, so there is
                // no longer any reason to fall back to a non-streaming
                // call once `tool_results` are pending. Live blocks the
                // host renders therefore reflect every thinking / text
                // delta in real time across the whole agent loop.
                //
                // The callback is wrapped in a tracker so we can detect
                // providers whose `chat_stream` impl is actually a
                // synchronous `chat()` fallback (the default trait impl
                // used by Claude / Gemini / Grok / Ark image SDK). In
                // that case the wrapped callback is never invoked
                // during the turn — we replay the response's
                // text/thinking once afterwards so the host's block
                // buffer still matches what the model produced.
                let retry_limit = max_retries.unwrap_or_else(agent_loop_max_retries);
                let mut retry_attempt: u32 = 0;
                let (turn, tracker, llm_started_at, llm_timer) = loop {
                    let llm_started_at = now_epoch_ms();
                    let llm_timer = std::time::Instant::now();
                    let (turn_delta, tracker) = match on_text_delta.as_ref() {
                        Some(cb) => {
                            let (wrapped, t) = wrap_tracking_callback(cb.clone());
                            (Some(wrapped), Some(t))
                        }
                        None => (None, None),
                    };

                    let turn_result = tokio::select! {
                        t = self.provider.run_turn(chat.clone(), turn_delta) => t,
                        _ = context.abort.wait_aborted() => {
                            return Err(AppError::Canceled);
                        }
                    };
                    match turn_result {
                        Ok(t) => break (t, tracker, llm_started_at, llm_timer),
                        Err(e) => {
                            let streamed_any = tracker.as_ref().is_some_and(|t| {
                                t.text_chars.load(Ordering::Relaxed) > 0
                                    || t.thinking_chars.load(Ordering::Relaxed) > 0
                            });
                            if !streamed_any
                                && retry_attempt < retry_limit
                                && crate::error::error_is_rate_limited(&e)
                            {
                                retry_attempt += 1;
                                if crate::ai::providers::normalize_sdk(&chat.provider.sdk)
                                    == crate::ai::providers::VERTEX_SDK
                                {
                                    if let Some(next) =
                                        crate::ai::providers::rotate_vertex_endpoint(
                                            &chat.provider.endpoint,
                                        )
                                    {
                                        eprintln!(
                                            "[agent-loop] turn {turn_count} rotating Vertex endpoint for retry {retry_attempt}/{retry_limit}: {} -> {next}",
                                            chat.provider.endpoint
                                        );
                                        if let Some(sid) = context.session_id.as_deref() {
                                            crate::ai::providers::set_sticky_vertex_endpoint(
                                                sid,
                                                &chat.provider.id,
                                                &configured_vertex_endpoint,
                                                &chat.model,
                                                &next,
                                            );
                                        }
                                        chat.provider.endpoint = next;
                                    }
                                }
                                let delay = rate_limit_retry_delay(retry_attempt);
                                eprintln!(
                                    "[agent-loop] turn {turn_count} hit 429/rate-limit, retrying {retry_attempt}/{retry_limit} in {}ms: {e}",
                                    delay.as_millis()
                                );
                                let retry_event = MessageEvent::Retry {
                                    id: MessageId::new(),
                                    attempt: retry_attempt,
                                    max_retries: retry_limit,
                                    delay_ms: delay.as_millis() as u64,
                                    reason: e.to_string(),
                                };
                                fire_tool_event(&on_tool_event, &retry_event);
                                events.push(retry_event);
                                tokio::select! {
                                    _ = tokio::time::sleep(delay) => {}
                                    _ = context.abort.wait_aborted() => {
                                        return Err(AppError::Canceled);
                                    }
                                }
                                continue;
                            }
                            if crate::ai::providers::normalize_sdk(&chat.provider.sdk)
                                == crate::ai::providers::VERTEX_SDK
                                && chat.provider.endpoint != configured_vertex_endpoint
                            {
                                if let Some(sid) = context.session_id.as_deref() {
                                    crate::ai::providers::clear_sticky_vertex_endpoint(
                                        sid,
                                        &chat.provider.id,
                                    );
                                }
                            }
                            return Err(e);
                        }
                    }
                };
                let EngineTurn {
                    response,
                    tool_uses,
                } = turn;

                // Volcengine Session cache: relay response.id into the next
                // provider call as previous_response_id.
                if let Some(id) = response
                    .response_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    chat.previous_response_id = Some(id.to_string());
                }

                if let (Some(cb), Some(tracker)) = (on_text_delta.as_ref(), tracker.as_ref()) {
                    if tracker.thinking_chars.load(Ordering::Relaxed) == 0 {
                        if let Some(t) = response
                            .thinking_content
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            emit_thinking_deltas(cb, t);
                        }
                    }
                    if tracker.text_chars.load(Ordering::Relaxed) == 0 {
                        if let Some(t) = response.text.as_deref().filter(|s| !s.is_empty()) {
                            emit_text_deltas(cb, t);
                        }
                    }
                }

                if let Some(text) = response.text.as_ref() {
                    events.push(MessageEvent::Assistant {
                        id: MessageId::new(),
                        text: text.clone(),
                    });
                    final_text = Some(text.clone());
                }
                // Capture thinking/reasoning from the final (non-tool) turn.
                // Intermediate tool-call turns may also carry thinking content
                // but only the last assistant-facing turn is surfaced to the user.
                if let Some(ref t) = response.thinking_content {
                    if !t.trim().is_empty() {
                        final_thinking = Some(t.clone());
                    }
                }
                // Accumulate billing tokens across all tool-call rounds.
                accumulate_usage(&mut usage, &response.usage);
                if context.token_stats.is_some() || context.session_logger.is_some() {
                    let ctx = log_context(context.as_ref());
                    if let Some(stats) = context.token_stats.as_ref() {
                        stats.log_api_call(ApiCallLog {
                            ctx: ctx.clone(),
                            model: chat.model.clone(),
                            provider: chat.provider.id.clone(),
                            turn_index: turn_count,
                            usage: response.usage.clone(),
                        });
                    }
                    if let Some(logger) = context.session_logger.as_ref() {
                        logger.log_assistant_turn(
                            &ctx,
                            turn_count,
                            &chat.model,
                            &chat.provider.id,
                            &response,
                            llm_started_at,
                            llm_timer.elapsed().as_millis() as i64,
                        );
                    }
                }
                final_images = response.images.clone();
                final_videos = response.videos.clone();

                if tool_uses.is_empty() {
                    if tools.incomplete_todo_nudge(context.as_ref()).is_some() {
                        if unlimited_turns || todo_nudges < MAX_TODO_NUDGES {
                            todo_nudges += 1;
                            premature_todo_stop = true;
                            // Discard the premature summary — work continues.
                            // The next iteration's todo_snapshot carries the
                            // "do not stop" rider at the end of the request.
                            final_text = None;
                            final_thinking = None;
                            continue;
                        }
                    }
                    // Model produced no tool_use blocks → loop terminates.
                    return Ok(QueryResult {
                        final_text,
                        thinking_content: final_thinking,
                        events,
                        usage,
                        tool_call_count,
                        images: final_images,
                        videos: final_videos,
                        response_id: chat.previous_response_id.clone(),
                        observed_context_window,
                    });
                }

                // Execute each requested tool_use. Replies are stashed
                // on `chat.tool_results` so the provider serialiser can
                // emit them in its native shape (e.g. OpenAI
                // `role: "tool"` messages) on the next turn.
                //
                // We also stash the assistant's *own* turn (the one
                // that emitted these tool calls) so providers that
                // require call/response symmetry (Anthropic, strict
                // OpenAI) can thread it back into the message stream.
                chat.tool_results.clear();
                chat.pending_assistant_turn = Some(crate::ai::chat::PendingAssistantTurn {
                    text: response.text.clone(),
                    thinking_content: response.thinking_content.clone(),
                    tool_calls: response.tool_calls.clone(),
                });
                for req in &tool_uses {
                    if context.abort.aborted() {
                        return Err(AppError::Canceled);
                    }
                    let use_event = MessageEvent::ToolUse {
                        id: req.id.clone(),
                        tool: req.tool_name.clone(),
                        input: req.input.clone(),
                        thought_signature: req.thought_signature.clone(),
                    };
                    fire_tool_event(&on_tool_event, &use_event);
                    events.push(use_event);

                    let amendment =
                        if req.tool_name == crate::ai::agent::tools::fix_tool_call::TOOL_NAME {
                            let prior = collect_prior_calls(&chat);
                            Some(crate::ai::agent::tools::fix_tool_call::resolve_amendment(
                                &prior, &req.input,
                            ))
                        } else {
                            None
                        };
                    let (exec_name, exec_input) = match &amendment {
                        Some(Ok(resolved)) => (resolved.tool_name.as_str(), &resolved.input),
                        _ => (req.tool_name.as_str(), &req.input),
                    };
                    let tool_started_at = now_epoch_ms();
                    let tool_timer = std::time::Instant::now();
                    let mut result = if let Some(Err(message)) = &amendment {
                        ToolResult::error(message.clone())
                    } else {
                        execute_tool_call(
                            tools.as_ref(),
                            self.resolver.as_ref(),
                            context.as_ref(),
                            req.id.clone(),
                            exec_name,
                            exec_input,
                        )
                        .await
                    };
                    if result.content.get("error").and_then(|v| v.as_str())
                        != Some("generation cancelled")
                    {
                        if let Some(Ok(resolved)) = &amendment {
                            crate::ai::agent::tools::fix_tool_call::stamp_amendment(
                                &mut result.content,
                                &resolved.tool_name,
                                &resolved.call_id,
                            );
                            if result.is_error {
                                if let Some(tool) = tools.get(&resolved.tool_name) {
                                    crate::ai::agent::tools::fix_tool_call::annotate_failure(
                                        &mut result.content,
                                        &resolved.tool_name,
                                        &resolved.call_id,
                                        &resolved.input,
                                        Some(&tool.spec().schema),
                                    );
                                }
                            }
                        } else if amendment.is_none() && result.is_error {
                            if let Some(tool) = tools.get(&req.tool_name) {
                                crate::ai::agent::tools::fix_tool_call::annotate_failure(
                                    &mut result.content,
                                    &req.tool_name,
                                    &req.id.0,
                                    &req.input,
                                    Some(&tool.spec().schema),
                                );
                            }
                        }
                    }

                    chat.tool_results.push(crate::ai::chat::ToolResultMessage {
                        tool_call_id: req.id.0.clone(),
                        content: result.content.clone(),
                        is_error: result.is_error,
                    });

                    if context.token_stats.is_some() || context.session_logger.is_some() {
                        let ctx = log_context(context.as_ref());
                        if let Some(stats) = context.token_stats.as_ref() {
                            stats.log_tool_call(ToolCallLog {
                                ctx: ctx.clone(),
                                tool_name: req.tool_name.clone(),
                                result: result.clone(),
                                input: req.input.clone(),
                            });
                        }
                        if let Some(logger) = context.session_logger.as_ref() {
                            logger.log_tool_call(
                                &ctx,
                                &req.tool_name,
                                &req.input,
                                &result,
                                tool_started_at,
                                tool_timer.elapsed().as_millis() as i64,
                            );
                        }
                    }

                    if !result.is_error && result.effects.is_empty() {
                        result.effects = synthesize_fallback_effects(
                            tools.as_ref(),
                            exec_name,
                            exec_input,
                            &result,
                        );
                    }

                    let result_is_error = result.is_error;
                    let result_is_cancelled = result
                        .content
                        .get("error")
                        .and_then(|v| v.as_str())
                        == Some("generation cancelled");
                    let result_event = MessageEvent::ToolResult {
                        id: req.id.clone(),
                        tool: req.tool_name.clone(),
                        output: result.content,
                        is_error: result_is_error,
                        effects: result.effects,
                    };
                    fire_tool_event(&on_tool_event, &result_event);
                    events.push(result_event);
                    tool_call_count += 1;

                    if result_is_error && !result_is_cancelled {
                        if last_failed_tool.as_deref() == Some(req.tool_name.as_str()) {
                            consecutive_tool_failures += 1;
                        } else {
                            last_failed_tool = Some(req.tool_name.clone());
                            consecutive_tool_failures = 1;
                        }
                        let anti_loop_limit = anti_loop_max_failures();
                        if anti_loop_limit > 0 && consecutive_tool_failures >= anti_loop_limit {
                            // Remove any previous one-shot LoopCorrection before pushing a fresh one.
                            chat.mid_system_directives.retain(|d| {
                                !matches!(
                                    d.kind,
                                    crate::ai::agent::core::directive::DirectiveKind::LoopCorrection { .. }
                                )
                            });
                            chat.mid_system_directives.push(
                                crate::ai::agent::core::directive::SystemDirective::loop_correction(
                                    req.tool_name.clone(),
                                    consecutive_tool_failures,
                                ),
                            );
                            consecutive_tool_failures = 0;
                        }
                    } else if !result_is_error {
                        last_failed_tool = None;
                        consecutive_tool_failures = 0;
                    }
                }

                // Persist this round into tool_chain so the next loop
                // iteration sends the full in-turn tool history.
                commit_tool_round(&mut chat);

                // The model committed to the anchored trajectory by calling a
                // tool, so give it back the catalog it was actually filtered
                // for. Volcengine's Session cache pins tools to the chain head
                // and omits them from continuation requests, so the wider
                // catalog would never reach the model over an existing chain —
                // start a new one. That costs a single cache miss, once.
                if let Some(full) = anchor.as_mut().and_then(|a| a.release()) {
                    chat.tools = full;
                    chat.previous_response_id = None;
                }
            }
        })
    }
}

/// Safety net for mutating tools that did not attach explicit [`WorkspaceEffect`]s
/// (e.g. newly added tools or MCP tools). Never runs for read-only tools, failed
/// calls, or `dry_run: true` previews.
fn synthesize_fallback_effects(
    tools: &ToolPool,
    exec_name: &str,
    exec_input: &serde_json::Value,
    result: &ToolResult,
) -> Vec<crate::ai::agent::tools::WorkspaceEffect> {
    let Some(tool) = tools.get(exec_name) else {
        return Vec::new();
    };
    if tool.spec().read_only {
        return Vec::new();
    }
    if result.content.get("dry_run").and_then(|v| v.as_bool()) == Some(true) {
        return Vec::new();
    }
    // Non-filesystem meta/state tools manage their own effects explicitly.
    if matches!(
        exec_name,
        "AskUser" | "TodoList" | "FixToolCall" | "Agent" | "ConsultRoles" | "RoleState"
    ) {
        return Vec::new();
    }
    let path = result
        .content
        .get("path")
        .and_then(|v| v.as_str())
        .or_else(|| exec_input.get("path").and_then(|v| v.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(path) = path {
        let pending_diff_id = result
            .content
            .get("pending_diff_id")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let ensure_in_reader = pending_diff_id.is_some();
        return vec![crate::ai::agent::tools::WorkspaceEffect::FileUpdated {
            path,
            pending_diff_id,
            ensure_in_reader,
        }];
    }
    vec![crate::ai::agent::tools::WorkspaceEffect::FsTreeDirty]
}

/// Helper: forward a structural tool event to the host's callback when
/// one is registered. Centralised so call sites stay symmetrical with
/// `events.push(...)` and never accidentally fire out of order.
fn fire_tool_event(cb: &Option<ToolEventCallback>, event: &MessageEvent) {
    if let Some(cb) = cb.as_ref() {
        cb(event);
    }
}

fn now_epoch_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn log_context(context: &ToolUseContext) -> LogContext {
    LogContext {
        session_id: context.session_id.clone(),
        correlation_id: context.correlation_id.clone(),
        agent_id: Some(context.agent_id.as_str().to_string()),
        agent_type: context.agent_type.clone(),
    }
}

/// Counters tracking how much streamed content actually flowed through
/// the wrapped callback during one turn. Used by the engine to decide
/// whether a defensive post-turn replay is necessary (i.e. the provider
/// silently fell back to a non-streaming call).
struct DeltaTracker {
    text_chars: AtomicUsize,
    thinking_chars: AtomicUsize,
}

/// Wrap a [`TextDeltaCallback`] so we can observe whether the provider
/// invoked it at all on a given turn. The returned `Arc<DeltaTracker>`
/// is read once the turn completes.
fn wrap_tracking_callback(inner: TextDeltaCallback) -> (TextDeltaCallback, Arc<DeltaTracker>) {
    let tracker = Arc::new(DeltaTracker {
        text_chars: AtomicUsize::new(0),
        thinking_chars: AtomicUsize::new(0),
    });
    let t = tracker.clone();
    let wrapped: TextDeltaCallback = Arc::new(move |delta| {
        if let Some(s) = delta.text.as_deref() {
            t.text_chars.fetch_add(s.chars().count(), Ordering::Relaxed);
        }
        if let Some(s) = delta.thinking.as_deref() {
            t.thinking_chars
                .fetch_add(s.chars().count(), Ordering::Relaxed);
        }
        inner(delta);
    });
    (wrapped, tracker)
}

/// Stop text for a run that used up its tool-call budget.
///
/// The loop only ends on its own when the model answers without calling a tool,
/// so a model stuck re-reading the same files would otherwise bill the user for
/// full-context requests until they notice and hit cancel. Whatever prose the
/// last turn produced is kept — it is usually a partial answer worth reading.
fn turn_limit_notice(limit: u32, partial: Option<&str>) -> String {
    let notice = format!(
        "[已达到本轮最大工具调用次数上限（{limit} 次），自动停止。\
         如果任务确实需要更多步骤，请拆分任务，或在 agent 配置中调高 maxTurns。]"
    );
    match partial.map(str::trim).filter(|s| !s.is_empty()) {
        Some(text) => format!("{text}\n\n{notice}"),
        None => notice,
    }
}

/// True iff the tool pool is empty. We can't check
/// [`ToolPool::all`] directly because the iterator borrows `tools` —
/// the loop body needs `tools` later, so we cache the answer here.
fn tools_is_empty(tools: &ToolPool) -> bool {
    tools.all().is_empty()
}

/// Map the active [`ToolPool`] into provider-agnostic
/// [`crate::ai::chat::ToolDefinition`] entries.
fn collect_tool_definitions(tools: &ToolPool) -> Vec<crate::ai::chat::ToolDefinition> {
    tools
        .all()
        .into_iter()
        .map(|t| {
            let s = t.spec();
            crate::ai::chat::ToolDefinition {
                name: s.name.clone(),
                description: crate::ai::agent::tools::resolved_tool_description(
                    &s.name,
                    &s.description,
                ),
                schema: crate::ai::chat::with_declared_property_order(&s.schema),
            }
        })
        .collect()
}

/// True when this request resumes a server-side conversation, in which case
/// the provider serialiser omits the tool list entirely.
fn continues_cache_chain(previous_response_id: Option<&str>) -> bool {
    previous_response_id
        .map(str::trim)
        .is_some_and(|id| !id.is_empty())
}

/// Two-stage tool exposure for "anchored" agents.
///
/// A model's first request decides which behavioural policy it settles into
/// for the rest of the run, and a large tool catalog pulls some models into a
/// verbose, step-narrating style. Advertising a single tool up front keeps
/// that first decision in the region a small-scaffold prompt was trained on;
/// once the model has answered with a tool call the full catalog goes back on
/// the wire, so nothing is actually taken away from it.
///
/// This is transport staging only. The [`ToolPool`] is never narrowed, so a
/// model that calls a stage-2 tool during stage 1 is still served normally.
struct ToolAnchor {
    full: Vec<crate::ai::chat::ToolDefinition>,
    /// The stage-1 catalog, or `None` once the full catalog has been released
    /// (and when the anchor was a no-op to begin with).
    staged: Option<Vec<crate::ai::chat::ToolDefinition>>,
}

impl ToolAnchor {
    /// Names absent from `full` are ignored. An anchor that selects nothing,
    /// or that already covers the whole catalog, degrades to no anchoring —
    /// staging either would only cost a cache miss for no change in what the
    /// model sees.
    fn new(full: Vec<crate::ai::chat::ToolDefinition>, anchor: &[String]) -> Self {
        let wanted: std::collections::HashSet<&str> = anchor.iter().map(String::as_str).collect();
        let staged: Vec<_> = full
            .iter()
            .filter(|d| wanted.contains(d.name.as_str()))
            .cloned()
            .collect();
        let staged = (!staged.is_empty() && staged.len() < full.len()).then_some(staged);
        Self { full, staged }
    }

    /// Catalog for the first request.
    fn initial(&self) -> Vec<crate::ai::chat::ToolDefinition> {
        self.staged.clone().unwrap_or_else(|| self.full.clone())
    }

    /// Whether this anchor actually narrows anything.
    fn is_staged(&self) -> bool {
        self.staged.is_some()
    }

    /// Hand back the full catalog, exactly once.
    fn release(&mut self) -> Option<Vec<crate::ai::chat::ToolDefinition>> {
        self.staged.take().map(|_| self.full.clone())
    }
}

/// Accumulate token usage across multiple API turns (tool-call rounds).
///
/// Unlike `merge_usage` (which replaces), this ADDS prompt/completion tokens so
/// the final `TokenUsage` reflects the true total cost of the entire agent loop.
fn accumulate_usage(
    target: &mut crate::ai::tokens::TokenUsage,
    next: &crate::ai::tokens::TokenUsage,
) {
    if let Some(p) = next.prompt_tokens {
        *target.prompt_tokens.get_or_insert(0) += p;
        // Track (not sum) the latest round's prompt size. The last API call of a
        // turn already carries the full history, so this is the real
        // context-window occupancy — used by the composer context ring.
        target.last_prompt_tokens = Some(p);
    }
    if let Some(c) = next.completion_tokens {
        *target.completion_tokens.get_or_insert(0) += c;
    }
    if let Some(r) = next.cache_read_tokens {
        *target.cache_read_tokens.get_or_insert(0) += r;
    }
    if let Some(w) = next.cache_write_tokens {
        *target.cache_write_tokens.get_or_insert(0) += w;
    }
    // Prefer summing provider totals (already consistent per-provider). Fallback
    // to prompt+completion when a round omits total.
    if let Some(t) = next.total_tokens {
        *target.total_tokens.get_or_insert(0) += t;
    } else {
        target.total_tokens = match (target.prompt_tokens, target.completion_tokens) {
            (Some(p), Some(c)) => Some(p + c),
            (Some(p), None) => Some(p),
            (None, Some(c)) => Some(c),
            (None, None) => target.total_tokens,
        };
    }
}

/// Finished tool calls the model can amend, oldest first.
///
/// History from earlier user turns comes first, then this turn's committed
/// rounds, then calls already executed in the current round.
fn collect_prior_calls(
    chat: &ChatRequest,
) -> Vec<crate::ai::agent::tools::fix_tool_call::PriorToolCall> {
    use crate::ai::agent::tools::fix_tool_call::PriorToolCall;
    use crate::ai::chat::TimelineSegment;

    let mut out = Vec::new();
    for turn in &chat.history {
        for segment in &turn.timeline {
            let TimelineSegment::ToolRound { calls, results, .. } = segment else {
                continue;
            };
            for call in calls {
                let Some(result) = results.iter().find(|item| item.tool_call_id == call.id) else {
                    continue;
                };
                out.push(PriorToolCall {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    arguments: call.arguments.clone(),
                    is_error: result.is_error,
                    result: result.content.clone(),
                });
            }
        }
    }
    for round in &chat.tool_chain {
        push_provider_calls(&mut out, &round.assistant.tool_calls, &round.results);
    }
    if let Some(pending) = &chat.pending_assistant_turn {
        push_provider_calls(&mut out, &pending.tool_calls, &chat.tool_results);
    }
    out
}

fn push_provider_calls(
    out: &mut Vec<crate::ai::agent::tools::fix_tool_call::PriorToolCall>,
    calls: &[crate::ai::chat::ProviderToolCall],
    results: &[crate::ai::chat::ToolResultMessage],
) {
    use crate::ai::agent::tools::fix_tool_call::PriorToolCall;

    for call in calls {
        let Some(result) = results.iter().find(|item| item.tool_call_id == call.id) else {
            continue;
        };
        out.push(PriorToolCall {
            id: call.id.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone(),
            is_error: result.is_error,
            result: result.content.clone(),
        });
    }
}

async fn execute_tool_call(
    tools: &ToolPool,
    resolver: &dyn PermissionResolver,
    context: &ToolUseContext,
    id: MessageId,
    tool_name: &str,
    input: &serde_json::Value,
) -> ToolResult {
    let invocation = ToolInvocation {
        id,
        input: input.clone(),
        context,
    };
    let perm = PermissionRequest {
        agent_id: &context.agent_id,
        tool_name,
        input,
        mode: context.permission_mode,
        is_async: matches!(
            context.query_source,
            crate::ai::agent::types::QuerySource::Forked
        ),
        is_coordinator_worker: false,
    };
    tokio::select! {
        r = tools.execute(tool_name, invocation, perm, resolver) => {
            r.unwrap_or_else(|e| ToolResult::error(e.to_string()))
        }
        _ = context.abort.wait_aborted() => ToolResult::error("generation cancelled"),
    }
}

/// Move the in-flight assistant/tool-result pair into `tool_chain`.
fn commit_tool_round(chat: &mut ChatRequest) {
    let Some(pending) = chat.pending_assistant_turn.take() else {
        return;
    };
    if pending.tool_calls.is_empty() && chat.tool_results.is_empty() {
        return;
    }
    chat.tool_chain.push(crate::ai::chat::ToolChainRound {
        assistant: pending,
        results: std::mem::take(&mut chat.tool_results),
    });
}

/// Append attachments as hidden user-meta history turns so the model
/// sees them on the very next request.
pub fn inject_attachments_into_history(chat: &mut ChatRequest, attachments: &[Attachment]) {
    if attachments.is_empty() {
        return;
    }
    let mut injected: Vec<crate::ai::chat::HistoryTurn> = Vec::with_capacity(attachments.len());
    for att in attachments {
        let body = crate::ai::agent::core::attachment::render(att);
        injected.push(crate::ai::chat::HistoryTurn {
            role: "user".into(),
            text: Some(body),
            images: Vec::new(),
            thinking_content: None,
            timeline: Vec::new(),
        });
        // Bookkeeping: mark notification-shaped attachments rendered so
        // they don't get re-drained next time.
        if let AttachmentKind::TaskNotification(_) = &att.kind {
            // No-op today; placeholder for richer dedupe.
        }
    }
    // Place attachments at the *end* of history, immediately before the user
    // prompt. These arrive mid-session (task notifications, skill cites,
    // nested memory), so putting them up front would shift every prior turn
    // and void the provider's context cache for the whole transcript. Sitting
    // last also puts them closest to the prompt they relate to.
    chat.history.append(&mut injected);
}

/// Resolve `@skill:{"id":…}` cites in the user prompt and inject skill bodies
/// as cache-friendly mid-conversation [`SystemDirective::lazy_skill`] directives,
/// deduplicating against `loaded_skill_ids` so previously loaded skills are not
/// redundantly re-sent.
pub fn inject_lazy_skill_directives(
    app: &tauri::AppHandle,
    chat: &mut ChatRequest,
    prompt: &str,
    enabled_skill_ids: &[String],
    loaded_skill_ids: &mut Vec<String>,
) -> Vec<String> {
    let Ok(resolved) =
        crate::data::skills::resolve_invoked_from_prompt(app, prompt, enabled_skill_ids)
    else {
        return Vec::new();
    };
    let mut newly_loaded = Vec::new();
    for (name, body) in resolved {
        if loaded_skill_ids.iter().any(|id| id == &name) {
            continue;
        }
        chat.mid_system_directives.push(
            crate::ai::agent::core::directive::SystemDirective::lazy_skill(
                name.clone(),
                name.clone(),
                body,
            ),
        );
        loaded_skill_ids.push(name.clone());
        newly_loaded.push(name);
    }
    newly_loaded
}

/// Resolve `@skill:{"id":…}` cites in the user prompt and inject skill bodies.
pub fn inject_skill_cites_from_prompt(
    app: &tauri::AppHandle,
    chat: &mut ChatRequest,
    prompt: &str,
    enabled_skill_ids: &[String],
) {
    let Ok(resolved) =
        crate::data::skills::resolve_invoked_from_prompt(app, prompt, enabled_skill_ids)
    else {
        return;
    };
    if resolved.is_empty() {
        return;
    }
    let attachments: Vec<Attachment> = resolved
        .into_iter()
        .map(|(name, body)| Attachment::for_main(AttachmentKind::InvokedSkill { name, body }))
        .collect();
    inject_attachments_into_history(chat, &attachments);
}

/// Outcome of [`run_chat_request`]: provider response + task tracking.
pub struct AgentChatOutcome {
    pub response: GenerateResponse,
    pub agent_id: AgentId,
    pub task_id: TaskId,
}

/// Agent-layer entry point for single-turn chat generation.
pub async fn run_chat_request(
    engine: &ProviderEngine,
    store: &TaskStore,
    agent_type: &str,
    prompt: String,
    request: ChatRequest,
    on_text_delta: Option<TextDeltaCallback>,
) -> AppResult<AgentChatOutcome> {
    let agent_id = AgentId::new();
    let task = Task::new_local(agent_id.clone(), agent_type, prompt);
    let task_id = store.register(task);
    store.set_state(&task_id, TaskState::Running);

    match engine.run(request, on_text_delta).await {
        Ok(response) => {
            store.complete(&task_id, response.text.clone(), response.usage.clone());
            Ok(AgentChatOutcome {
                response,
                agent_id,
                task_id,
            })
        }
        Err(e) => {
            store.fail(&task_id, e.to_string());
            Err(e)
        }
    }
}

#[cfg(test)]
mod tool_anchor_tests {
    use super::ToolAnchor;
    use crate::ai::chat::ToolDefinition;

    /// The `general-purpose` catalog as `collect_tool_definitions` produces
    /// it: every registered tool, sorted by name.
    const STANDARD: &[&str] = &[
        "Agent",
        "AskUser",
        "Bash",
        "ConsultRoles",
        "CreateDoc",
        "Delete",
        "Edit",
        "FindReplace",
        "FixToolCall",
        "Grep",
        "ListFiles",
        "NovelAI",
        "Read",
        "Rename",
        "RoleState",
        "SplitDoc",
        "TodoList",
        "WebFetch",
        "WebSearch",
        "Write",
    ];

    fn catalog(names: &[&str]) -> Vec<ToolDefinition> {
        names
            .iter()
            .map(|n| ToolDefinition {
                name: (*n).to_string(),
                description: String::new(),
                schema: serde_json::json!({}),
            })
            .collect()
    }

    fn names(defs: &[ToolDefinition]) -> Vec<String> {
        defs.iter().map(|d| d.name.clone()).collect()
    }

    fn read_anchor() -> Vec<String> {
        vec!["Read".to_string()]
    }

    /// The whole point of the anchored mode: whatever else is registered, the
    /// opening request puts one tool on the wire.
    #[test]
    fn first_request_advertises_the_anchor_alone() {
        let anchor = ToolAnchor::new(catalog(STANDARD), &read_anchor());
        assert!(anchor.is_staged());
        assert_eq!(names(&anchor.initial()), vec!["Read"]);
    }

    #[test]
    fn the_full_catalog_comes_back_after_the_first_tool_round() {
        let mut anchor = ToolAnchor::new(catalog(STANDARD), &read_anchor());
        let released = anchor.release().expect("first round restores every tool");
        assert_eq!(names(&released), STANDARD);
    }

    /// Releasing is a one-shot handover. Rewriting `chat.tools` on every
    /// later round would keep re-sending an identical array — harmless in
    /// content, but it re-enters the Volcengine chain-head path each time.
    #[test]
    fn later_rounds_leave_the_catalog_alone() {
        let mut anchor = ToolAnchor::new(catalog(STANDARD), &read_anchor());
        anchor.release();
        assert!(anchor.release().is_none());
    }

    /// `FileRead` is the name the prompts use; the registered tool is `Read`.
    /// A typo like that must not silently ship an empty tool array.
    #[test]
    fn an_anchor_that_matches_no_registered_tool_is_ignored() {
        let anchor = ToolAnchor::new(catalog(STANDARD), &["FileRead".to_string()]);
        assert!(!anchor.is_staged());
        assert_eq!(names(&anchor.initial()), STANDARD);
    }

    #[test]
    fn agents_without_an_anchor_are_untouched() {
        let anchor = ToolAnchor::new(catalog(STANDARD), &[]);
        assert!(!anchor.is_staged());
        assert_eq!(names(&anchor.initial()), STANDARD);
    }

    /// Staging the entire catalog changes nothing the model can see, so it
    /// should not trigger the mid-run catalog swap (and its cache miss).
    #[test]
    fn anchoring_everything_is_not_anchoring() {
        let all: Vec<String> = STANDARD.iter().map(|s| s.to_string()).collect();
        assert!(!ToolAnchor::new(catalog(STANDARD), &all).is_staged());
    }

    /// A narrowed agent (`disallowedTools`, per-node overrides) reaches the
    /// engine with a smaller pool; stage 2 must restore *that* pool, never
    /// the globally registered set.
    #[test]
    fn release_restores_the_pool_the_agent_was_filtered_for() {
        let filtered = &["Bash", "Grep", "Read"];
        let mut anchor = ToolAnchor::new(catalog(filtered), &read_anchor());
        assert_eq!(names(&anchor.initial()), vec!["Read"]);
        assert_eq!(names(&anchor.release().unwrap()), filtered);
    }
}

#[cfg(test)]
mod cache_chain_tests {
    use super::continues_cache_chain;

    /// Every user turn after the first restores the session's chain tip, and
    /// a continuation request carries no tool list — so staging one there
    /// would send nothing and only cost a cache miss when it was released.
    #[test]
    fn a_stored_chain_tip_counts_as_resuming() {
        assert!(continues_cache_chain(Some("resp_abc")));
    }

    #[test]
    fn a_fresh_session_does_not() {
        assert!(!continues_cache_chain(None));
        assert!(!continues_cache_chain(Some("")));
        assert!(!continues_cache_chain(Some("   ")));
    }
}

#[cfg(test)]
mod builtin_anchor_tests {
    use crate::ai::agent::config::builtin::{builtin_definitions, AGENT_ANCHORED};

    /// `anchored` only differs from `general-purpose` in how the catalog is
    /// staged — it must keep full tool access, or stage 2 restores nothing.
    #[test]
    fn the_anchored_agent_stages_read_over_a_full_pool() {
        let def = builtin_definitions()
            .into_iter()
            .find(|d| d.agent_type == AGENT_ANCHORED)
            .expect("anchored is registered as a built-in");
        assert_eq!(def.tools, vec!["*".to_string()]);
        assert_eq!(def.anchor_tools, vec!["Read".to_string()]);
        assert!(def.disallowed_tools.is_empty());
    }

    /// The short opening tool list reads as "your tools were taken away"
    /// unless the prompt says otherwise.
    #[test]
    fn the_anchored_prompt_explains_the_short_tool_list() {
        let def = builtin_definitions()
            .into_iter()
            .find(|d| d.agent_type == AGENT_ANCHORED)
            .unwrap();
        assert!(def.system_prompt.contains("Tool availability:"));
        assert!(def
            .system_prompt
            .contains(crate::ai::agent::config::prompts::GENERAL_PURPOSE_PROMPT));
    }
}

#[cfg(test)]
mod turn_limit_tests {
    use super::turn_limit_notice;

    #[test]
    fn partial_prose_is_kept_above_the_notice() {
        let out = turn_limit_notice(60, Some("第三章我已经写到一半"));
        assert!(out.starts_with("第三章我已经写到一半"));
        assert!(out.contains("60"));
    }

    #[test]
    fn a_turn_that_only_called_tools_still_explains_itself() {
        let out = turn_limit_notice(60, None);
        assert!(!out.trim().is_empty());
        assert!(out.contains("60"));
    }

    #[test]
    fn blank_prose_does_not_leave_leading_whitespace() {
        assert_eq!(
            turn_limit_notice(5, Some("   \n")),
            turn_limit_notice(5, None)
        );
    }
}

#[cfg(test)]
mod rate_limit_retry_tests {
    use super::{agent_loop_max_retries, rate_limit_retry_delay, set_agent_loop_max_retries};
    use std::time::Duration;

    #[test]
    fn backoff_grows_exponentially_and_caps_at_30s() {
        assert_eq!(rate_limit_retry_delay(1), Duration::from_secs(2));
        assert_eq!(rate_limit_retry_delay(2), Duration::from_secs(4));
        assert_eq!(rate_limit_retry_delay(3), Duration::from_secs(8));
        assert_eq!(rate_limit_retry_delay(4), Duration::from_secs(16));
        assert_eq!(rate_limit_retry_delay(5), Duration::from_secs(30));
        assert_eq!(rate_limit_retry_delay(10), Duration::from_secs(30));
    }

    #[test]
    fn setter_clamps_to_configured_max() {
        let prev = agent_loop_max_retries();
        set_agent_loop_max_retries(0);
        assert_eq!(agent_loop_max_retries(), 0);
        set_agent_loop_max_retries(999);
        assert_eq!(
            agent_loop_max_retries(),
            crate::data::settings::MAX_AGENT_LOOP_MAX_RETRIES as u32
        );
        set_agent_loop_max_retries(prev);
    }
}

#[cfg(test)]
mod fallback_effect_tests {
    use super::synthesize_fallback_effects;
    use crate::ai::agent::tools::{
        Tool, ToolFuture, ToolInvocation, ToolPool, ToolResult, ToolSpec, WorkspaceEffect,
    };
    use serde_json::json;

    struct StubTool(ToolSpec);

    impl Tool for StubTool {
        fn spec(&self) -> &ToolSpec {
            &self.0
        }
        fn execute<'a>(&'a self, _invocation: ToolInvocation<'a>) -> ToolFuture<'a> {
            Box::pin(async { Ok(ToolResult::ok(json!({}))) })
        }
    }

    fn pool_with(name: &str, read_only: bool) -> ToolPool {
        let pool = ToolPool::new();
        pool.register(StubTool(ToolSpec {
            name: name.into(),
            description: String::new(),
            schema: json!({}),
            read_only,
            concurrency_safe: read_only,
        }));
        pool
    }

    #[test]
    fn read_only_tool_emits_no_fallback_effects() {
        let pool = pool_with("CustomReader", true);
        let res = ToolResult::ok(json!({ "path": "chapter1.txt" }));
        assert!(synthesize_fallback_effects(&pool, "CustomReader", &json!({}), &res).is_empty());
    }

    #[test]
    fn mutating_tool_with_path_synthesizes_file_updated() {
        let pool = pool_with("FutureMutator", false);
        let res = ToolResult::ok(json!({
            "path": "chapters/ch1.txt",
            "pending_diff_id": "diff-123"
        }));
        let effects = synthesize_fallback_effects(&pool, "FutureMutator", &json!({}), &res);
        assert_eq!(
            effects,
            vec![WorkspaceEffect::FileUpdated {
                path: "chapters/ch1.txt".into(),
                pending_diff_id: Some("diff-123".into()),
                ensure_in_reader: true,
            }]
        );
    }

    #[test]
    fn mutating_tool_dry_run_emits_no_fallback() {
        let pool = pool_with("FutureMutator", false);
        let res = ToolResult::ok(json!({ "path": "chapters/ch1.txt", "dry_run": true }));
        assert!(synthesize_fallback_effects(&pool, "FutureMutator", &json!({}), &res).is_empty());
    }

    #[test]
    fn mutating_tool_without_path_synthesizes_fs_tree_dirty() {
        let pool = pool_with("FutureBulkTool", false);
        let res = ToolResult::ok(json!({ "ok": true }));
        assert_eq!(
            synthesize_fallback_effects(&pool, "FutureBulkTool", &json!({}), &res),
            vec![WorkspaceEffect::FsTreeDirty]
        );
    }
}
