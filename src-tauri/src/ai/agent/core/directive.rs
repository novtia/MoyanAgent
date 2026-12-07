//! Mid-conversation system directives for prefix-cache-friendly runtime steering.
//!
//! Instead of mutating the top-level `system_prompt` (which invalidates upstream
//! KV / prefix caches across turns), dynamic context, lazy-loaded skills,
//! workflow phase transitions, single-thread persona handoffs, anti-loop
//! corrections, permission updates, anti-drift instruction refreshes, and UI
//! preference changes are emitted as [`SystemDirective`] entries at turn
//! boundaries or inside the agent tool loop.

use serde::{Deserialize, Serialize};

use crate::ai::agent::core::permission::PermissionMode;

/// Structured workflow phase within a single session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowPhase {
    Plan,
    Execute,
    Review,
}

impl WorkflowPhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Execute => "execute",
            Self::Review => "review",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "plan" => Some(Self::Plan),
            "execute" | "agent" => Some(Self::Execute),
            "review" => Some(Self::Review),
            _ => None,
        }
    }

    pub fn is_read_only(&self) -> bool {
        matches!(self, Self::Plan | Self::Review)
    }

    pub fn stage_label(&self) -> &'static str {
        match self {
            Self::Plan => "phase:plan",
            Self::Execute => "phase:execute",
            Self::Review => "phase:review",
        }
    }

    pub fn permission_mode(&self) -> PermissionMode {
        match self {
            Self::Plan | Self::Review => PermissionMode::Plan,
            Self::Execute => PermissionMode::Default,
        }
    }
}

/// Strategy for constructing long-conversation anti-drift reinforcement text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AntiDriftMode {
    /// Extract concise core constraints from the session's static system prompt.
    AutoExtract,
    /// Use only the user-edited custom anchor prompt.
    Custom,
    /// Combine extracted constraints with the user-edited custom anchor prompt.
    #[default]
    Both,
}

/// Configuration for long-conversation anti-drift / instruction refresh.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AntiDriftConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Trigger an automatic refresh every N user turns (minimum 1).
    #[serde(default = "default_interval_turns")]
    pub interval_turns: u32,
    /// Optional minimum context token usage before automatic refresh activates (0 = always).
    #[serde(default)]
    pub min_context_tokens: u32,
    #[serde(default)]
    pub mode: AntiDriftMode,
    /// User-editable anchor prompt injected during refresh.
    #[serde(default)]
    pub custom_prompt: String,
    /// Also inject a refresh before final synthesis after a long tool chain.
    #[serde(default = "default_true")]
    pub refresh_before_final: bool,
}

fn default_true() -> bool {
    true
}

fn default_interval_turns() -> u32 {
    8
}

impl Default for AntiDriftConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_turns: default_interval_turns(),
            min_context_tokens: 0,
            mode: AntiDriftMode::Both,
            custom_prompt: String::new(),
            refresh_before_final: true,
        }
    }
}

impl AntiDriftConfig {
    pub fn normalized(mut self) -> Self {
        if self.interval_turns == 0 {
            self.interval_turns = 1;
        }
        self.custom_prompt = self.custom_prompt.trim().to_string();
        self
    }
}

/// Hot-switchable per-session UI preferences (diff-injected mid-conversation).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SessionRuntimePrefs {
    /// Response style: `None` (default), `"concise"`, `"detailed"`, `"strict"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    /// Preferred response language: `None` (auto), `"zh-CN"`, `"en-US"`, `"ja-JP"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Output format: `None` (default), `"markdown_structured"`, `"bullet_points"`, `"json_friendly"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_format: Option<String>,
    /// When true, attach the active Reader file focus on each turn.
    #[serde(default)]
    pub sync_reader_focus: bool,
}

/// Active Reader tab context forwarded from the frontend when Reader Focus Sync is enabled.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReaderFocusContext {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
}

/// Persisted per-session runtime state for mid-conversation directives.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SessionRuntimeState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_phase: Option<WorkflowPhase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_injected_phase: Option<WorkflowPhase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_persona_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_injected_persona_id: Option<String>,
    #[serde(default)]
    pub loaded_skill_ids: Vec<String>,
    #[serde(default)]
    pub prefs: SessionRuntimePrefs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_injected_prefs: Option<SessionRuntimePrefs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_injected_reader_path: Option<String>,
    #[serde(default)]
    pub turns_since_refresh: u32,
    #[serde(default)]
    pub force_next_refresh: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DirectiveKind {
    DynamicContext {
        topic: String,
        body: String,
    },
    LazySkill {
        skill_id: String,
        name: String,
        body: String,
    },
    PhaseTransition {
        from: Option<WorkflowPhase>,
        to: WorkflowPhase,
        instructions: String,
    },
    PersonaHandoff {
        persona_id: String,
        name: String,
        system_prompt: String,
    },
    LoopCorrection {
        tool_name: String,
        consecutive_failures: u32,
        guidance: String,
    },
    PermissionUpdate {
        mode: String,
        reason: String,
    },
    AntiDriftRefresh {
        turn_count: u32,
        anchor_text: String,
    },
    PreferenceChange {
        summary: String,
    },
}

/// A single mid-conversation system directive appended without mutating the
/// static top-level `system_prompt`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemDirective {
    pub kind: DirectiveKind,
    /// Rendered high-priority directive text ready for wire serialization.
    pub content: String,
    /// When `true`, providers that support mid-conversation `role: "system"`
    /// emit this as a native system turn; others fold it into a cache-safe
    /// `<system-reminder>` user block.
    pub prefer_system_role: bool,
}

impl SystemDirective {
    /// Returns `true` when this directive is emitted *inside* an active tool
    /// loop (after `function_result` / `role: "tool"`). In-loop directives
    /// MUST be serialized as `<system-reminder>` user messages rather than
    /// `role: "system"` so Gemini Interactions / proxies never see a
    /// `system_input` immediately following `function_result`.
    pub fn is_in_loop(&self) -> bool {
        matches!(
            self.kind,
            DirectiveKind::LoopCorrection { .. } | DirectiveKind::PermissionUpdate { .. }
        )
    }

    pub fn dynamic_context(topic: impl Into<String>, body: impl Into<String>) -> Self {
        let topic = topic.into();
        let body = body.into();
        let content = format!(
            "<dynamic-context topic=\"{}\">\n{}\n</dynamic-context>",
            topic,
            body.trim()
        );
        Self {
            kind: DirectiveKind::DynamicContext { topic, body },
            content,
            prefer_system_role: true,
        }
    }

    pub fn lazy_skill(
        skill_id: impl Into<String>,
        name: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        let skill_id = skill_id.into();
        let name = name.into();
        let body = body.into();
        let content = format!(
            "<lazy-skill id=\"{}\" name=\"{}\">\n{}\n</lazy-skill>",
            skill_id,
            name,
            body.trim()
        );
        Self {
            kind: DirectiveKind::LazySkill {
                skill_id,
                name,
                body,
            },
            content,
            prefer_system_role: true,
        }
    }

    pub fn phase_transition(
        from: Option<WorkflowPhase>,
        to: WorkflowPhase,
        instructions: impl Into<String>,
    ) -> Self {
        let instructions = instructions.into();
        let from_str = from.map(|p| p.as_str()).unwrap_or("none");
        let content = format!(
            "<phase-transition from=\"{}\" to=\"{}\">\n{}\n</phase-transition>",
            from_str,
            to.as_str(),
            instructions.trim()
        );
        Self {
            kind: DirectiveKind::PhaseTransition {
                from,
                to,
                instructions,
            },
            content,
            prefer_system_role: true,
        }
    }

    pub fn persona_handoff(
        persona_id: impl Into<String>,
        name: impl Into<String>,
        system_prompt: impl Into<String>,
    ) -> Self {
        let persona_id = persona_id.into();
        let name = name.into();
        let system_prompt = system_prompt.into();
        let content = format!(
            "<persona-handoff id=\"{}\" name=\"{}\">\nYou are now taking over this conversation in-thread as **{}**. Preserve all prior context and history, and immediately adopt the following persona instructions:\n\n{}\n</persona-handoff>",
            persona_id,
            name,
            name,
            system_prompt.trim()
        );
        Self {
            kind: DirectiveKind::PersonaHandoff {
                persona_id,
                name,
                system_prompt,
            },
            content,
            prefer_system_role: true,
        }
    }

    pub fn loop_correction(tool_name: impl Into<String>, consecutive_failures: u32) -> Self {
        let tool_name = tool_name.into();
        let guidance = format!(
            "Tool `{}` has failed {} consecutive times with similar errors. Stop repeating the same invocation pattern. Either switch to an alternative approach/tool, inspect the missing precondition first, or report the concrete blocker directly to the user.",
            tool_name, consecutive_failures
        );
        let content = format!(
            "<loop-correction tool=\"{}\" failures=\"{}\">\n{}\n</loop-correction>",
            tool_name, consecutive_failures, guidance
        );
        Self {
            kind: DirectiveKind::LoopCorrection {
                tool_name,
                consecutive_failures,
                guidance,
            },
            content,
            prefer_system_role: true,
        }
    }

    pub fn permission_update(mode: PermissionMode, reason: impl Into<String>) -> Self {
        let mode_str = format!("{:?}", mode);
        let reason = reason.into();
        let content = format!(
            "<permission-update mode=\"{}\">\n{}\n</permission-update>",
            mode_str,
            reason.trim()
        );
        Self {
            kind: DirectiveKind::PermissionUpdate {
                mode: mode_str,
                reason,
            },
            content,
            prefer_system_role: true,
        }
    }

    pub fn anti_drift_refresh(turn_count: u32, anchor_text: impl Into<String>) -> Self {
        let anchor_text = anchor_text.into();
        let content = format!(
            "<instruction-refresh turns=\"{}\">\nLong-conversation alignment reminder — continue strictly following these core instructions and constraints:\n\n{}\n</instruction-refresh>",
            turn_count,
            anchor_text.trim()
        );
        Self {
            kind: DirectiveKind::AntiDriftRefresh {
                turn_count,
                anchor_text,
            },
            content,
            prefer_system_role: true,
        }
    }

    pub fn preference_change(summary: impl Into<String>) -> Self {
        let summary = summary.into();
        let content = format!(
            "<runtime-preferences>\nThe user updated active session preferences effective immediately for this and subsequent turns:\n{}\n</runtime-preferences>",
            summary.trim()
        );
        Self {
            kind: DirectiveKind::PreferenceChange { summary },
            content,
            prefer_system_role: true,
        }
    }
}

/// Render a batch of directives as a single `<system-reminder>` block for
/// providers that do not accept mid-conversation `role: "system"` turns.
pub fn render_directives_as_reminder(directives: &[SystemDirective]) -> Option<String> {
    let parts: Vec<&str> = directives
        .iter()
        .map(|d| d.content.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        return None;
    }
    Some(format!(
        "<system-reminder>\n{}\n</system-reminder>",
        parts.join("\n\n")
    ))
}

/// Compute a concise diff description when runtime preferences or Reader focus
/// change compared to the last injected snapshot. Returns `None` if nothing changed.
pub fn diff_runtime_prefs(
    prev: Option<&SessionRuntimePrefs>,
    next: &SessionRuntimePrefs,
    reader_focus: Option<&ReaderFocusContext>,
    prev_reader_path: Option<&str>,
) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    let prev_style = prev.and_then(|p| p.style.as_deref());
    if prev_style != next.style.as_deref() {
        let desc = match next.style.as_deref() {
            Some("concise") => "Concise bullet-point answers; skip filler and get straight to the conclusion.",
            Some("detailed") => "Detailed explanations with step-by-step reasoning and concrete examples.",
            Some("strict") => "Strict engineering/analytical tone; verify edge cases and state assumptions explicitly.",
            _ => "Default balanced response style.",
        };
        lines.push(format!("- Response style: {desc}"));
    }

    let prev_lang = prev.and_then(|p| p.language.as_deref());
    if prev_lang != next.language.as_deref() {
        let desc = match next.language.as_deref() {
            Some("zh-CN") => "Always reply in Simplified Chinese (简体中文).",
            Some("en-US") => "Always reply in English.",
            Some("ja-JP") => "Always reply in Japanese (日本語).",
            _ => "Match the user's message language automatically.",
        };
        lines.push(format!("- Language: {desc}"));
    }

    let prev_fmt = prev.and_then(|p| p.output_format.as_deref());
    if prev_fmt != next.output_format.as_deref() {
        let desc = match next.output_format.as_deref() {
            Some("markdown_structured") => "Use clear Markdown headings, tables, and structured sections.",
            Some("bullet_points") => "Prefer compact bullet lists over long prose paragraphs.",
            Some("json_friendly") => "Keep structured data clean and easy to parse (prefer fenced JSON when outputting data).",
            _ => "Default natural output formatting.",
        };
        lines.push(format!("- Output format: {desc}"));
    }

    if next.sync_reader_focus {
        if let Some(focus) = reader_focus {
            let path = focus.path.trim();
            let selection = focus
                .selection
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let heading = focus
                .heading
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if !path.is_empty() && (prev_reader_path != Some(path) || selection.is_some()) {
                let mut item = format!("- Active Reader focus file: `{path}`");
                if let Some(h) = heading {
                    item.push_str(&format!(" (section: {h})"));
                }
                if let Some(sel) = selection {
                    let snippet: String = sel.chars().take(600).collect();
                    item.push_str(&format!("\n  Selected excerpt:\n  > {}", snippet.replace('\n', "\n  > ")));
                }
                lines.push(item);
            }
        }
    }

    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

/// Build the anti-drift anchor text according to [`AntiDriftConfig`].
pub fn build_anti_drift_anchor(
    base_system_prompt: &str,
    config: &AntiDriftConfig,
) -> Option<String> {
    let custom = config.custom_prompt.trim();
    let auto = extract_core_constraints(base_system_prompt);

    let combined = match config.mode {
        AntiDriftMode::Custom => {
            if custom.is_empty() {
                auto
            } else {
                custom.to_string()
            }
        }
        AntiDriftMode::AutoExtract => auto,
        AntiDriftMode::Both => match (auto.is_empty(), custom.is_empty()) {
            (true, true) => String::new(),
            (false, true) => auto,
            (true, false) => custom.to_string(),
            (false, false) => format!("{auto}\n\n[User Anchor]\n{custom}"),
        },
    };

    let trimmed = combined.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Extract a compact summary of high-signal lines from the static system prompt
/// (capped at ~800 chars so anti-drift refresh stays cheap).
fn extract_core_constraints(base_system_prompt: &str) -> String {
    let trimmed = base_system_prompt.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut picked: Vec<&str> = Vec::new();
    let mut char_budget = 0usize;
    for line in trimmed.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with("```") {
            continue;
        }
        let len = l.chars().count();
        if char_budget + len > 800 && !picked.is_empty() {
            break;
        }
        picked.push(l);
        char_budget += len + 1;
        if picked.len() >= 10 {
            break;
        }
    }
    picked.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_runtime_prefs_emits_only_changes() {
        let mut p1 = SessionRuntimePrefs::default();
        assert!(diff_runtime_prefs(None, &p1, None, None).is_none());

        p1.style = Some("concise".into());
        let diff = diff_runtime_prefs(None, &p1, None, None).unwrap();
        assert!(diff.contains("Concise"));
        assert!(diff_runtime_prefs(Some(&p1), &p1, None, None).is_none());

        let mut p2 = p1.clone();
        p2.language = Some("zh-CN".into());
        p2.sync_reader_focus = true;
        let focus = ReaderFocusContext {
            path: "chapters/ch03.md".into(),
            selection: Some("important paragraph".into()),
            heading: Some("Chapter 3".into()),
        };
        let diff2 = diff_runtime_prefs(Some(&p1), &p2, Some(&focus), None).unwrap();
        assert!(diff2.contains("Simplified Chinese"));
        assert!(diff2.contains("chapters/ch03.md"));
        assert!(diff2.contains("important paragraph"));
    }

    #[test]
    fn anti_drift_anchor_respects_mode() {
        let base = "You are a careful editor.\nNever fabricate citations.";
        let cfg_custom = AntiDriftConfig {
            mode: AntiDriftMode::Custom,
            custom_prompt: "Always reply with bullet points.".into(),
            ..Default::default()
        };
        assert_eq!(
            build_anti_drift_anchor(base, &cfg_custom).as_deref(),
            Some("Always reply with bullet points.")
        );

        let cfg_both = AntiDriftConfig {
            mode: AntiDriftMode::Both,
            custom_prompt: "Keep answers under 200 words.".into(),
            ..Default::default()
        };
        let both = build_anti_drift_anchor(base, &cfg_both).unwrap();
        assert!(both.contains("careful editor"));
        assert!(both.contains("Keep answers under 200 words."));
    }

    #[test]
    fn render_directives_wraps_in_system_reminder() {
        let d = SystemDirective::loop_correction("Edit", 3);
        let rendered = render_directives_as_reminder(&[d]).unwrap();
        assert!(rendered.starts_with("<system-reminder>"));
        assert!(rendered.contains("<loop-correction tool=\"Edit\" failures=\"3\">"));
    }
}
