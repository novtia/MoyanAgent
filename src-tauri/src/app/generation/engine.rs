use std::collections::HashMap;
use std::sync::{Arc, MutexGuard};

use tauri::{AppHandle, Emitter};

use crate::ai::agent::core::context::{AbortHandle, AbortSignal};
use crate::ai::agent::exec::query::ToolEventCallback;
use crate::ai::agent::tools::{goal_complete::GoalCompleteTool, Tool};
use crate::ai::agent::{self, RunAgentParams, ToolPool};
use crate::ai::{chat, parameters, router};
use crate::data::{session, settings};
use crate::error::{AppError, AppResult};

use crate::app::history::append_role_state_history_tail;
use crate::app::project_rules;
use crate::app::state::AppState;

use super::goal::{
    build_goal_followup_prompt, build_goal_system_appendix, strip_goal_complete_tag, GoalCommand,
};
use super::params::{resolve_generation_definition, stage_display_name};
use super::streaming::StreamBlocks;

pub(crate) fn generation_abort_lock(
    state: &AppState,
) -> AppResult<MutexGuard<'_, HashMap<String, AbortHandle>>> {
    state
        .generation_abort
        .lock()
        .map_err(|_| AppError::Other("generation abort lock poisoned".into()))
}

/// A session's registered abort controller, released when this value drops.
///
/// The slot doubles as the "a generation is running" flag, so it must be
/// cleared on *every* exit path. Clearing it by hand at the end of the happy
/// path is not enough: any `?` in between would leave the session permanently
/// registered, and every later send would be rejected with "generation already
/// in progress" until the app restarts.
pub(crate) struct GenerationAbortGuard<'a> {
    state: &'a AppState,
    session_id: String,
    signal: AbortSignal,
}

impl GenerationAbortGuard<'_> {
    pub(crate) fn signal(&self) -> &AbortSignal {
        &self.signal
    }
}

impl Drop for GenerationAbortGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.generation_abort.lock() {
            guard.remove(&self.session_id);
        }
    }
}

/// Register a session-scoped abort controller. Repeated cancel clicks call
/// [`AbortHandle::abort`] on the stored handle until the returned guard drops.
pub(crate) fn register_generation_abort<'a>(
    state: &'a AppState,
    session_id: &str,
) -> AppResult<GenerationAbortGuard<'a>> {
    let (signal, handle) = AbortSignal::new();
    let mut guard = generation_abort_lock(state)?;
    if guard.contains_key(session_id) {
        return Err(AppError::Invalid(
            "generation already in progress for session".into(),
        ));
    }
    guard.insert(session_id.to_string(), handle);
    drop(guard);
    Ok(GenerationAbortGuard {
        state,
        session_id: session_id.to_string(),
        signal,
    })
}

/// Build the prompt handed to a downstream (N>1) agent flow stage. Wraps the
/// original user request together with the upstream stage's final output so
/// each stage refines the previous stage's result.
pub(crate) fn build_chain_stage_prompt(user_prompt: &str, prev_output: &str) -> String {
    format!(
        "You are a stage in an ordered agent pipeline. Continue the work by \
processing the previous agent's output.\n\n\
--- ORIGINAL USER REQUEST ---\n{user_prompt}\n\n\
--- PREVIOUS AGENT OUTPUT ---\n{prev_output}\n\n\
--- YOUR TASK ---\nProcess the previous agent's output according to your role \
and produce the refined result."
    )
}

/// Record an `agent_stage` marker block into the shared stream buffer so the
/// persisted assistant message keeps stage boundaries.
pub(crate) fn push_agent_stage_block(
    blocks: &StreamBlocks,
    agent_type: &str,
    name: &str,
    index: usize,
) {
    if let Ok(mut g) = blocks.lock() {
        g.push(serde_json::json!({
            "type": "agent_stage",
            "agent_type": agent_type,
            "name": name,
            "index": index,
        }));
    }
}

/// Emit a live `agent_stage` event so the UI can render the stage separator
/// while the chain streams.
pub(crate) fn emit_agent_stage(
    app: &AppHandle,
    session_id: &str,
    request_message_id: &str,
    agent_type: &str,
    name: &str,
    index: usize,
) {
    let _ = app.emit(
        "gen://stream",
        serde_json::json!({
            "session_id": session_id,
            "request_message_id": request_message_id,
            "stage": {
                "agent_type": agent_type,
                "name": name,
                "index": index,
            },
        }),
    );
}

/// Run an ordered agent flow chain for a single user turn.
///
/// Stage 0 receives the prepared `base_request` (full history + user prompt +
/// attachments). Each later stage gets a fresh request whose prompt wraps the
/// original user prompt plus the previous stage's final text (see
/// [`build_chain_stage_prompt`]), so the chain behaves like a streaming
/// pipeline (main -> state-machine -> fixer -> ...). All stages stream into the
/// same `stream_blocks`; an `agent_stage` marker is pushed and emitted before
/// each stage. Returns the merged response: the last stage's text/thinking/
/// usage plus images collected across every stage.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_agent_chain(
    state: &AppState,
    app: &AppHandle,
    session_id: &str,
    request_message_id: &str,
    chain: &[session::ChainNode],
    main_agent: &str,
    user_prompt: &str,
    base_request: chat::ChatRequest,
    provider: &settings::ModelProvider,
    model: &str,
    session_prompt: &str,
    params: &parameters::GenerationParameters,
    project_cwd: Option<std::path::PathBuf>,
    stream_blocks: &StreamBlocks,
    on_text_delta: chat::TextDeltaCallback,
    on_tool_event: ToolEventCallback,
) -> AppResult<chat::GenerateResponse> {
    // Later stages build a fresh request, so the model's window has to be
    // carried over explicitly or their agent loop runs without a budget.
    let context_window = base_request.context_window;
    let mut base_request = Some(base_request);
    let mut prev_text: Option<String> = None;
    let mut merged = chat::GenerateResponse::default();

    for (idx, node) in chain.iter().enumerate() {
        // The default main agent is referenced by a sentinel so it tracks the
        // session's `agent_type` (general-purpose / Plan) wherever it sits.
        let raw_type = node.agent_type.as_str();
        let is_main = raw_type == session::AGENT_CHAIN_MAIN;
        let agent_type: &str = if is_main { main_agent } else { raw_type };
        // Per-node config overrides apply only to this chain position.
        let overrides = node.effective_overrides();
        let name = if is_main {
            main_agent.to_string()
        } else {
            stage_display_name(state, agent_type)
        };
        push_agent_stage_block(stream_blocks, agent_type, &name, idx);
        emit_agent_stage(app, session_id, request_message_id, agent_type, &name, idx);

        let (request, stage_prompt) = if idx == 0 {
            let r = base_request.take().expect("stage 0 request present");
            let p = r.prompt.clone();
            (r, p)
        } else {
            let wrapped = build_chain_stage_prompt(user_prompt, prev_text.as_deref().unwrap_or(""));
            let mut r = router::build_chat_request(
                provider,
                model,
                wrapped.clone(),
                Vec::new(),
                session_prompt.to_string(),
                Vec::new(),
                params.clone(),
            )?;
            r.context_window = context_window;
            (r, wrapped)
        };

        // Side-effect-only stages (e.g. the `role-state` character state
        // machine) must not clobber the prose carried down the chain. Their
        // own reply is discarded; only token usage and images accumulate.
        let passthrough = resolve_generation_definition(state, agent_type)
            .map(|d| d.passthrough_output)
            .unwrap_or(false);

        // Passthrough stages keep their tool events (so RoleState updates
        // stream to the UI) but suppress their text deltas so the state
        // machine's terse reply never lands in the chat transcript.
        let stage_text_delta = if passthrough {
            None
        } else {
            Some(on_text_delta.clone())
        };

        let resp = run_cancellable_generation(
            state,
            session_id,
            agent_type,
            stage_prompt,
            request,
            stage_text_delta,
            Some(on_tool_event.clone()),
            project_cwd.clone(),
            overrides,
            Some(request_message_id),
        )
        .await?;

        merged.usage = resp.usage;
        merged.images.extend(resp.images);
        merged.videos.extend(resp.videos);
        if resp.response_id.is_some() {
            merged.response_id = resp.response_id;
        }
        if !passthrough {
            prev_text = resp.text.clone();
            merged.text = resp.text;
            merged.thinking_content = resp.thinking_content;
        }
    }

    Ok(merged)
}

pub(crate) async fn run_cancellable_generation(
    state: &AppState,
    session_id: &str,
    agent_type: &str,
    prompt: String,
    request: chat::ChatRequest,
    on_text_delta: Option<chat::TextDeltaCallback>,
    on_tool_event: Option<ToolEventCallback>,
    project_cwd: Option<std::path::PathBuf>,
    overrides: Option<&session::NodeOverrides>,
    correlation_id: Option<&str>,
) -> AppResult<chat::GenerateResponse> {
    let abort_guard = register_generation_abort(state, session_id)?;
    let abort_signal = abort_guard.signal().clone();
    let result = run_generation_with_signal(
        state,
        session_id,
        agent_type,
        prompt,
        request,
        on_text_delta,
        on_tool_event,
        project_cwd,
        overrides,
        correlation_id,
        abort_signal,
    )
    .await;
    drop(abort_guard);
    result
}

/// Extra per-run options threaded into [`run_generation_with_options`].
#[derive(Default, Clone)]
pub(crate) struct GenerationRunOptions {
    pub unlimited_turns: bool,
    pub extra_tools: Vec<Arc<dyn Tool>>,
    pub extra_system_prompt: Option<String>,
}

/// Record a `goal_iteration` marker block into the shared stream buffer so the
/// persisted assistant message keeps `/goal` iteration boundaries.
pub(crate) fn push_goal_iteration_block(
    blocks: &StreamBlocks,
    iteration: u32,
    max_iterations: Option<u32>,
) {
    if let Ok(mut g) = blocks.lock() {
        g.push(serde_json::json!({
            "type": "goal_iteration",
            "iteration": iteration,
            "max_iterations": max_iterations,
        }));
    }
}

/// Emit live `gen://stream` + `gen://status` events so the UI renders the
/// `/goal` iteration divider and updates the active progress indicator.
pub(crate) fn emit_goal_iteration(
    app: &AppHandle,
    session_id: &str,
    request_message_id: &str,
    iteration: u32,
    max_iterations: Option<u32>,
) {
    let _ = app.emit(
        "gen://stream",
        serde_json::json!({
            "session_id": session_id,
            "request_message_id": request_message_id,
            "goal_iteration": {
                "iteration": iteration,
                "max_iterations": max_iterations,
            },
        }),
    );
    let _ = app.emit(
        "gen://status",
        serde_json::json!({
            "phase": "goal_iterating",
            "session_id": session_id,
            "message_id": request_message_id,
            "iteration": iteration,
            "max_iterations": max_iterations,
        }),
    );
}

fn add_opt_usage(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.saturating_add(y)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

fn merge_token_usage(
    dst: &mut crate::ai::tokens::TokenUsage,
    src: &crate::ai::tokens::TokenUsage,
) {
    dst.prompt_tokens = add_opt_usage(dst.prompt_tokens, src.prompt_tokens);
    dst.completion_tokens = add_opt_usage(dst.completion_tokens, src.completion_tokens);
    dst.total_tokens = add_opt_usage(dst.total_tokens, src.total_tokens);
    dst.cache_read_tokens = add_opt_usage(dst.cache_read_tokens, src.cache_read_tokens);
    dst.cache_write_tokens = add_opt_usage(dst.cache_write_tokens, src.cache_write_tokens);
    if src.last_prompt_tokens.is_some() {
        dst.last_prompt_tokens = src.last_prompt_tokens;
    } else if src.prompt_tokens.is_some() {
        dst.last_prompt_tokens = src.prompt_tokens;
    }
}

fn scrub_goal_complete_tag_from_blocks(blocks: &StreamBlocks) {
    if let Ok(mut g) = blocks.lock() {
        for block in g.iter_mut().rev() {
            if block.get("type").and_then(|v| v.as_str()) == Some("text") {
                if let Some(content) = block.get("content").and_then(|v| v.as_str()) {
                    let (cleaned, found) = strip_goal_complete_tag(content);
                    if found {
                        if let Some(obj) = block.as_object_mut() {
                            obj.insert("content".into(), serde_json::Value::String(cleaned));
                        }
                        break;
                    }
                }
            }
        }
    }
}

/// Autonomous goal-driven iteration loop for `/goal [N] <objective>`.
///
/// Shares a single session abort controller across every iteration so clicking
/// Stop halts immediately at any point (mid-stream, mid-tool, or between
/// iterations). Each iteration runs with `unlimited_turns = true` and a fresh
/// `GoalComplete` tool injected into the worker pool.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_goal_loop(
    state: &AppState,
    app: &AppHandle,
    session_id: &str,
    request_message_id: &str,
    goal: &GoalCommand,
    agent_chain: Option<&[session::ChainNode]>,
    main_agent: &str,
    base_request: chat::ChatRequest,
    provider: &settings::ModelProvider,
    model: &str,
    session_prompt: &str,
    params: &parameters::GenerationParameters,
    project_cwd: Option<std::path::PathBuf>,
    stream_blocks: &StreamBlocks,
    on_text_delta: chat::TextDeltaCallback,
    on_tool_event: ToolEventCallback,
) -> AppResult<chat::GenerateResponse> {
    let abort_guard = register_generation_abort(state, session_id)?;
    let abort_signal = abort_guard.signal().clone();

    let context_window = base_request.context_window;
    let mut rolling_history = base_request.history.clone();
    let mut first_request = Some(base_request);
    let mut merged = chat::GenerateResponse::default();
    let mut iteration: u32 = 0;

    let result: AppResult<chat::GenerateResponse> = async {
        loop {
            if abort_signal.aborted() {
                return Err(AppError::Canceled);
            }
            iteration = iteration.saturating_add(1);
            push_goal_iteration_block(stream_blocks, iteration, goal.max_iterations);
            emit_goal_iteration(
                app,
                session_id,
                request_message_id,
                iteration,
                goal.max_iterations,
            );

            let goal_tool = GoalCompleteTool::new();
            let system_appendix = build_goal_system_appendix(goal.max_iterations, true);
            let run_opts = GenerationRunOptions {
                unlimited_turns: true,
                extra_tools: vec![Arc::new(goal_tool.clone())],
                extra_system_prompt: Some(system_appendix),
            };

            let (iter_request, iter_prompt) = if iteration == 1 {
                let mut req = first_request.take().expect("first goal request present");
                if req.prompt != super::nsfw::MODEL_PROMPT_VIA_INPUT_FILE {
                    req.prompt = goal.goal_prompt.clone();
                }
                let p = req.prompt.clone();
                (req, p)
            } else {
                let followup = build_goal_followup_prompt(
                    &goal.goal_prompt,
                    iteration,
                    goal.max_iterations,
                    true,
                );
                let mut req = router::build_chat_request(
                    provider,
                    model,
                    followup.clone(),
                    Vec::new(),
                    session_prompt.to_string(),
                    rolling_history.clone(),
                    params.clone(),
                )?;
                req.context_window = context_window;
                req.previous_response_id = None;
                (req, followup)
            };

            let mut resp = match agent_chain.filter(|c| !c.is_empty()) {
                Some(chain) => {
                    run_agent_chain_with_signal(
                        state,
                        app,
                        session_id,
                        request_message_id,
                        chain,
                        main_agent,
                        &iter_prompt,
                        iter_request,
                        provider,
                        model,
                        session_prompt,
                        params,
                        project_cwd.clone(),
                        stream_blocks,
                        on_text_delta.clone(),
                        on_tool_event.clone(),
                        abort_signal.clone(),
                        Some(&run_opts),
                    )
                    .await?
                }
                None => {
                    run_generation_with_options(
                        state,
                        session_id,
                        main_agent,
                        iter_prompt.clone(),
                        iter_request,
                        Some(on_text_delta.clone()),
                        Some(on_tool_event.clone()),
                        project_cwd.clone(),
                        None,
                        Some(request_message_id),
                        abort_signal.clone(),
                        run_opts,
                    )
                    .await?
                }
            };

            merge_token_usage(&mut merged.usage, &resp.usage);
            merged.images.extend(resp.images.drain(..));
            merged.videos.extend(resp.videos.drain(..));
            if resp.response_id.is_some() {
                merged.response_id = resp.response_id.clone();
            }

            let mut completed_by_tag = false;
            if let Some(ref raw_text) = resp.text {
                let (cleaned, found) = strip_goal_complete_tag(raw_text);
                if found {
                    completed_by_tag = true;
                    resp.text = Some(cleaned);
                    scrub_goal_complete_tag_from_blocks(stream_blocks);
                }
            }

            if resp.text.as_deref().is_some_and(|t| !t.trim().is_empty()) {
                merged.text = resp.text.clone();
            } else if goal_tool.is_completed() {
                if let Some(summary) = goal_tool.summary() {
                    if merged.text.as_deref().map(str::trim).unwrap_or("").is_empty() {
                        merged.text = Some(summary);
                    }
                }
            }
            if resp.thinking_content.is_some() {
                merged.thinking_content = resp.thinking_content.clone();
            }

            if goal_tool.is_completed() || completed_by_tag {
                break;
            }

            if let Some(max_iter) = goal.max_iterations {
                if iteration >= max_iter {
                    let cap_notice = format!(
                        "\n\n[已达到本次 `/goal` 设定的最大迭代次数上限（{max_iter} 轮），自动停止。]"
                    );
                    (on_text_delta)(chat::StreamDelta::text(cap_notice.clone()));
                    let next_text = match merged.text.take() {
                        Some(prev) if !prev.trim().is_empty() => format!("{prev}{cap_notice}"),
                        _ => cap_notice.trim().to_string(),
                    };
                    merged.text = Some(next_text);
                    break;
                }
            }

            // Carry this iteration's exchange into rolling history so the next
            // iteration builds directly on what was just produced.
            rolling_history.push(chat::HistoryTurn {
                role: "user".into(),
                text: Some(iter_prompt),
                images: Vec::new(),
                thinking_content: None,
                timeline: Vec::new(),
            });
            rolling_history.push(chat::HistoryTurn {
                role: "assistant".into(),
                text: resp
                    .text
                    .filter(|t| !t.trim().is_empty())
                    .or_else(|| Some("（本轮已完成工具操作，准备进入下一轮迭代）".into())),
                images: Vec::new(),
                thinking_content: None,
                timeline: Vec::new(),
            });
        }
        Ok(merged)
    }
    .await;

    drop(abort_guard);
    result
}

/// Run an ordered agent flow chain using a caller-owned `AbortSignal` and
/// optional [`GenerationRunOptions`] (used by [`run_goal_loop`]).
#[allow(clippy::too_many_arguments)]
async fn run_agent_chain_with_signal(
    state: &AppState,
    app: &AppHandle,
    session_id: &str,
    request_message_id: &str,
    chain: &[session::ChainNode],
    main_agent: &str,
    user_prompt: &str,
    base_request: chat::ChatRequest,
    provider: &settings::ModelProvider,
    model: &str,
    session_prompt: &str,
    params: &parameters::GenerationParameters,
    project_cwd: Option<std::path::PathBuf>,
    stream_blocks: &StreamBlocks,
    on_text_delta: chat::TextDeltaCallback,
    on_tool_event: ToolEventCallback,
    abort_signal: AbortSignal,
    options: Option<&GenerationRunOptions>,
) -> AppResult<chat::GenerateResponse> {
    let context_window = base_request.context_window;
    let mut base_request = Some(base_request);
    let mut prev_text: Option<String> = None;
    let mut merged = chat::GenerateResponse::default();

    for (idx, node) in chain.iter().enumerate() {
        let raw_type = node.agent_type.as_str();
        let is_main = raw_type == session::AGENT_CHAIN_MAIN;
        let agent_type: &str = if is_main { main_agent } else { raw_type };
        let overrides = node.effective_overrides();
        let name = if is_main {
            main_agent.to_string()
        } else {
            stage_display_name(state, agent_type)
        };
        push_agent_stage_block(stream_blocks, agent_type, &name, idx);
        emit_agent_stage(app, session_id, request_message_id, agent_type, &name, idx);

        let (request, stage_prompt) = if idx == 0 {
            let r = base_request.take().expect("stage 0 request present");
            let p = r.prompt.clone();
            (r, p)
        } else {
            let wrapped = build_chain_stage_prompt(user_prompt, prev_text.as_deref().unwrap_or(""));
            let mut r = router::build_chat_request(
                provider,
                model,
                wrapped.clone(),
                Vec::new(),
                session_prompt.to_string(),
                Vec::new(),
                params.clone(),
            )?;
            r.context_window = context_window;
            (r, wrapped)
        };

        let passthrough = resolve_generation_definition(state, agent_type)
            .map(|d| d.passthrough_output)
            .unwrap_or(false);
        let stage_text_delta = if passthrough {
            None
        } else {
            Some(on_text_delta.clone())
        };
        let stage_opts = match options {
            Some(opts) if !passthrough => opts.clone(),
            Some(opts) => GenerationRunOptions {
                unlimited_turns: opts.unlimited_turns,
                extra_tools: Vec::new(),
                extra_system_prompt: None,
            },
            None => GenerationRunOptions::default(),
        };

        let resp = run_generation_with_options(
            state,
            session_id,
            agent_type,
            stage_prompt,
            request,
            stage_text_delta,
            Some(on_tool_event.clone()),
            project_cwd.clone(),
            overrides,
            Some(request_message_id),
            abort_signal.clone(),
            stage_opts,
        )
        .await?;

        merge_token_usage(&mut merged.usage, &resp.usage);
        merged.images.extend(resp.images);
        merged.videos.extend(resp.videos);
        if resp.response_id.is_some() {
            merged.response_id = resp.response_id;
        }
        if !passthrough {
            prev_text = resp.text.clone();
            merged.text = resp.text;
            merged.thinking_content = resp.thinking_content;
        }
    }

    Ok(merged)
}

/// [`run_cancellable_generation`] minus the abort registration: the caller owns
/// the slot and passes the signal in, so one signal can cover several session
/// ids (the summary command shares it between the parent and its child).
pub(crate) async fn run_generation_with_signal(
    state: &AppState,
    session_id: &str,
    agent_type: &str,
    prompt: String,
    request: chat::ChatRequest,
    on_text_delta: Option<chat::TextDeltaCallback>,
    on_tool_event: Option<ToolEventCallback>,
    project_cwd: Option<std::path::PathBuf>,
    overrides: Option<&session::NodeOverrides>,
    correlation_id: Option<&str>,
    abort_signal: AbortSignal,
) -> AppResult<chat::GenerateResponse> {
    run_generation_with_options(
        state,
        session_id,
        agent_type,
        prompt,
        request,
        on_text_delta,
        on_tool_event,
        project_cwd,
        overrides,
        correlation_id,
        abort_signal,
        GenerationRunOptions::default(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_generation_with_options(
    state: &AppState,
    session_id: &str,
    agent_type: &str,
    prompt: String,
    mut request: chat::ChatRequest,
    on_text_delta: Option<chat::TextDeltaCallback>,
    on_tool_event: Option<ToolEventCallback>,
    project_cwd: Option<std::path::PathBuf>,
    overrides: Option<&session::NodeOverrides>,
    correlation_id: Option<&str>,
    abort_signal: AbortSignal,
    options: GenerationRunOptions,
) -> AppResult<chat::GenerateResponse> {
    // Drain any pending task-notifications addressed to the main loop and
    // append them to the chat history as hidden user-meta turns. This
    // mirrors how `query.ts` injects `<task-notification>` at turn
    // boundaries so the model sees background results on the *next* call.
    let drained = state.notifications.drain_for_main();
    if !drained.is_empty() {
        crate::ai::agent::exec::engine::inject_attachments_into_history(&mut request, &drained);
    }

    let mut definition = resolve_generation_definition(state, agent_type)?;

    // Apply this chain node's per-node overrides on top of the resolved
    // definition. The global built-in / custom agent stays untouched; only this
    // run sees the overridden prompt / model / tools.
    if let Some(ov) = overrides {
        if let Some(sp) = &ov.system_prompt {
            definition.system_prompt = sp.clone();
        }
        if let Some(m) = &ov.model {
            let trimmed = m.trim();
            definition.model = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
        }
        if let Some(tools) = &ov.tools {
            // Per-node override tool semantics:
            //   ["*"]   → all (non-denied) tools — only when the base definition
            //             already allows `*`. Whitelist agents (e.g. main `chat`)
            //             must not be expandable via a stale `["*"]` override.
            //   [names] → exactly those tools, intersected with the base allow
            //             list when the base is not `*`.
            //   []      → NO tools (empty allow-list; the agent runs with zero
            //             tools). This lets a node — including the main agent —
            //             be configured for pure generation without tool access.
            let base_wildcard = definition.tools.iter().any(|t| t == "*");
            if tools.iter().any(|t| t == "*") {
                if !base_wildcard {
                    // Keep the definition's whitelist (no expansion).
                } else {
                    definition.tools = tools.clone();
                }
            } else if base_wildcard {
                definition.tools = tools.clone();
            } else {
                let allow: std::collections::HashSet<&str> =
                    definition.tools.iter().map(|s| s.as_str()).collect();
                definition.tools = tools
                    .iter()
                    .filter(|t| allow.contains(t.as_str()))
                    .cloned()
                    .collect();
            }
        }
    }

    // Enabled `.moyan/*.md` files land as the first hidden user turn:
    // every file is concatenated into that message's single `text`.
    project_rules::prepend_project_rules(&mut request.history, project_cwd.as_deref());

    // Append the structured role board after the transcript. The dedicated
    // `role-state` sub-agent reads prose + calls `RoleState` get instead.
    if agent_type != crate::ai::agent::config::builtin::AGENT_ROLE_STATE {
        append_role_state_history_tail(state, session_id, &mut request.history)?;
    }

    // Record injected context blocks (project rules, context summary, role board)
    // in the session trace so the trace panel shows what was actually fed in.
    {
        let ctx = crate::ai::token_log::LogContext {
            session_id: Some(session_id.to_string()),
            correlation_id: correlation_id.map(str::to_string),
            agent_id: None,
            agent_type: Some(agent_type.to_string()),
        };
        for turn in &request.history {
            let Some(text) = turn.text.as_deref() else {
                continue;
            };
            if text.contains("(project-rules):") {
                state.session_logger.log_context(
                    &ctx,
                    "project_rules",
                    "项目规则 (.moyan)",
                    text,
                );
            } else if text.starts_with("<role-state>") {
                state.session_logger.log_context(
                    &ctx,
                    "role_state",
                    "角色状态板",
                    text,
                );
            } else if let Some(start) = text.find("<context-summary>") {
                if let Some(end) = text[start..].find("</context-summary>") {
                    let summary_block = &text[start..start + end + "</context-summary>".len()];
                    state.session_logger.log_context(
                        &ctx,
                        "context_summary",
                        "上下文摘要",
                        summary_block,
                    );
                }
            }
        }
        for directive in &request.mid_system_directives {
            let (kind_key, label) = match &directive.kind {
                crate::ai::agent::core::directive::DirectiveKind::DynamicContext { .. } => {
                    ("dynamic_context", "动态上下文")
                }
                crate::ai::agent::core::directive::DirectiveKind::LazySkill { name, .. } => {
                    ("lazy_skill", name.as_str())
                }
                crate::ai::agent::core::directive::DirectiveKind::PhaseTransition { .. } => {
                    ("phase_transition", "阶段切换指令")
                }
                crate::ai::agent::core::directive::DirectiveKind::PersonaHandoff { name, .. } => {
                    ("persona_handoff", name.as_str())
                }
                crate::ai::agent::core::directive::DirectiveKind::LoopCorrection { .. } => {
                    ("loop_correction", "防死循环纠偏")
                }
                crate::ai::agent::core::directive::DirectiveKind::PermissionUpdate { .. } => {
                    ("permission_update", "权限变更指令")
                }
                crate::ai::agent::core::directive::DirectiveKind::AntiDriftRefresh { .. } => {
                    ("anti_drift_refresh", "防指令漂移加固")
                }
                crate::ai::agent::core::directive::DirectiveKind::PreferenceChange { .. } => {
                    ("preference_change", "运行时偏好热切换")
                }
            };
            state
                .session_logger
                .log_context(&ctx, kind_key, label, &directive.content);
        }
    }

    // Merge per-session system instructions into the definition body so
    // `compose_system_prompt` sees one cohesive instruction block.
    let session_sys = std::mem::take(&mut request.system_prompt);
    let session_sys = session_sys.trim();
    if !session_sys.is_empty() {
        let base = definition.system_prompt.trim();
        definition.system_prompt = if base.is_empty() {
            session_sys.to_string()
        } else {
            format!("{base}\n\n---\n\n{session_sys}")
        };
    }
    if let Some(extra_sys) = options
        .extra_system_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let base = definition.system_prompt.trim();
        definition.system_prompt = if base.is_empty() {
            extra_sys.to_string()
        } else {
            format!("{base}\n\n---\n\n{extra_sys}")
        };
    }

    let worker = ToolPool::new();
    for (_, tool) in state
        .tools
        .filter_for_agent(&definition.tools, &definition.disallowed_tools)
    {
        worker.register_arc(tool);
    }
    if request
        .prompt
        .contains(super::nsfw::MODEL_PROMPT_VIA_INPUT_FILE)
    {
        worker.register_arc(Arc::new(
            crate::ai::agent::tools::read_user_input::ReadUserInputTool::new(
                state.input_root.clone(),
            ),
        ));
    }
    for extra_tool in options.extra_tools {
        worker.register_arc(extra_tool);
    }
    worker.share_todo_list_from(state.tools.as_ref());
    let worker_tools = Arc::new(worker);

    let query_engine = state.query_engine.clone();
    let task_store = state.task_store.clone();
    let (role_state_scope_id, phase_permission_override) = {
        let conn = state.conn()?;
        let scope = crate::data::role_state::resolve_role_state_scope(&conn, session_id)?;
        let perm = session::get(&conn, session_id)
            .ok()
            .and_then(|s| s.runtime_state.workflow_phase)
            .map(|phase| phase.permission_mode());
        (scope, perm)
    };

    // Awaited directly rather than raced against the abort signal. The run
    // already holds that signal and unwinds on it at every await point, so a
    // second race here would only ever finish *first* — dropping the run
    // mid-turn, which skips the bookkeeping it does on the way out (persisting
    // what was already streamed, recording token usage, closing task rows) and
    // leaves the UI holding a half-finished block nothing will ever complete.
    let run = agent::run_agent(RunAgentParams {
        definition,
        prompt,
        run_mode: agent::AgentRunMode::Foreground,
        chat_request: request,
        tools: worker_tools,
        task_store,
        engine: query_engine,
        initial_attachments: Vec::new(),
        permission_override: phase_permission_override,
        parent_system_prompt: None,
        on_text_delta,
        on_tool_event,
        query_source: Some(agent::QuerySource::ReplMainThread),
        project_cwd,
        abort_signal: Some(abort_signal),
        session_id: Some(session_id.to_string()),
        role_state_scope_id: Some(role_state_scope_id),
        correlation_id: correlation_id.map(str::to_string),
        rollback_session_id: None,
        rollback_request_id: None,
        token_stats: Some(state.token_stats.clone()),
        session_logger: Some(state.session_logger.clone()),
        unlimited_turns: options.unlimited_turns,
    })
    .await;

    // An upstream that rejected a request for length told us the model's real
    // window on the way out. Record it against the session so the next turn
    // enforces the right limit instead of rediscovering it the same way — this
    // is the only channel through which a model missing from the local catalog
    // ever learns how big it is.
    let observed = match run.as_ref() {
        Ok(r) => r.observed_context_window,
        Err(e) => {
            crate::error::error_context_overflow_report(e).and_then(|report| report.context_window)
        }
    };
    if let Some(window) = observed.filter(|w| *w > 0) {
        if let Ok(conn) = state.conn() {
            let _ = crate::data::session::set_context_window(&conn, session_id, window);
        }
    }

    let run = run?;
    Ok(chat::GenerateResponse {
        images: run.images,
        videos: run.videos,
        text: run.final_text,
        thinking_content: run.thinking_content,
        usage: run.usage,
        tool_calls: Vec::new(),
        response_id: run.response_id,
    })
}
