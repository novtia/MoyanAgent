use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::ai::agent::RoleStateStore;
use crate::ai::{chat, parameters, router, session_log, token_log};
use crate::data::{db, session, settings};
use crate::error::{AppError, AppResult};
use crate::media::images;

use crate::app::dto::{decorate_message, MessageAbs};
use crate::app::history::{build_history, concat_block_text};
use crate::app::messages::reload_message;
use crate::app::reader_paths::session_project_cwd;
use crate::app::state::AppState;

use super::engine::{
    generation_abort_lock, run_agent_chain, run_cancellable_generation, run_goal_loop,
};
use super::goal;
use super::nsfw;
use super::params::{effective_agent_chain, resolve_session_generation};
use super::streaming::{
    new_stream_blocks, persist_streamed_assistant_snapshot, snapshot_stream_blocks,
    stream_text_callback, tool_event_callback,
};
use super::title;

fn make_batch_status_emitter(
    app: AppHandle,
    session_id: String,
    message_id: String,
) -> crate::ai::providers::vertex_batch::StatusEmitter {
    Arc::new(move |snap| {
        let phase = match snap.state.as_str() {
            "JOB_STATE_RUNNING" => "batch_running",
            "JOB_STATE_SUCCEEDED" => "request",
            _ => "batch_queued",
        };
        let _ = app.emit(
            "gen://status",
            serde_json::json!({
                "phase": phase,
                "session_id": &session_id,
                "message_id": &message_id,
                "elapsed_secs": snap.elapsed_secs,
                "job_name": &snap.job_name,
            }),
        );
    })
}

#[tauri::command]
pub fn cancel_generation(
    state: tauri::State<Arc<AppState>>,
    session_id: String,
) -> Result<(), AppError> {
    let guard = generation_abort_lock(&state)?;
    if let Some(handle) = guard.get(&session_id) {
        handle.abort();
    }
    Ok(())
}

/// Attach Volcengine Session-cache chain tip to the outgoing request, or clear
/// it when thinking settings no longer match the chain that created the tip.
fn apply_session_response_cache(
    conn: &db::DbConn,
    session_id: &str,
    session_config: &session::Session,
    chat_request: &mut chat::ChatRequest,
) -> AppResult<()> {
    if !chat_request.context_cache_enabled {
        return Ok(());
    }
    let thinking_key = parameters::thinking_cache_key(&chat_request.parameters);
    if session_config
        .cache_thinking_key
        .as_deref()
        .map(|k| k != thinking_key.as_str())
        .unwrap_or(false)
    {
        let _ = session::clear_response_cache(conn, session_id);
        chat_request.previous_response_id = None;
        return Ok(());
    }
    chat_request.previous_response_id = session_config
        .last_response_id
        .as_ref()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Ok(())
}

fn persist_session_response_cache(
    conn: &db::DbConn,
    session_id: &str,
    chat_cache_enabled: bool,
    params: &parameters::GenerationParameters,
    response_id: Option<&str>,
) {
    if !chat_cache_enabled {
        return;
    }
    let thinking_key = parameters::thinking_cache_key(params);
    let id = response_id.map(str::trim).filter(|s| !s.is_empty());
    let _ = session::set_response_cache(conn, session_id, id, Some(thinking_key.as_str()));
}

#[derive(Debug, Deserialize)]
pub(crate) struct GenerateReq {
    pub(crate) session_id: String,
    pub(crate) prompt: String,
    pub(crate) attachment_ids: Vec<String>,
    pub(crate) aspect_ratio: String,
    pub(crate) image_size: String,
    #[serde(default)]
    pub(crate) video_mode: Option<String>,
    #[serde(default)]
    pub(crate) video_duration: Option<i64>,
    #[serde(default)]
    pub(crate) video_resolution: Option<String>,
    #[serde(default)]
    pub(crate) generate_audio: Option<bool>,
    #[serde(default)]
    pub(crate) watermark: Option<bool>,
    #[serde(default)]
    pub(crate) camera_fixed: Option<bool>,
    #[serde(default)]
    pub(crate) seed: Option<i64>,
    #[serde(default)]
    pub(crate) reader_focus: Option<crate::ai::agent::core::directive::ReaderFocusContext>,
}

pub(crate) fn video_attachment_role(mode: &str, mime: &str, index: usize) -> Option<String> {
    if mime.starts_with("audio/") {
        return Some("reference_audio".into());
    }
    if mime.starts_with("video/") {
        return Some("reference_video".into());
    }
    if !mime.starts_with("image/") {
        return None;
    }
    match mode {
        "first_frame" => Some("first_frame".into()),
        "first_last" if index == 0 => Some("first_frame".into()),
        "first_last" => Some("last_frame".into()),
        "reference" => Some("reference_image".into()),
        _ => None,
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct GenerateResult {
    pub(crate) user_message: MessageAbs,
    pub(crate) assistant_message: MessageAbs,
}

/// Dedupe multimodal duplicates, persist assistant row + output images, return API DTO.
#[allow(clippy::too_many_arguments)]
pub(crate) fn finalize_generate_assistant_message(
    app: &AppHandle,
    conn: &db::DbConn,
    session_id: &str,
    user_message_id: &str,
    params: &parameters::GenerationParameters,
    mut resp: chat::GenerateResponse,
    mut blocks: Vec<serde_json::Value>,
    role_states: &RoleStateStore,
    token_stats: &token_log::TokenStatsRecorder,
    session_logger: &session_log::SessionLogger,
    agent_type: &str,
    model: &str,
    provider: &str,
) -> AppResult<GenerateResult> {
    use crate::ai::stream_split::strip_leaked_host_tool_log;

    resp.images = chat::dedupe_image_results(resp.images);
    resp.videos = chat::dedupe_media_results(resp.videos);

    // Belt-and-suspenders: scrub any leaked host tool-log lines out of the
    // persisted text blocks and the final reply before they ever hit the DB.
    for b in &mut blocks {
        if b.get("type").and_then(|v| v.as_str()) == Some("text") {
            if let Some(t) = b.get("content").and_then(|c| c.as_str()) {
                let cleaned = strip_leaked_host_tool_log(t);
                if let Some(obj) = b.as_object_mut() {
                    obj.insert("content".into(), serde_json::Value::String(cleaned));
                }
            }
        }
    }
    if let Some(t) = resp.text.as_deref() {
        resp.text = Some(strip_leaked_host_tool_log(t));
    }

    let block_text = concat_block_text(&blocks, "text");
    let block_thinking = concat_block_text(&blocks, "thinking");
    // Multi-turn tool loops (esp. AskUser) leave `resp.text` as only the last
    // provider beat while `blocks` hold the full interleaved transcript. Prefer
    // the longer streamed transcript so chat history keeps earlier prose.
    let prefer_blocks = !block_text.trim().is_empty()
        && block_text.trim().len() >= resp.text.as_ref().map(|s| s.trim().len()).unwrap_or(0);
    if prefer_blocks
        || resp
            .text
            .as_ref()
            .map(|s| s.trim().is_empty())
            .unwrap_or(true)
    {
        if !block_text.trim().is_empty() {
            resp.text = Some(block_text.trim().to_string());
        }
    }
    if resp
        .thinking_content
        .as_ref()
        .map(|s| s.trim().is_empty())
        .unwrap_or(true)
        && !block_thinking.trim().is_empty()
    {
        resp.thinking_content = Some(block_thinking.trim().to_string());
    } else if block_thinking.len() > resp.thinking_content.as_ref().map(|s| s.len()).unwrap_or(0) {
        resp.thinking_content = Some(block_thinking.trim().to_string());
    }
    let mut assistant_params =
        params.to_assistant_message_params(&resp.usage, resp.thinking_content.as_deref());
    if !resp.videos.is_empty() {
        let metadata = resp
            .videos
            .iter()
            .map(|video| {
                serde_json::json!({
                    "mime": video.mime,
                    "width": video.width,
                    "height": video.height,
                    "duration": video.duration,
                })
            })
            .collect::<Vec<_>>();
        if let Some(obj) = assistant_params.as_object_mut() {
            obj.insert("videos".into(), serde_json::Value::Array(metadata));
        }
    }
    if !blocks.is_empty() {
        // Persist the structured timeline alongside blocks so future turns
        // replay tool history in native call/response form instead of a
        // leak-prone plain-text transcript.
        let timeline = crate::ai::block_timeline::restore_timeline_from_blocks(&blocks);
        if let Some(obj) = assistant_params.as_object_mut() {
            if !timeline.is_empty() {
                if let Ok(tv) = serde_json::to_value(&timeline) {
                    obj.insert("timeline".into(), tv);
                }
            }
            obj.insert("blocks".into(), serde_json::Value::Array(blocks));
        }
    }
    let assistant_params_json = assistant_params.to_string();
    let assistant = session::insert_message(
        conn,
        session_id,
        "assistant",
        resp.text.as_deref(),
        Some(assistant_params_json.as_str()),
    )?;
    for (i, img) in resp.images.iter().enumerate() {
        images::write_output_image(
            app,
            conn,
            session_id,
            &assistant.id,
            &img.bytes,
            &img.mime,
            i as i64,
        )?;
    }
    let video_offset = resp.images.len() as i64;
    for (i, video) in resp.videos.iter().enumerate() {
        images::write_output_video(
            app,
            conn,
            session_id,
            &assistant.id,
            &video.bytes,
            &video.mime,
            video.width,
            video.height,
            video_offset + i as i64,
        )?;
    }
    // Snapshot the character state board against this assistant message so it
    // can be re-hydrated on session open and rolled back on delete/regenerate.
    let scope_id = crate::data::role_state::resolve_role_state_scope(conn, session_id)?;
    let roles = role_states.snapshot(&scope_id);
    if !roles.is_empty() {
        let _ = crate::data::role_state::save_snapshot(
            conn,
            &scope_id,
            session_id,
            &assistant.id,
            &roles,
        );
    }

    // Bind the file mutations this turn already recorded to the message that
    // produced them, so they roll back when it is deleted / regenerated.
    if let Err(e) =
        crate::data::file_snapshot::bind_message(conn, session_id, user_message_id, &assistant.id)
    {
        eprintln!("finalize_generate: file snapshot bind failed for session {session_id}: {e}");
    }
    if let Err(e) =
        crate::data::pending_diff::bind_message(conn, session_id, user_message_id, &assistant.id)
    {
        eprintln!("finalize_generate: bind_message failed for session {session_id}: {e}");
    }

    let summary_ctx = token_log::LogContext {
        session_id: Some(session_id.to_string()),
        correlation_id: Some(user_message_id.to_string()),
        agent_id: None,
        agent_type: Some(agent_type.to_string()),
    };
    token_stats.log_turn_summary(token_log::TurnSummaryLog {
        ctx: summary_ctx.clone(),
        message_id: assistant.id.clone(),
        model: model.to_string(),
        provider: provider.to_string(),
        usage: resp.usage.clone(),
    });
    session_logger.log_turn_summary(&summary_ctx, &assistant.id, model, provider, &resp.usage);

    let user_full = reload_message(conn, user_message_id)?;
    let assistant_full = reload_message(conn, &assistant.id)?;
    session::recompute_context_window_used(conn, session_id)?;
    Ok(GenerateResult {
        user_message: decorate_message(app, user_full),
        assistant_message: decorate_message(app, assistant_full),
    })
}

#[tauri::command]
pub async fn generate_image(
    state: tauri::State<'_, Arc<AppState>>,
    app: AppHandle,
    req: GenerateReq,
) -> Result<GenerateResult, AppError> {
    let nsfw_cmd = nsfw::parse_nsfw_command(&req.prompt);
    match &nsfw_cmd {
        nsfw::NsfwCommand::EnableOnly => {
            let conn = state.conn()?;
            let session_config = session::get(&conn, &req.session_id)?;
            if !session_config.llm_params.nsfw_input_mode {
                let mut next = session_config.llm_params.clone();
                next.nsfw_input_mode = true;
                let _ = session::update_config(
                    &conn,
                    &req.session_id,
                    &session_config.system_prompt,
                    session_config.history_turns,
                    &next,
                );
            }
            let user_msg =
                session::insert_message(&conn, &req.session_id, "user", Some(&req.prompt), None)?;
            let assistant_msg = session::insert_message(
                &conn,
                &req.session_id,
                "assistant",
                Some(nsfw::REPLY_ENABLED),
                None,
            )?;
            let user_full = reload_message(&conn, &user_msg.id)?;
            let assistant_full = reload_message(&conn, &assistant_msg.id)?;
            return Ok(GenerateResult {
                user_message: decorate_message(&app, user_full),
                assistant_message: decorate_message(&app, assistant_full),
            });
        }
        nsfw::NsfwCommand::DisableOnly => {
            let conn = state.conn()?;
            let session_config = session::get(&conn, &req.session_id)?;
            if session_config.llm_params.nsfw_input_mode {
                let mut next = session_config.llm_params.clone();
                next.nsfw_input_mode = false;
                let _ = session::update_config(
                    &conn,
                    &req.session_id,
                    &session_config.system_prompt,
                    session_config.history_turns,
                    &next,
                );
            }
            let user_msg =
                session::insert_message(&conn, &req.session_id, "user", Some(&req.prompt), None)?;
            let assistant_msg = session::insert_message(
                &conn,
                &req.session_id,
                "assistant",
                Some(nsfw::REPLY_DISABLED),
                None,
            )?;
            let user_full = reload_message(&conn, &user_msg.id)?;
            let assistant_full = reload_message(&conn, &assistant_msg.id)?;
            return Ok(GenerateResult {
                user_message: decorate_message(&app, user_full),
                assistant_message: decorate_message(&app, assistant_full),
            });
        }
        nsfw::NsfwCommand::EnableWithContent(_) | nsfw::NsfwCommand::None => {}
    }

    let nsfw_inline_content: Option<String> = match nsfw_cmd {
        nsfw::NsfwCommand::EnableWithContent(content) => Some(content),
        _ => None,
    };
    let raw_content_for_parsing = nsfw_inline_content
        .as_deref()
        .unwrap_or(req.prompt.as_str());
    let goal_command = goal::parse_goal_command(raw_content_for_parsing)?;
    let effective_prompt = goal_command
        .as_ref()
        .map(|g| g.goal_prompt.as_str())
        .unwrap_or(raw_content_for_parsing);

    // 1) gather settings + attachment bytes + history synchronously
    let (
        chat_request,
        params,
        attachment_image_ids,
        generation_agent,
        project_cwd,
        agent_chain,
        settings_snapshot,
        session_prompt,
        resolved_provider,
        resolved_model,
        via_input_file,
        prompt_for_model,
    ) = {
        let conn = state.conn()?;
        let s = settings::read(&conn)?;
        let mut session_config = session::get(&conn, &req.session_id)?;
        if nsfw_inline_content.is_some() && !session_config.llm_params.nsfw_input_mode {
            let mut next = session_config.llm_params.clone();
            next.nsfw_input_mode = true;
            if session::update_config(
                &conn,
                &req.session_id,
                &session_config.system_prompt,
                session_config.history_turns,
                &next,
            )
            .is_ok()
            {
                session_config.llm_params.nsfw_input_mode = true;
            }
        }
        let generation_agent = session::session_generation_agent(&session_config);
        let agent_chain = effective_agent_chain(&conn, &session_config);
        let project_cwd = session_project_cwd(&conn, &req.session_id);
        // Unified parameter source: model + provider + prompt + sampling +
        // thinking all come from the session (falling back to the global
        // default only for uninitialised sessions).
        let resolved = resolve_session_generation(&conn, &s, &session_config)?;
        let session_prompt = resolved.system_prompt.clone();
        let history_turns = resolved.history_turns;
        let model_params = resolved.llm_params.clone();
        let mut atts: Vec<chat::AttachmentBytes> = Vec::new();
        let mut ids: Vec<String> = Vec::new();
        for (index, id) in req.attachment_ids.iter().enumerate() {
            let img = session::get_image(&conn, id)?;
            let bytes = if img.source_url.is_some() {
                Vec::new()
            } else {
                images::read_image_bytes(&app, &img)?
            };
            let media_role = req
                .video_mode
                .as_deref()
                .and_then(|mode| video_attachment_role(mode, &img.mime, index))
                .or_else(|| img.media_role.clone());
            session::set_image_media_role(&conn, &img.id, media_role.as_deref())?;
            atts.push(chat::AttachmentBytes {
                bytes,
                mime: img.mime.clone(),
                media_role,
                source_url: img.source_url.clone(),
            });
            ids.push(img.id.clone());
        }
        let mut params = parameters::factory().build(
            req.aspect_ratio.clone(),
            req.image_size.clone(),
            model_params,
        );
        if let Some(mode) = req.video_mode.as_ref() {
            params = params.with_video(
                mode.clone(),
                req.video_duration.unwrap_or(5),
                req.video_resolution
                    .clone()
                    .unwrap_or_else(|| "720p".into()),
                req.generate_audio.unwrap_or(true),
                req.watermark.unwrap_or(false),
                req.camera_fixed,
                req.seed,
            );
        }
        let hist = build_history(
            &app,
            &conn,
            &req.session_id,
            None,
            history_turns.max(0) as usize,
        )?;
        let via_input_file =
            (nsfw_inline_content.is_some() || session_config.llm_params.nsfw_input_mode)
                && !effective_prompt.trim().is_empty();
        let prompt_for_model = if via_input_file {
            crate::ai::agent::tools::read_user_input::write_user_input_for_session(
                project_cwd.as_deref(),
                &state.input_root,
                &req.session_id,
                effective_prompt,
            )?;
            nsfw::MODEL_PROMPT_VIA_INPUT_FILE.to_string()
        } else {
            effective_prompt.to_string()
        };
        let mut chat_request = router::build_chat_request(
            &resolved.provider,
            &resolved.model,
            prompt_for_model.clone(),
            atts,
            session_prompt.clone(),
            hist,
            params.clone(),
        )?;
        chat_request.context_window = Some(resolved.context_window);
        apply_session_response_cache(&conn, &req.session_id, &session_config, &mut chat_request)?;
        assemble_turn_mid_system_directives(
            &app,
            &conn,
            &state,
            &session_config,
            &s,
            &session_prompt,
            effective_prompt,
            req.reader_focus.as_ref(),
            &mut chat_request,
        );
        (
            chat_request,
            params,
            ids,
            generation_agent,
            project_cwd,
            agent_chain,
            s,
            session_prompt,
            resolved.provider,
            resolved.model,
            via_input_file,
            prompt_for_model,
        )
    };
    let mut params_val = params.to_message_params_json();
    if via_input_file {
        if let Some(obj) = params_val.as_object_mut() {
            obj.insert("viaInputFile".into(), serde_json::Value::Bool(true));
            if let Some(ref inline) = nsfw_inline_content {
                obj.insert(
                    "inputFileContent".into(),
                    serde_json::Value::String(inline.clone()),
                );
            }
        }
    }
    let params_json = params_val.to_string();
    let is_video_generation = chat_request.provider.sdk == crate::ai::providers::ARK_VIDEO_SDK;
    let chat_request_cache_enabled = chat_request.context_cache_enabled;

    // 2) insert user message + bind input attachments
    let user_msg = {
        let conn = state.conn()?;
        let m = session::insert_message(
            &conn,
            &req.session_id,
            "user",
            Some(req.prompt.as_str()),
            Some(params_json.as_str()),
        )?;
        session::bind_images_to_message(&conn, &m.id, &attachment_image_ids)?;
        m
    };

    // Session content log: snapshot the effective settings + the user turn
    // at the start of every generation, for debugging.
    {
        let log_ctx = token_log::LogContext {
            session_id: Some(req.session_id.clone()),
            correlation_id: Some(user_msg.id.clone()),
            agent_id: None,
            agent_type: Some(generation_agent.to_string()),
        };
        state.session_logger.log_settings(
            &log_ctx,
            session_log::SessionSettingsSnapshot {
                system_prompt: session_prompt.clone(),
                model: chat_request.model.clone(),
                provider: chat_request.provider.id.clone(),
                agent_type: generation_agent.to_string(),
                agent_chain: serde_json::to_value(&agent_chain).unwrap_or(serde_json::Value::Null),
                generation_params: serde_json::from_str::<serde_json::Value>(&params_json)
                    .unwrap_or(serde_json::Value::Null),
                thinking_enabled: params.model.thinking_enabled,
                thinking_effort: params.model.resolved_thinking_effort(),
                regenerate: false,
            },
        );
        let attachments = attachment_image_ids
            .iter()
            .map(|id| serde_json::json!({ "image_id": id }))
            .collect();
        state
            .session_logger
            .log_user_message(&log_ctx, &prompt_for_model, attachments);
    }

    // ensure session title reflects first prompt
    {
        let conn = state.conn()?;
        if title::session_title_is_default(&conn, &req.session_id)? {
            // Never feed the raw message to the title model or the fallback:
            // it may open with a serialized `@"C:\\…\\大纲.md"` file mention,
            // and that path is what ended up as the session title.
            let title_source = title::title_source_text(raw_content_for_parsing);
            match settings::quick_model_target(&settings_snapshot) {
                Some((provider, model_id)) => {
                    // Generate a concise title with the configured quick model
                    // off the request path so it never delays the first token.
                    let provider_cfg = chat::ProviderConfig {
                        id: provider.id.clone(),
                        name: provider.name.clone(),
                        sdk: crate::ai::providers::normalize_sdk(&provider.sdk),
                        endpoint: provider.endpoint.clone(),
                        api_key: provider.api_key.clone(),
                        context_cache_enabled: false,
                        safety_threshold: provider.vertex_safety_threshold(),
                        paygo: provider.vertex_paygo(),
                        batch_mode: provider.vertex_batch_mode(),
                        batch_gcs_bucket: provider.batch_gcs_bucket.trim().to_string(),
                    };
                    tokio::spawn(title::generate_title_with_quick_model(
                        app.clone(),
                        state.inner().clone(),
                        req.session_id.clone(),
                        title_source,
                        provider_cfg,
                        model_id,
                        title::title_system_prompt(&settings_snapshot),
                    ));
                }
                None => {
                    title::apply_fallback_title(&conn, &req.session_id, &title_source)?;
                }
            }
        }
    }

    let _ = app.emit(
        "gen://status",
        serde_json::json!({
            "phase": "request",
            "session_id": &req.session_id,
            "message_id": &user_msg.id,
        }),
    );
    if is_video_generation {
        let _ = app.emit(
            "gen://status",
            serde_json::json!({
                "phase": "polling",
                "session_id": &req.session_id,
                "message_id": &user_msg.id,
            }),
        );
    } else if chat_request.provider.batch_mode {
        let _ = app.emit(
            "gen://status",
            serde_json::json!({
                "phase": "batch_queued",
                "session_id": &req.session_id,
                "message_id": &user_msg.id,
            }),
        );
    }

    // 3) call the unified chat router
    let stream_blocks = new_stream_blocks();
    let on_text_delta = stream_text_callback(
        app.clone(),
        req.session_id.clone(),
        user_msg.id.clone(),
        stream_blocks.clone(),
    );
    let on_tool_event = tool_event_callback(
        app.clone(),
        req.session_id.clone(),
        user_msg.id.clone(),
        stream_blocks.clone(),
    );
    let log_model = chat_request.model.clone();
    let log_provider = chat_request.provider.id.clone();
    let batch_emitter = make_batch_status_emitter(
        app.clone(),
        req.session_id.clone(),
        user_msg.id.clone(),
    );
    let result = crate::ai::providers::vertex_batch::with_status_emitter(batch_emitter, async {
        if let Some(goal_cmd) = goal_command.as_ref().filter(|_| !is_video_generation) {
            run_goal_loop(
                &state,
                &app,
                &req.session_id,
                &user_msg.id,
                goal_cmd,
                agent_chain.as_deref(),
                generation_agent,
                chat_request,
                &resolved_provider,
                &resolved_model,
                &session_prompt,
                &params,
                project_cwd,
                &stream_blocks,
                on_text_delta,
                on_tool_event,
            )
            .await
        } else {
            match agent_chain
                .as_ref()
                .filter(|chain| !is_video_generation && !chain.is_empty())
            {
                Some(chain) => {
                    run_agent_chain(
                        &state,
                        &app,
                        &req.session_id,
                        &user_msg.id,
                        chain,
                        generation_agent,
                        &prompt_for_model,
                        chat_request,
                        &resolved_provider,
                        &resolved_model,
                        &session_prompt,
                        &params,
                        project_cwd,
                        &stream_blocks,
                        on_text_delta,
                        on_tool_event,
                    )
                    .await
                }
                None => {
                    run_cancellable_generation(
                        &state,
                        &req.session_id,
                        generation_agent,
                        prompt_for_model,
                        chat_request,
                        Some(on_text_delta),
                        Some(on_tool_event),
                        project_cwd,
                        None,
                        Some(&user_msg.id),
                    )
                    .await
                }
            }
        }
    })
    .await;

    let _ = app.emit(
        "gen://status",
        serde_json::json!({
            "phase": "response",
            "session_id": &req.session_id,
        }),
    );

    // 4) write assistant message
    match result {
        Ok(resp) => {
            let blocks = snapshot_stream_blocks(&stream_blocks);
            let conn = state.conn()?;
            persist_session_response_cache(
                &conn,
                &req.session_id,
                chat_request_cache_enabled,
                &params,
                resp.response_id.as_deref(),
            );
            finalize_generate_assistant_message(
                &app,
                &conn,
                &req.session_id,
                &user_msg.id,
                &params,
                resp,
                blocks,
                &state.role_states,
                &state.token_stats,
                &state.session_logger,
                generation_agent,
                &log_model,
                &log_provider,
            )
        }
        Err(AppError::Canceled) => {
            persist_cancelled_turn(&state, &req.session_id, &stream_blocks, &user_msg.id);
            Err(AppError::Canceled)
        }
        Err(e) => {
            let conn = state.conn()?;
            let blocks = snapshot_stream_blocks(&stream_blocks);
            persist_streamed_assistant_snapshot(
                &conn,
                &req.session_id,
                &blocks,
                None,
                None,
                serde_json::json!({ "partial_before_error": true }),
                Some(user_msg.id.as_str()),
            )?;
            let msg_text = format!("{}", e);
            state.session_logger.log_error(
                &token_log::LogContext {
                    session_id: Some(req.session_id.clone()),
                    correlation_id: Some(user_msg.id.clone()),
                    agent_id: None,
                    agent_type: Some(generation_agent.to_string()),
                },
                &msg_text,
            );
            let err_msg = session::insert_message(
                &conn,
                &req.session_id,
                "error",
                Some(&msg_text),
                Some(params_json.as_str()),
            )?;
            let user_full = reload_message(&conn, &user_msg.id)?;
            Ok(GenerateResult {
                user_message: decorate_message(&app, user_full),
                assistant_message: decorate_message(&app, err_msg),
            })
        }
    }
}

/// Persist what an interrupted turn produced, from the backend's own view of
/// the stream.
///
/// The renderer used to own this: it accumulated deltas and called
/// `save_cancelled_message` after the invoke rejected. That loses the turn
/// whenever the renderer never gets there — window closed mid-generation, a
/// reload, an exception on the cancel path — and it also leaves the file
/// snapshots recorded by tools during the turn unbound, so deleting the
/// (missing) assistant message can no longer roll them back. The backend holds
/// the same block buffer that fed the UI, so it can do this unconditionally.
///
/// Failures are logged rather than propagated: the caller is already returning
/// [`AppError::Canceled`], and that is the more useful error to surface.
fn persist_cancelled_turn(
    state: &AppState,
    session_id: &str,
    stream_blocks: &super::streaming::StreamBlocks,
    request_message_id: &str,
) {
    let blocks = snapshot_stream_blocks(stream_blocks);
    let conn = match state.conn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("save cancelled turn: db connection for {session_id}: {e}");
            return;
        }
    };
    if let Err(e) = persist_streamed_assistant_snapshot(
        &conn,
        session_id,
        &blocks,
        None,
        None,
        serde_json::json!({ "cancelled": true }),
        Some(request_message_id),
    ) {
        eprintln!("save cancelled turn: persist failed for {session_id}: {e}");
    }
}

/// Save partial assistant content when the user interrupts generation.
///
/// Retained as a fallback for interrupt paths that never reach the generation
/// command's own cancellation handling (see [`persist_cancelled_turn`], which is
/// what normally records an interrupted turn).
#[tauri::command]
pub fn save_cancelled_message(
    state: tauri::State<Arc<AppState>>,
    session_id: String,
    text: String,
    thinking: String,
    blocks: Option<serde_json::Value>,
) -> Result<(), AppError> {
    let conn = state.conn()?;
    let block_vec: Vec<serde_json::Value> = blocks
        .as_ref()
        .and_then(|v| v.as_array())
        .map(|a| a.clone())
        .unwrap_or_default();
    persist_streamed_assistant_snapshot(
        &conn,
        &session_id,
        &block_vec,
        Some(text.as_str()),
        Some(thinking.as_str()),
        serde_json::json!({ "cancelled": true }),
        None,
    )
}

/// Assemble cache-friendly mid-conversation system directives for this turn:
/// 1. Lazy skill deduplication (`@skill` cites)
/// 2. Workflow phase transition (`Plan` / `Execute` / `Review`)
/// 3. Single-thread multi-persona handoff (`active_persona_id`)
/// 5. Long-conversation anti-drift / instruction refresh
/// 6. UI preference hot-switching + active Reader focus sync
#[allow(clippy::too_many_arguments)]
fn assemble_turn_mid_system_directives(
    app: &AppHandle,
    conn: &db::DbConn,
    state: &AppState,
    session_config: &session::Session,
    global_settings: &settings::Settings,
    base_system_prompt: &str,
    effective_prompt: &str,
    reader_focus: Option<&crate::ai::agent::core::directive::ReaderFocusContext>,
    chat_request: &mut chat::ChatRequest,
) {
    use crate::ai::agent::core::directive::{
        build_anti_drift_anchor, diff_runtime_prefs, SystemDirective,
    };

    let mut rt = session_config.runtime_state.clone();
    let mut dirty = false;

    // 1) Lazy-load @skill cites with per-session deduplication
    let newly_loaded = crate::ai::agent::exec::engine::inject_lazy_skill_directives(
        app,
        chat_request,
        effective_prompt,
        &global_settings.enabled_skill_ids,
        &mut rt.loaded_skill_ids,
    );
    if !newly_loaded.is_empty() {
        dirty = true;
    }

    // 2) Single-session workflow phase state machine (Plan / Execute / Review)
    if rt.workflow_phase != rt.last_injected_phase {
        if let Some(target_phase) = rt.workflow_phase {
            let instructions =
                crate::ai::agent::config::prompts::phase_transition_instructions(target_phase);
            chat_request
                .mid_system_directives
                .push(SystemDirective::phase_transition(
                    rt.last_injected_phase,
                    target_phase,
                    instructions,
                ));
        }
        rt.last_injected_phase = rt.workflow_phase;
        dirty = true;
    }

    // 3) Single-thread multi-persona handoff
    if rt.active_persona_id != rt.last_injected_persona_id {
        if let Some(ref persona_id) = rt.active_persona_id {
            if let Ok(def) = super::params::resolve_generation_definition(state, persona_id) {
                let display_name = if def.agent_type.trim().is_empty() {
                    persona_id.clone()
                } else {
                    def.agent_type.clone()
                };
                chat_request
                    .mid_system_directives
                    .push(SystemDirective::persona_handoff(
                        persona_id.clone(),
                        display_name,
                        def.system_prompt,
                    ));
            }
        }
        rt.last_injected_persona_id = rt.active_persona_id.clone();
        dirty = true;
    }

    // 5) Long-conversation anti-drift / instruction refresh
    let project_anti_drift = session_config
        .project_id
        .as_deref()
        .and_then(|pid| crate::data::project::get(conn, pid).ok())
        .and_then(|p| p.anti_drift);
    let effective_anti_drift = session_config
        .anti_drift
        .clone()
        .or(project_anti_drift)
        .unwrap_or_else(|| global_settings.anti_drift.clone())
        .normalized();

    if effective_anti_drift.enabled {
        rt.turns_since_refresh = rt.turns_since_refresh.saturating_add(1);
        dirty = true;
        let meets_token_floor = effective_anti_drift.min_context_tokens == 0
            || session_config.context_window_used
                >= i64::from(effective_anti_drift.min_context_tokens);
        let due = rt.force_next_refresh
            || (rt.turns_since_refresh >= effective_anti_drift.interval_turns && meets_token_floor);
        if due {
            if let Some(anchor) = build_anti_drift_anchor(base_system_prompt, &effective_anti_drift)
            {
                let turn_count = rt.turns_since_refresh;
                chat_request
                    .mid_system_directives
                    .push(SystemDirective::anti_drift_refresh(turn_count, anchor));
                rt.turns_since_refresh = 0;
                rt.force_next_refresh = false;
                let _ = app.emit(
                    "session://anti-drift-refreshed",
                    serde_json::json!({
                        "sessionId": session_config.id,
                        "turnCount": turn_count,
                    }),
                );
            } else if rt.force_next_refresh {
                rt.force_next_refresh = false;
            }
        }
    } else if rt.force_next_refresh {
        rt.force_next_refresh = false;
        dirty = true;
    }

    // 6) UI preference hot-switching + Reader focus sync (diff-based)
    if let Some(summary) = diff_runtime_prefs(
        rt.last_injected_prefs.as_ref(),
        &rt.prefs,
        reader_focus,
        rt.last_injected_reader_path.as_deref(),
    ) {
        chat_request
            .mid_system_directives
            .push(SystemDirective::preference_change(summary));
        rt.last_injected_prefs = Some(rt.prefs.clone());
        if rt.prefs.sync_reader_focus {
            if let Some(focus) = reader_focus {
                let p = focus.path.trim();
                if !p.is_empty() {
                    rt.last_injected_reader_path = Some(p.to_string());
                }
            }
        }
        dirty = true;
    }

    if dirty {
        let _ = session::update_runtime_state(conn, &session_config.id, &rt);
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct RegenerateReq {
    pub(crate) session_id: String,
    pub(crate) user_message_id: String,
    pub(crate) aspect_ratio: String,
    pub(crate) image_size: String,
    #[serde(default)]
    pub(crate) video_mode: Option<String>,
    #[serde(default)]
    pub(crate) video_duration: Option<i64>,
    #[serde(default)]
    pub(crate) video_resolution: Option<String>,
    #[serde(default)]
    pub(crate) generate_audio: Option<bool>,
    #[serde(default)]
    pub(crate) watermark: Option<bool>,
    #[serde(default)]
    pub(crate) camera_fixed: Option<bool>,
    #[serde(default)]
    pub(crate) seed: Option<i64>,
    #[serde(default)]
    pub(crate) reader_focus: Option<crate::ai::agent::core::directive::ReaderFocusContext>,
}

#[tauri::command]
pub async fn regenerate_image(
    state: tauri::State<'_, Arc<AppState>>,
    app: AppHandle,
    req: RegenerateReq,
) -> Result<GenerateResult, AppError> {
    let user_msg_existing = {
        let conn = state.conn()?;
        let m = reload_message(&conn, &req.user_message_id)?;
        if m.session_id != req.session_id {
            return Err(AppError::Invalid(
                "user_message_id does not belong to session".into(),
            ));
        }
        if m.role != "user" {
            return Err(AppError::Invalid("message must be role user".into()));
        }
        m
    };
    let prompt = user_msg_existing.text.as_deref().unwrap_or("");
    if prompt.trim().is_empty() && user_msg_existing.images.is_empty() {
        return Err(AppError::Invalid("用户消息没有提示词或媒体附件".into()));
    }
    let stored_inline_content: Option<String> = user_msg_existing
        .params
        .as_ref()
        .and_then(|p| p.get("inputFileContent"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| match nsfw::parse_nsfw_command(prompt) {
            nsfw::NsfwCommand::EnableWithContent(c) => Some(c),
            _ => None,
        });
    let raw_content_for_parsing = stored_inline_content.as_deref().unwrap_or(prompt);
    let goal_command = goal::parse_goal_command(raw_content_for_parsing)?;
    let effective_prompt = goal_command
        .as_ref()
        .map(|g| g.goal_prompt.as_str())
        .unwrap_or(raw_content_for_parsing);

    // Reclaim writes and trace entries from any previous attempt at this same
    // turn (including cancelled / errored runs or resends where no assistant
    // message was deleted). Deleting later messages alone does not cover them
    // because they are bound to this user message.
    {
        let conn = state.conn()?;
        state.session_logger.rollback_from_message(
            &conn,
            &req.session_id,
            &req.user_message_id,
        );
        crate::app::messages::rollback_workspace_from_message(
            &conn,
            &req.session_id,
            &req.user_message_id,
        );
    }

    let (
        chat_request,
        params,
        generation_agent,
        project_cwd,
        agent_chain,
        session_prompt,
        resolved_provider,
        resolved_model,
        params_json,
        prompt_for_model,
    ) = {
        let conn = state.conn()?;
        let s = settings::read(&conn)?;
        let session_config = session::get(&conn, &req.session_id)?;
        let generation_agent = session::session_generation_agent(&session_config);
        let agent_chain = effective_agent_chain(&conn, &session_config);
        let project_cwd = session_project_cwd(&conn, &req.session_id);
        // Unified parameter source: model + provider + prompt + sampling +
        // thinking all come from the session (falling back to the global
        // default only for uninitialised sessions).
        let resolved = resolve_session_generation(&conn, &s, &session_config)?;
        let session_prompt = resolved.system_prompt.clone();
        let history_turns = resolved.history_turns;
        let model_params = resolved.llm_params.clone();
        let mut atts: Vec<chat::AttachmentBytes> = Vec::new();
        let mut input_images: Vec<&session::ImageRef> = user_msg_existing
            .images
            .iter()
            .filter(|i| i.role == "input")
            .collect();
        input_images.sort_by_key(|i| i.ord);
        for (index, img) in input_images.into_iter().enumerate() {
            let bytes = if img.source_url.is_some() {
                Vec::new()
            } else {
                images::read_image_bytes(&app, img)?
            };
            let media_role = req
                .video_mode
                .as_deref()
                .and_then(|mode| video_attachment_role(mode, &img.mime, index))
                .or_else(|| img.media_role.clone());
            session::set_image_media_role(&conn, &img.id, media_role.as_deref())?;
            atts.push(chat::AttachmentBytes {
                bytes,
                mime: img.mime.clone(),
                media_role,
                source_url: img.source_url.clone(),
            });
        }
        let mut params = parameters::factory().build(
            req.aspect_ratio.clone(),
            req.image_size.clone(),
            model_params,
        );
        if let Some(mode) = req.video_mode.as_ref() {
            params = params.with_video(
                mode.clone(),
                req.video_duration.unwrap_or(5),
                req.video_resolution
                    .clone()
                    .unwrap_or_else(|| "720p".into()),
                req.generate_audio.unwrap_or(true),
                req.watermark.unwrap_or(false),
                req.camera_fixed,
                req.seed,
            );
        }
        let via_input_file = user_msg_existing
            .params
            .as_ref()
            .and_then(|p| p.get("viaInputFile"))
            .and_then(|v| v.as_bool())
            .unwrap_or(session_config.llm_params.nsfw_input_mode)
            && !effective_prompt.trim().is_empty();
        let mut params_val = params.to_message_params_json();
        if via_input_file {
            if let Some(obj) = params_val.as_object_mut() {
                obj.insert("viaInputFile".into(), serde_json::Value::Bool(true));
                if let Some(ref inline) = stored_inline_content {
                    obj.insert(
                        "inputFileContent".into(),
                        serde_json::Value::String(inline.clone()),
                    );
                }
            }
        }
        let params_json = params_val.to_string();
        session::update_message_params(&conn, &req.user_message_id, &params_json)?;
        session::touch(&conn, &req.session_id)?;
        let hist = build_history(
            &app,
            &conn,
            &req.session_id,
            Some(user_msg_existing.created_at),
            history_turns.max(0) as usize,
        )?;
        let prompt_for_model = if via_input_file {
            crate::ai::agent::tools::read_user_input::write_user_input_for_session(
                project_cwd.as_deref(),
                &state.input_root,
                &req.session_id,
                effective_prompt,
            )?;
            nsfw::MODEL_PROMPT_VIA_INPUT_FILE.to_string()
        } else {
            effective_prompt.to_string()
        };
        let mut chat_request = router::build_chat_request(
            &resolved.provider,
            &resolved.model,
            prompt_for_model.clone(),
            atts,
            session_prompt.clone(),
            hist,
            params.clone(),
        )?;
        chat_request.context_window = Some(resolved.context_window);
        // Regeneration rewrites history; always start a fresh cache chain.
        let _ = session::clear_response_cache(&conn, &req.session_id);
        chat_request.previous_response_id = None;
        crate::ai::agent::exec::engine::inject_skill_cites_from_prompt(
            &app,
            &mut chat_request,
            effective_prompt,
            &s.enabled_skill_ids,
        );
        (
            chat_request,
            params,
            generation_agent,
            project_cwd,
            agent_chain,
            session_prompt,
            resolved.provider,
            resolved.model,
            params_json,
            prompt_for_model,
        )
    };
    let is_video_generation = chat_request.provider.sdk == crate::ai::providers::ARK_VIDEO_SDK;
    let chat_request_cache_enabled = chat_request.context_cache_enabled;

    // Session content log: snapshot the effective settings + the (re-run)
    // user turn at the start of every regeneration, for debugging.
    {
        let log_ctx = token_log::LogContext {
            session_id: Some(req.session_id.clone()),
            correlation_id: Some(req.user_message_id.clone()),
            agent_id: None,
            agent_type: Some(generation_agent.to_string()),
        };
        state.session_logger.log_settings(
            &log_ctx,
            session_log::SessionSettingsSnapshot {
                system_prompt: session_prompt.clone(),
                model: chat_request.model.clone(),
                provider: chat_request.provider.id.clone(),
                agent_type: generation_agent.to_string(),
                agent_chain: serde_json::to_value(&agent_chain).unwrap_or(serde_json::Value::Null),
                generation_params: serde_json::from_str::<serde_json::Value>(&params_json)
                    .unwrap_or(serde_json::Value::Null),
                thinking_enabled: params.model.thinking_enabled,
                thinking_effort: params.model.resolved_thinking_effort(),
                regenerate: true,
            },
        );
        let attachments = user_msg_existing
            .images
            .iter()
            .filter(|i| i.role == "input")
            .map(|i| serde_json::json!({ "image_id": i.id }))
            .collect();
        state
            .session_logger
            .log_user_message(&log_ctx, &prompt_for_model, attachments);
    }

    let _ = app.emit(
        "gen://status",
        serde_json::json!({
            "phase": "request",
            "session_id": &req.session_id,
            "message_id": &req.user_message_id,
        }),
    );
    if is_video_generation {
        let _ = app.emit(
            "gen://status",
            serde_json::json!({
                "phase": "polling",
                "session_id": &req.session_id,
                "message_id": &req.user_message_id,
            }),
        );
    } else if chat_request.provider.batch_mode {
        let _ = app.emit(
            "gen://status",
            serde_json::json!({
                "phase": "batch_queued",
                "session_id": &req.session_id,
                "message_id": &req.user_message_id,
            }),
        );
    }

    let stream_blocks = new_stream_blocks();
    let on_text_delta = stream_text_callback(
        app.clone(),
        req.session_id.clone(),
        req.user_message_id.clone(),
        stream_blocks.clone(),
    );
    let on_tool_event = tool_event_callback(
        app.clone(),
        req.session_id.clone(),
        req.user_message_id.clone(),
        stream_blocks.clone(),
    );
    let log_model = chat_request.model.clone();
    let log_provider = chat_request.provider.id.clone();
    let batch_emitter = make_batch_status_emitter(
        app.clone(),
        req.session_id.clone(),
        req.user_message_id.clone(),
    );
    let result = crate::ai::providers::vertex_batch::with_status_emitter(batch_emitter, async {
        if let Some(goal_cmd) = goal_command.as_ref().filter(|_| !is_video_generation) {
            run_goal_loop(
                &state,
                &app,
                &req.session_id,
                &req.user_message_id,
                goal_cmd,
                agent_chain.as_deref(),
                generation_agent,
                chat_request,
                &resolved_provider,
                &resolved_model,
                &session_prompt,
                &params,
                project_cwd,
                &stream_blocks,
                on_text_delta,
                on_tool_event,
            )
            .await
        } else {
            match agent_chain
                .as_ref()
                .filter(|chain| !is_video_generation && !chain.is_empty())
            {
                Some(chain) => {
                    run_agent_chain(
                        &state,
                        &app,
                        &req.session_id,
                        &req.user_message_id,
                        chain,
                        generation_agent,
                        &prompt_for_model,
                        chat_request,
                        &resolved_provider,
                        &resolved_model,
                        &session_prompt,
                        &params,
                        project_cwd,
                        &stream_blocks,
                        on_text_delta,
                        on_tool_event,
                    )
                    .await
                }
                None => {
                    run_cancellable_generation(
                        &state,
                        &req.session_id,
                        generation_agent,
                        prompt_for_model,
                        chat_request,
                        Some(on_text_delta),
                        Some(on_tool_event),
                        project_cwd,
                        None,
                        Some(&req.user_message_id),
                    )
                    .await
                }
            }
        }
    })
    .await;

    let _ = app.emit(
        "gen://status",
        serde_json::json!({
            "phase": "response",
            "session_id": &req.session_id,
        }),
    );

    match result {
        Ok(resp) => {
            let blocks = snapshot_stream_blocks(&stream_blocks);
            let conn = state.conn()?;
            persist_session_response_cache(
                &conn,
                &req.session_id,
                chat_request_cache_enabled,
                &params,
                resp.response_id.as_deref(),
            );
            finalize_generate_assistant_message(
                &app,
                &conn,
                &req.session_id,
                &req.user_message_id,
                &params,
                resp,
                blocks,
                &state.role_states,
                &state.token_stats,
                &state.session_logger,
                generation_agent,
                &log_model,
                &log_provider,
            )
        }
        Err(AppError::Canceled) => {
            persist_cancelled_turn(
                &state,
                &req.session_id,
                &stream_blocks,
                &req.user_message_id,
            );
            Err(AppError::Canceled)
        }
        Err(e) => {
            let conn = state.conn()?;
            let blocks = snapshot_stream_blocks(&stream_blocks);
            persist_streamed_assistant_snapshot(
                &conn,
                &req.session_id,
                &blocks,
                None,
                None,
                serde_json::json!({ "partial_before_error": true }),
                Some(req.user_message_id.as_str()),
            )?;
            let msg_text = format!("{}", e);
            state.session_logger.log_error(
                &token_log::LogContext {
                    session_id: Some(req.session_id.clone()),
                    correlation_id: Some(req.user_message_id.clone()),
                    agent_id: None,
                    agent_type: Some(generation_agent.to_string()),
                },
                &msg_text,
            );
            let err_msg = session::insert_message(
                &conn,
                &req.session_id,
                "error",
                Some(&msg_text),
                Some(params_json.as_str()),
            )?;
            let conn = state.conn()?;
            let user_full = reload_message(&conn, &req.user_message_id)?;
            Ok(GenerateResult {
                user_message: decorate_message(&app, user_full),
                assistant_message: decorate_message(&app, err_msg),
            })
        }
    }
}
