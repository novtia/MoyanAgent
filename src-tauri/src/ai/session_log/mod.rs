//! Session content log: one structured, deduplicated JSON document per session.
//!
//! This module is intentionally separate from [`crate::ai::token_log`]:
//!
//! - **Token stats** ([`crate::ai::token_log`]) records *numbers* into SQLite
//!   for analytics/billing.
//! - **Session log** (this module) records the *content* a session produced —
//!   session config, injected context, user prompts, LLM turns, nested tool
//!   calls, and errors — into `Documents/MoYanAgent/logs/{session_id}.json`.
//!
//! ## Architecture (v2)
//! - [`schema`]: Versioned document schema (`SessionLogDocument`), grouped by
//!   conversation round with nested LLM steps and tool calls.
//! - [`dedup`]: Content-addressed `blobs` pool (`sp_*`, `ctx_*`), minimal
//!   per-round `config_changes` diffs, and structure-preserving JSON truncation.
//! - [`store`]: In-memory LRU session cache + atomic writes, with transparent
//!   reading/upgrading of legacy v1 flat JSON arrays.
//! - [`trace`]: Projects v2 documents into flat [`SessionLogEntry`] rows for
//!   the frontend Trace Panel.

mod dedup;
mod schema;
mod store;
mod trace;

use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::Value;

use crate::ai::agent::tools::ToolResult;
use crate::ai::chat::GenerateResponse;
use crate::ai::token_log::LogContext;
use crate::ai::tokens::TokenUsage;
use crate::data::db::now_ms;
use crate::data::token_log::{rollback_scope_for_message, TokenLogRollbackScope};

use dedup::{
    diff_config, effective_config, intern_context, parse_settings_into_config, sanitize_tool_value,
};
use store::{LoadedSessionLog, SessionLogStore};
use trace::{document_to_trace_entries, ensure_round_index, format_ms_iso, upgrade_legacy_entries};

use schema::{ErrorRecord, RoundRecord, StepRecord, ToolCallRecord, UsageRecord, UserInputRecord};
pub use schema::{SessionLogDocument, SessionLogEntry, SessionSettingsSnapshot};

/// Writes deduplicated, human-debuggable session logs to per-session JSON files.
pub struct SessionLogger {
    store: Mutex<SessionLogStore>,
}

impl SessionLogger {
    pub fn new(logs_dir: PathBuf) -> Self {
        Self {
            store: Mutex::new(SessionLogStore::new(logs_dir)),
        }
    }

    /// Record effective session/system settings at generation start.
    ///
    /// System prompts are interned once into `blobs` (`sp_*`), and rounds after
    /// the first only record `config_changes` if something actually changed.
    pub fn log_settings(&self, ctx: &LogContext, settings: impl Into<Value>) {
        let raw: Value = settings.into();
        self.mutate_session(ctx, move |doc, round_idx, _ts| {
            let (cfg, regen) = parse_settings_into_config(doc, raw);
            if regen {
                doc.rounds[round_idx].regenerate = true;
            }
            if doc.config.is_none() {
                doc.config = Some(cfg);
            } else {
                let prev = effective_config(doc, Some(round_idx));
                doc.rounds[round_idx].config_changes = diff_config(&prev, &cfg);
            }
        });
    }

    /// Record injected context for a turn (project rules, context summary, role board, etc.).
    ///
    /// Identical `(source, content)` payloads are deduplicated in `blobs` (`ctx_*`),
    /// and each round only stores lightweight references in `context_refs`.
    pub fn log_context(&self, ctx: &LogContext, source: &str, label: &str, content: &str) {
        if content.trim().is_empty() {
            return;
        }
        let source = source.to_string();
        let label = label.to_string();
        let content = content.to_string();
        self.mutate_session(ctx, move |doc, round_idx, _ts| {
            let key = intern_context(doc, &source, &label, &content);
            let refs = &mut doc.rounds[round_idx].context_refs;
            if !refs.contains(&key) {
                refs.push(key);
            }
        });
    }

    /// Record the user message for this round (prompt + attachment placeholders).
    pub fn log_user_message(&self, ctx: &LogContext, text: &str, attachments: Vec<Value>) {
        let text = text.to_string();
        self.mutate_session(ctx, move |doc, round_idx, _ts| {
            doc.rounds[round_idx].user = Some(UserInputRecord { text, attachments });
        });
    }

    /// Record one LLM round-trip inside the current round.
    ///
    /// Model/provider/agent fields are only serialized on the step when they
    /// differ from the round's effective configuration.
    #[allow(clippy::too_many_arguments)]
    pub fn log_assistant_turn(
        &self,
        ctx: &LogContext,
        turn_index: u32,
        model: &str,
        provider: &str,
        response: &GenerateResponse,
        started_at: i64,
        duration_ms: i64,
    ) {
        let model = model.to_string();
        let provider = provider.to_string();
        let agent_id = ctx.agent_id.clone();
        let agent_type = ctx.agent_type.clone();
        let text = response
            .text
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let thinking = response
            .thinking_content
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let usage = UsageRecord::from_token_usage(&response.usage);
        let requested_tools: Vec<String> = response
            .tool_calls
            .iter()
            .map(|c| c.name.clone())
            .collect();
        let images: Vec<String> = response
            .images
            .iter()
            .map(|i| format!("<image {} bytes, {}>", i.bytes.len(), i.mime))
            .collect();
        let videos: Vec<String> = response
            .videos
            .iter()
            .map(|v| format!("<video {} bytes, {}>", v.bytes.len(), v.mime))
            .collect();
        let duration_ms = duration_ms.max(0);

        self.mutate_session(ctx, move |doc, round_idx, _ts| {
            let eff = effective_config(doc, Some(round_idx + 1));
            let step = StepRecord {
                turn: turn_index,
                started_at,
                duration_ms,
                model: (eff.model.as_deref() != Some(model.as_str())).then_some(model),
                provider: (eff.provider.as_deref() != Some(provider.as_str())).then_some(provider),
                agent_id,
                agent_type: agent_type
                    .filter(|a| eff.agent_type.as_deref() != Some(a.as_str())),
                usage,
                thinking,
                text,
                images,
                videos,
                requested_tools,
                tools: Vec::new(),
            };
            doc.rounds[round_idx].steps.push(step);
        });
    }

    /// Record one tool invocation, nested inside the active LLM step.
    pub fn log_tool_call(
        &self,
        ctx: &LogContext,
        tool_name: &str,
        input: &Value,
        result: &ToolResult,
        started_at: i64,
        duration_ms: i64,
    ) {
        let name = tool_name.to_string();
        let (clean_input, in_cut) = sanitize_tool_value(input);
        let (clean_output, out_cut) = sanitize_tool_value(&result.content);
        let is_error = result.is_error;
        let truncated = in_cut || out_cut;
        let duration_ms = duration_ms.max(0);
        let agent_id = ctx.agent_id.clone();

        self.mutate_session(ctx, move |doc, round_idx, _ts| {
            let tool = ToolCallRecord {
                name,
                started_at,
                duration_ms,
                input: clean_input,
                output: clean_output,
                is_error,
                truncated,
            };
            let round = &mut doc.rounds[round_idx];
            if let Some(step) = round.steps.last_mut() {
                // Once actual tool records are attached, drop redundant `requested_tools`.
                step.requested_tools.clear();
                step.tools.push(tool);
            } else {
                round.steps.push(StepRecord {
                    turn: 1,
                    started_at,
                    duration_ms: 0,
                    model: None,
                    provider: None,
                    agent_id,
                    agent_type: None,
                    usage: None,
                    thinking: None,
                    text: None,
                    images: Vec::new(),
                    videos: Vec::new(),
                    requested_tools: Vec::new(),
                    tools: vec![tool],
                });
            }
        });
    }

    /// Mark end-of-round completion with persisted assistant `message_id` and usage.
    pub fn log_turn_summary(
        &self,
        ctx: &LogContext,
        message_id: &str,
        _model: &str,
        _provider: &str,
        usage: &TokenUsage,
    ) {
        let message_id = message_id.to_string();
        let usage = UsageRecord::from_token_usage(usage);
        self.mutate_session(ctx, move |doc, round_idx, ts| {
            let round = &mut doc.rounds[round_idx];
            round.message_id = Some(message_id);
            if usage.is_some() {
                round.usage = usage;
            }
            let elapsed = ts.saturating_sub(round.ts);
            if elapsed > 0 {
                round.duration_ms = Some(elapsed);
            }
        });
    }

    /// Record a generation failure inside the current round.
    pub fn log_error(&self, ctx: &LogContext, message: &str) {
        let message = message.to_string();
        self.mutate_session(ctx, move |doc, round_idx, ts| {
            doc.rounds[round_idx].errors.push(ErrorRecord {
                ts,
                time: format_ms_iso(ts),
                message,
            });
        });
    }

    /// Remove the on-disk log and evict cache when a session is deleted.
    pub fn delete_session_log(&self, session_id: &str) {
        let Ok(mut store) = self.store.lock() else {
            return;
        };
        if let Err(e) = store.delete(session_id) {
            eprintln!("[session_log] delete session log failed: {e}");
        }
    }

    /// Trim the session log from `message_id` onward (resend / delete branch),
    /// garbage-collecting any blobs that are no longer referenced.
    pub fn rollback_from_message(
        &self,
        conn: &crate::data::db::DbConn,
        session_id: &str,
        message_id: &str,
    ) {
        let Ok(Some(scope)) = rollback_scope_for_message(conn, session_id, message_id) else {
            return;
        };
        self.rollback_with_scope(session_id, &scope);
    }

    /// Apply a [`TokenLogRollbackScope`] directly (also used by tests).
    pub fn rollback_with_scope(&self, session_id: &str, scope: &TokenLogRollbackScope) {
        let Ok(mut store) = self.store.lock() else {
            return;
        };
        let path = store.path_for(session_id);
        if !path.exists() {
            store.evict(session_id);
            return;
        }
        let now_iso = format_ms_iso(now_ms());
        let doc = store.get_or_load_mut(session_id, &now_iso, upgrade_legacy_entries);

        doc.rounds.retain(|round| !should_drop_round(round, scope));
        // Re-index remaining rounds cleanly (1..=N).
        for (i, round) in doc.rounds.iter_mut().enumerate() {
            round.index = i + 1;
        }
        if doc.rounds.is_empty() {
            doc.config = None;
            doc.blobs.clear();
        } else {
            doc.gc_blobs();
        }
        doc.updated_at = now_iso;
        doc.recompute_summary();

        if let Err(e) = store.flush(session_id) {
            eprintln!("[session_log] rollback failed: {e}");
        }
    }

    /// Read the structured v2 document for `session_id` (upgrading legacy v1 on
    /// the fly if needed).
    #[allow(dead_code)]
    pub fn read_document(&self, session_id: &str) -> Option<SessionLogDocument> {
        if session_id.trim().is_empty() {
            return None;
        }
        let Ok(store) = self.store.lock() else {
            return None;
        };
        match store.load_for_read(session_id) {
            LoadedSessionLog::V2(doc) => Some(doc),
            LoadedSessionLog::LegacyV1(entries) => {
                Some(upgrade_legacy_entries(session_id, entries, &format_ms_iso(now_ms())))
            }
            LoadedSessionLog::Empty => None,
        }
    }

    /// Read trace entries for `session_id` in chronological order for the
    /// frontend Trace Panel.
    pub fn read_session(&self, session_id: &str) -> Vec<SessionLogEntry> {
        if session_id.trim().is_empty() {
            return Vec::new();
        }
        let Ok(store) = self.store.lock() else {
            return Vec::new();
        };
        match store.load_for_read(session_id) {
            LoadedSessionLog::V2(doc) => document_to_trace_entries(&doc),
            LoadedSessionLog::LegacyV1(entries) => entries,
            LoadedSessionLog::Empty => Vec::new(),
        }
    }

    fn mutate_session(
        &self,
        ctx: &LogContext,
        update: impl FnOnce(&mut SessionLogDocument, usize, i64),
    ) {
        let Some(session_id) = ctx.session_id.as_deref().filter(|s| !s.is_empty()) else {
            eprintln!("[session_log] skipped write: missing session_id");
            return;
        };
        let Ok(mut store) = self.store.lock() else {
            return;
        };
        let ts = now_ms();
        let now_iso = format_ms_iso(ts);
        let doc = store.get_or_load_mut(session_id, &now_iso, upgrade_legacy_entries);
        let round_idx = ensure_round_index(doc, ctx.correlation_id.as_deref(), ts);

        update(doc, round_idx, ts);

        doc.updated_at = now_iso;
        doc.recompute_summary();

        if let Err(e) = store.flush(session_id) {
            eprintln!("[session_log] write failed: {e}");
        }
    }
}

/// Mirror of token-log rollback for v2 rounds: drop a round if its timestamp is
/// at or after the pivot, or if its `correlation_id` / `message_id` is in scope.
pub fn should_drop_round(round: &RoundRecord, scope: &TokenLogRollbackScope) -> bool {
    if round.ts >= scope.pivot_created_at {
        return true;
    }
    if let Some(ref cid) = round.correlation_id {
        if scope.user_message_ids.contains(cid) {
            return true;
        }
    }
    if let Some(ref mid) = round.message_id {
        if scope.assistant_message_ids.contains(mid) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::fs;

    use serde_json::json;
    use ulid::Ulid;

    use super::schema::{
        KIND_ASSISTANT_TURN, KIND_CONTEXT, KIND_SETTINGS, KIND_TOOL_CALL, SCHEMA_VERSION,
    };
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("moyan_session_log_{tag}_{}", Ulid::new()))
    }

    fn make_ctx(session_id: &str, corr: &str) -> LogContext {
        LogContext {
            session_id: Some(session_id.into()),
            correlation_id: Some(corr.into()),
            agent_id: None,
            agent_type: Some("general-purpose".into()),
        }
    }

    #[test]
    fn deduplicates_system_prompt_and_contexts_across_rounds() {
        let dir = temp_dir("dedup");
        let logger = SessionLogger::new(dir.clone());
        let big_prompt = "You are an expert writer. ".repeat(500);
        let summary_ctx = "<context-summary>Chapter 1 happened.</context-summary>";

        // Round 1
        let r1 = make_ctx("s1", "u1");
        logger.log_settings(
            &r1,
            SessionSettingsSnapshot {
                system_prompt: big_prompt.clone(),
                model: "gemini-4".into(),
                provider: "vertex".into(),
                agent_type: "general-purpose".into(),
                thinking_enabled: Some(true),
                thinking_effort: Some("medium".into()),
                ..Default::default()
            },
        );
        logger.log_user_message(&r1, "Write chapter 2", vec![]);
        logger.log_context(&r1, "context_summary", "上下文摘要", summary_ctx);

        // Round 2: identical settings and identical context!
        let r2 = make_ctx("s1", "u2");
        logger.log_settings(
            &r2,
            SessionSettingsSnapshot {
                system_prompt: big_prompt.clone(),
                model: "gemini-4".into(),
                provider: "vertex".into(),
                agent_type: "general-purpose".into(),
                thinking_enabled: Some(true),
                thinking_effort: Some("medium".into()),
                ..Default::default()
            },
        );
        logger.log_user_message(&r2, "Fix opening", vec![]);
        logger.log_context(&r2, "context_summary", "上下文摘要", summary_ctx);

        // Round 3: only model changed — system prompt still unchanged!
        let r3 = make_ctx("s1", "u3");
        logger.log_settings(
            &r3,
            SessionSettingsSnapshot {
                system_prompt: big_prompt.clone(),
                model: "claude-sonnet".into(),
                provider: "anthropic".into(),
                agent_type: "general-purpose".into(),
                thinking_enabled: Some(true),
                thinking_effort: Some("medium".into()),
                ..Default::default()
            },
        );
        logger.log_user_message(&r3, "Polish dialogue", vec![]);

        let doc = logger.read_document("s1").expect("document exists");
        assert_eq!(doc.schema_version, SCHEMA_VERSION);
        assert_eq!(doc.rounds.len(), 3);
        // Only ONE system_prompt blob and ONE context blob!
        assert_eq!(doc.blobs.len(), 2);
        assert!(doc.blobs.contains_key("sp_1"));
        assert!(doc.blobs.contains_key("ctx_1"));

        // Round 1 sets baseline config (no config_changes).
        assert!(doc.rounds[0].config_changes.is_none());
        // Round 2 had zero config changes!
        assert!(doc.rounds[1].config_changes.is_none());
        // Round 3 only records model + provider diff, NOT system_prompt!
        let patch = doc.rounds[2].config_changes.as_ref().expect("round 3 diff");
        assert_eq!(patch.get("model"), Some(&json!("claude-sonnet")));
        assert_eq!(patch.get("provider"), Some(&json!("anthropic")));
        assert!(!patch.contains_key("system_prompt_ref"));

        // Trace projection: settings emitted on round 1 and round 3 only; context emitted once.
        let trace = logger.read_session("s1");
        let settings_rows: Vec<_> = trace.iter().filter(|e| e.kind == KIND_SETTINGS).collect();
        let context_rows: Vec<_> = trace.iter().filter(|e| e.kind == KIND_CONTEXT).collect();
        assert_eq!(settings_rows.len(), 2);
        assert!(settings_rows[0].data.get("system_prompt").is_some());
        assert!(settings_rows[1].data.get("system_prompt").is_none());
        assert_eq!(context_rows.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn nests_tool_calls_inside_steps_and_truncates_large_fields_in_place() {
        let dir = temp_dir("steps");
        let logger = SessionLogger::new(dir.clone());
        let ctx = make_ctx("s1", "u1");

        logger.log_settings(
            &ctx,
            SessionSettingsSnapshot {
                model: "claude-3-7".into(),
                provider: "anthropic".into(),
                agent_type: "general-purpose".into(),
                ..Default::default()
            },
        );
        logger.log_user_message(&ctx, "你好", vec![]);

        let mut resp = GenerateResponse::default();
        resp.tool_calls.push(crate::ai::chat::ProviderToolCall::new(
            "tc1",
            "Edit",
            json!({ "path": "a.md" }),
        ));
        resp.usage = TokenUsage {
            prompt_tokens: Some(100),
            completion_tokens: Some(20),
            total_tokens: Some(120),
            ..Default::default()
        };
        logger.log_assistant_turn(&ctx, 1, "claude-3-7", "anthropic", &resp, 1000, 250);

        let huge_body = "x".repeat(10_000);
        let tool_in = json!({ "path": "a.md", "new_str": huge_body });
        let tool_res = ToolResult::ok(json!({ "status": "ok" }));
        logger.log_tool_call(&ctx, "Edit", &tool_in, &tool_res, 1250, 40);

        let doc = logger.read_document("s1").unwrap();
        assert_eq!(doc.summary.llm_calls, 1);
        assert_eq!(doc.summary.tool_calls, 1);
        let step = &doc.rounds[0].steps[0];
        // Model/provider match session config so they are omitted on the step.
        assert!(step.model.is_none());
        assert!(step.provider.is_none());
        // Tool call is nested inside step and keeps structured JSON keys!
        assert_eq!(step.tools.len(), 1);
        assert!(step.tools[0].truncated);
        assert_eq!(step.tools[0].input["path"], json!("a.md"));
        assert!(step.tools[0].input["new_str"]
            .as_str()
            .unwrap()
            .contains("...[truncated"));

        // Trace projection still produces both assistant_turn and tool_call with resolved model.
        let trace = logger.read_session("s1");
        let turn = trace.iter().find(|e| e.kind == KIND_ASSISTANT_TURN).unwrap();
        let tool = trace.iter().find(|e| e.kind == KIND_TOOL_CALL).unwrap();
        assert_eq!(turn.data["model"], json!("claude-3-7"));
        assert_eq!(turn.data["tool_calls"], json!(["Edit"]));
        assert_eq!(tool.tool_name.as_deref(), Some("Edit"));
        assert_eq!(tool.duration_ms, Some(40));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rollback_drops_rounds_and_garbage_collects_orphan_blobs() {
        let dir = temp_dir("rollback");
        let logger = SessionLogger::new(dir.clone());

        let r1 = make_ctx("s1", "u1");
        logger.log_settings(
            &r1,
            SessionSettingsSnapshot {
                system_prompt: "prompt v1".into(),
                model: "m1".into(),
                ..Default::default()
            },
        );
        logger.log_user_message(&r1, "turn 1", vec![]);

        let r2 = make_ctx("s1", "u2");
        logger.log_settings(
            &r2,
            SessionSettingsSnapshot {
                system_prompt: "prompt v2".into(),
                model: "m1".into(),
                ..Default::default()
            },
        );
        logger.log_context(&r2, "dynamic_context", "动态上下文", "only in round 2");
        logger.log_user_message(&r2, "turn 2 attempt 1", vec![]);
        logger.log_error(&r2, "HTTP 429");

        let scope = TokenLogRollbackScope {
            pivot_created_at: i64::MAX,
            user_message_ids: HashSet::from(["u2".into()]),
            assistant_message_ids: HashSet::new(),
        };
        logger.rollback_with_scope("s1", &scope);

        let doc = logger.read_document("s1").unwrap();
        assert_eq!(doc.rounds.len(), 1);
        assert_eq!(doc.rounds[0].correlation_id.as_deref(), Some("u1"));
        // Orphan blobs `sp_2` and `ctx_1` from rolled-back round 2 must be GC'd.
        assert_eq!(doc.blobs.len(), 1);
        assert!(doc.blobs.contains_key("sp_1"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_and_upgrades_legacy_v1_array_seamlessly() {
        let dir = temp_dir("legacy");
        fs::create_dir_all(&dir).unwrap();
        let legacy = r#"[
            {
                "id": "e1",
                "ts": 1700000000000,
                "kind": "session_settings",
                "session_id": "s_old",
                "correlation_id": "u1",
                "data": { "system_prompt": "hello sys", "model": "gpt-4o", "provider": "openai" }
            },
            {
                "id": "e2",
                "ts": 1700000001000,
                "kind": "assistant_turn",
                "session_id": "s_old",
                "correlation_id": "u1",
                "turn_index": 1,
                "data": { "model": "gpt-4o", "provider": "openai", "text": "hello" }
            }
        ]"#;
        fs::write(dir.join("s_old.json"), legacy).unwrap();

        let logger = SessionLogger::new(dir.clone());
        // Direct read_session returns legacy entries cleanly.
        let trace = logger.read_session("s_old");
        assert_eq!(trace.len(), 2);
        assert_eq!(trace[1].data["text"], json!("hello"));

        // Appending a new round upgrades the file to v2 with dedup intact.
        let r2 = make_ctx("s_old", "u2");
        logger.log_settings(
            &r2,
            SessionSettingsSnapshot {
                system_prompt: "hello sys".into(),
                model: "gpt-4o".into(),
                provider: "openai".into(),
                ..Default::default()
            },
        );
        logger.log_user_message(&r2, "follow-up", vec![]);

        let doc = logger.read_document("s_old").unwrap();
        assert_eq!(doc.schema_version, SCHEMA_VERSION);
        assert_eq!(doc.rounds.len(), 2);
        assert_eq!(doc.blobs.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn drop_round_by_pivot_timestamp_and_message_id() {
        let mut round = RoundRecord {
            index: 1,
            correlation_id: Some("u1".into()),
            message_id: Some("a1".into()),
            ts: 100,
            time: String::new(),
            duration_ms: None,
            regenerate: false,
            config_changes: None,
            context_refs: Vec::new(),
            user: None,
            steps: Vec::new(),
            usage: None,
            errors: Vec::new(),
        };
        let ts_scope = TokenLogRollbackScope {
            pivot_created_at: 100,
            user_message_ids: HashSet::new(),
            assistant_message_ids: HashSet::new(),
        };
        assert!(should_drop_round(&round, &ts_scope));
        round.ts = 99;
        assert!(!should_drop_round(&round, &ts_scope));

        let mid_scope = TokenLogRollbackScope {
            pivot_created_at: 1000,
            user_message_ids: HashSet::new(),
            assistant_message_ids: HashSet::from(["a1".into()]),
        };
        assert!(should_drop_round(&round, &mid_scope));
    }
}
