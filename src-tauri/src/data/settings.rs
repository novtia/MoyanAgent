use rusqlite::params;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

use crate::data::db::DbConn;
use crate::error::{AppError, AppResult};

pub const KEY_API_KEY: &str = "api_key";
pub const KEY_ENDPOINT: &str = "endpoint";
pub const KEY_MODEL: &str = "model";
pub const KEY_ACTIVE_PROVIDER_ID: &str = "active_provider_id";
pub const KEY_MODEL_SERVICES: &str = "model_services";
pub const KEY_QUICK_MODEL_PROVIDER_ID: &str = "quick_model_provider_id";
pub const KEY_QUICK_MODEL: &str = "quick_model";
pub const KEY_QUICK_MODEL_PROMPT: &str = "quick_model_prompt";
pub const KEY_DEFAULT_RATIO: &str = "default_aspect_ratio";
pub const KEY_DEFAULT_SIZE: &str = "default_image_size";
pub const KEY_DEFAULT_THINKING_ENABLED: &str = "default_thinking_enabled";
pub const KEY_DEFAULT_THINKING_EFFORT: &str = "default_thinking_effort";
pub const KEY_SYSTEM_PROMPT: &str = "system_prompt";
pub const KEY_TEMPERATURE: &str = "temperature";
pub const KEY_TOP_P: &str = "top_p";
pub const KEY_MAX_TOKENS: &str = "max_tokens";
pub const KEY_FREQ_PENALTY: &str = "frequency_penalty";
pub const KEY_PRES_PENALTY: &str = "presence_penalty";
pub const KEY_HISTORY_TURNS: &str = "history_turns";
pub const KEY_WEB_SEARCH_ENABLED: &str = "web_search_enabled";
pub const KEY_WEB_SEARCH_BACKEND: &str = "web_search_backend";
pub const KEY_WEB_SEARCH_LOCAL_ENGINE: &str = "web_search_local_engine";
pub const KEY_WEB_SEARCH_MAX_RESULTS: &str = "web_search_max_results";
pub const KEY_WEB_SEARCH_PROVIDERS: &str = "web_search_providers";
pub const KEY_AUTO_BACKUP_ENABLED: &str = "auto_backup_enabled";
pub const KEY_AUTO_BACKUP_DIR: &str = "auto_backup_dir";
pub const KEY_AUTO_BACKUP_CHAT_INTERVAL_MINUTES: &str = "auto_backup_chat_interval_minutes";
pub const KEY_AUTO_BACKUP_CONFIG_KEEP: &str = "auto_backup_config_keep";
pub const KEY_AUTO_BACKUP_CHAT_KEEP: &str = "auto_backup_chat_keep";
pub const KEY_ENABLED_SKILL_IDS: &str = "enabled_skill_ids";
pub const KEY_DISABLED_TOOLS: &str = "disabled_tools";
pub const KEY_TOOL_DESCRIPTIONS: &str = "tool_descriptions";
pub const KEY_FORCED_TOOLS: &str = "forced_tools";
pub const KEY_DISABLED_AGENTS: &str = "disabled_agents";
pub const KEY_CREATE_DOC_ECHO_CONTENT: &str = "create_doc_echo_content";
pub const KEY_EDIT_REPLACE_ALL_DEFAULT: &str = "edit_replace_all_default";
pub const KEY_READ_PARAGRAPH_LABELS: &str = "read_paragraph_labels";
pub const KEY_READER_FIRST_LINE_INDENT: &str = "reader_first_line_indent";
pub const KEY_READER_PARAGRAPH_SPACING: &str = "reader_paragraph_spacing";
pub const KEY_HTTP_PROXY_ENABLED: &str = "http_proxy_enabled";
pub const KEY_HTTP_PROXY_URL: &str = "http_proxy_url";
pub const KEY_AGENT_LOOP_MAX_RETRIES: &str = "agent_loop_max_retries";
pub const KEY_ANTI_DRIFT_CONFIG: &str = "anti_drift_config";
pub const KEY_ANTI_LOOP_MAX_FAILURES: &str = "anti_loop_max_consecutive_failures";
pub const KEY_NOVELAI: &str = "novelai";
pub const KEY_REWRITE: &str = "rewrite";

/// Built-in system prompt for the quick model when it names a session.
///
/// The user message often *starts* with a serialized file mention
/// (`@"C:\\Users\\…\\大纲.md"#P003`); a model told only to "summarize the
/// message" echoes that path back as the title. The prompt therefore forbids
/// paths outright and says what a file reference means instead. Editable under
/// Settings → Default model; an empty stored value restores this text.
pub const DEFAULT_TITLE_SYSTEM_PROMPT: &str = "\
你是「会话标题助手」，只负责给一段对话起一个简短的标题。

规则：
1. 标题概括用户这条消息想做的事（意图或主题），不超过 12 个汉字；如果消息是英文，不超过 6 个单词。
2. 标题里绝对不能出现文件路径、盘符（如 C:\\）、反斜杠、扩展名（.md、.txt 等）、`@` 引用、网址，或 `#P003` 这类段落标记。消息里的文件引用只说明用户在处理哪份文档；需要时用文档名（不含后缀）代指，例如「大纲」「第一章」。
3. 不要照抄用户原话的开头，不要以「帮我」「请」「关于」开头。用名词短语或动宾短语，例如「后续三章大纲设计」「润色第一章开头」。
4. 用户用什么语言写，标题就用什么语言。
5. 必须调用 SetSessionTitle 工具提交标题，且只调用一次；不要用文字回复，不做任何解释。工具参数 title 里只放标题本身：不加引号、书名号、句号、序号，不加「标题：」之类前缀。

示例：
用户：@\"C:\\\\Users\\\\Administrator\\\\Documents\\\\MoYanAgent\\\\Project\\\\杂文\\\\大纲.md\" 设计后续 3 章的大纲
调用：SetSessionTitle(title = \"后续三章大纲设计\")
用户：把第二段改得更口语一点
调用：SetSessionTitle(title = \"第二段口语化润色\")";

pub const DEFAULT_HISTORY_TURNS: i64 = 10;
pub const DEFAULT_AGENT_LOOP_MAX_RETRIES: i64 = 3;
pub const MAX_AGENT_LOOP_MAX_RETRIES: i64 = 20;
pub const DEFAULT_ANTI_LOOP_MAX_FAILURES: u32 = 3;
pub const MAX_ANTI_LOOP_MAX_FAILURES: u32 = 12;
pub const DEFAULT_AUTO_BACKUP_CHAT_INTERVAL_MINUTES: i64 = 30;
pub const DEFAULT_AUTO_BACKUP_CONFIG_KEEP: i64 = 14;
pub const DEFAULT_AUTO_BACKUP_CHAT_KEEP: i64 = 48;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelParamSettings {
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub max_tokens: Option<i64>,
    pub frequency_penalty: Option<f64>,
    pub presence_penalty: Option<f64>,
    /// When `Some(true)`, request extended reasoning where the provider
    /// supports it (OpenAI: `reasoning_effort`; Claude: `output_config.effort`).
    #[serde(default)]
    pub thinking_enabled: Option<bool>,
    /// Provider-specific effort level, e.g. `low` / `medium` / `high` / `max`.
    /// When enabled and unset, backends default to `high`.
    #[serde(default)]
    pub thinking_effort: Option<String>,
    /// Writer the model should imitate. Only sent to Echo
    /// (`echo.fulcrum.inc`), which rejects requests without it.
    #[serde(default)]
    pub persona: Option<String>,
    /// Whether `/NSFW` file-reading input mode is enabled on this session
    /// (user input is written to `input.txt` and read by the model via `ReadUserInput`).
    #[serde(default, alias = "nsfwInputMode")]
    pub nsfw_input_mode: bool,
}

impl ModelParamSettings {
    /// Trimmed, non-empty persona name.
    pub fn resolved_persona(&self) -> Option<String> {
        self.persona
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    /// Effort string to send upstream when thinking is enabled.
    pub fn resolved_thinking_effort(&self) -> Option<String> {
        if !self.thinking_enabled.unwrap_or(false) {
            return None;
        }
        let effort = self
            .thinking_effort
            .as_ref()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Some(effort.unwrap_or_else(|| "high".into()))
    }
}

impl Default for ModelParamSettings {
    fn default() -> Self {
        Self {
            temperature: None,
            top_p: None,
            max_tokens: None,
            frequency_penalty: None,
            presence_penalty: None,
            thinking_enabled: None,
            thinking_effort: None,
            persona: None,
            nsfw_input_mode: false,
        }
    }
}

/// Per-1M-token rates for cost estimates (same unit as the usage page).
/// JSON keys match the frontend / usage store (`inputPer1M`, …).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelPricing {
    #[serde(
        default,
        rename = "inputPer1M",
        skip_serializing_if = "Option::is_none"
    )]
    pub input_per_1m: Option<f64>,
    #[serde(
        default,
        rename = "outputPer1M",
        skip_serializing_if = "Option::is_none"
    )]
    pub output_per_1m: Option<f64>,
    #[serde(
        default,
        rename = "cacheReadPer1M",
        skip_serializing_if = "Option::is_none"
    )]
    pub cache_read_per_1m: Option<f64>,
    #[serde(
        default,
        rename = "cacheWritePer1M",
        skip_serializing_if = "Option::is_none"
    )]
    pub cache_write_per_1m: Option<f64>,
}

impl ModelPricing {
    pub fn is_empty(&self) -> bool {
        self.input_per_1m.is_none()
            && self.output_per_1m.is_none()
            && self.cache_read_per_1m.is_none()
            && self.cache_write_per_1m.is_none()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelServiceModel {
    pub id: String,
    pub name: String,
    pub group: String,
    pub capabilities: Vec<String>,
    /// Max context window (tokens) when known; persisted for user-defined models in settings JSON.
    #[serde(default)]
    pub context_window: Option<i64>,
    /// Max completion / output tokens when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<i64>,
    /// Optional per-1M rates used by the usage cost estimate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<ModelPricing>,
    /// Input modalities from upstream catalogs (text|image|file|…).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_modalities: Option<Vec<String>>,
    /// Output modalities from upstream catalogs (text|image|video|…).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_modalities: Option<Vec<String>>,
    /// OpenRouter `provider.only` slugs. Empty / omitted ⇒ automatic routing.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        alias = "routeProviders"
    )]
    pub route_providers: Vec<String>,
}

fn default_enabled() -> bool {
    true
}

fn default_provider_sdk() -> String {
    crate::ai::providers::OPENAI_SDK.into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelProvider {
    pub id: String,
    pub name: String,
    #[serde(default = "default_provider_sdk")]
    pub sdk: String,
    #[serde(default)]
    pub avatar: String,
    pub endpoint: String,
    pub api_key: String,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// When true and SDK is `openai-responses` on a Volcengine endpoint,
    /// use explicit Session caching (`caching` + `previous_response_id`).
    #[serde(default)]
    pub context_cache_enabled: bool,
    /// Vertex `safetySettings` harm-block level: `off` / `none` / `high` /
    /// `medium` / `low`. `None` omits the field so Vertex uses its default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safety_threshold: Option<String>,
    /// Vertex PayGo tier: `priority` (provisioned throughput first, spill over
    /// to Priority PayGo) or `priority_only`. `None` is Standard PayGo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paygo: Option<String>,
    /// When true and SDK is `vertex`, route chat and agent calls through
    /// Vertex AI Batch Prediction (`batchPredictionJobs`).
    #[serde(default)]
    pub batch_mode: bool,
    /// GCS bucket / prefix used for Vertex batch input & output JSONL
    /// (e.g. `gs://my-bucket/moyan-batch`).
    #[serde(default)]
    pub batch_gcs_bucket: String,
    /// llama-server executable. Used by the local SDK start button.
    #[serde(default)]
    pub local_server_exe: String,
    /// GGUF file the local start button loads.
    #[serde(default)]
    pub local_model_path: String,
    /// llama-server `-c`: tokens of context. 0 or less means the default.
    #[serde(default)]
    pub local_context_size: i64,
    pub models: Vec<ModelServiceModel>,
}

/// Holds the passage, rewrite3's analysis (3-4k tokens) and the rewritten body.
pub const DEFAULT_LOCAL_CONTEXT_SIZE: i64 = 16384;
pub const DEFAULT_LOCAL_SERVER_EXE: &str = r"D:\AI\llama.cpp\b12408\llama-server.exe";
pub const DEFAULT_LOCAL_MODEL_PATH: &str =
    r"D:\AI\models\rewrite2-27b-iq4xs\rewrite2-27b-IQ4_XS.gguf";

impl ModelProvider {
    /// OpenRouter routing slugs configured for `model_id`. Empty ⇒ auto.
    pub fn route_providers_for(&self, model_id: &str) -> Vec<String> {
        self.models
            .iter()
            .find(|m| m.id.trim() == model_id.trim())
            .map(|m| normalize_route_provider_slugs(&m.route_providers))
            .unwrap_or_default()
    }

    /// Canonical Vertex safety level to send on `generateContent`.
    pub fn vertex_safety_threshold(&self) -> Option<String> {
        if crate::ai::providers::normalize_sdk(&self.sdk) != crate::ai::providers::VERTEX_SDK {
            return None;
        }
        normalize_vertex_safety_threshold(self.safety_threshold.as_deref())
    }

    /// Canonical Vertex PayGo mode, sent as `X-Vertex-AI-LLM-*` headers.
    pub fn vertex_paygo(&self) -> Option<String> {
        if crate::ai::providers::normalize_sdk(&self.sdk) != crate::ai::providers::VERTEX_SDK {
            return None;
        }
        normalize_vertex_paygo(self.paygo.as_deref())
    }

    /// Whether Vertex AI Batch Prediction mode is enabled for this provider.
    pub fn vertex_batch_mode(&self) -> bool {
        crate::ai::providers::normalize_sdk(&self.sdk) == crate::ai::providers::VERTEX_SDK
            && self.batch_mode
    }
}

pub(crate) fn normalize_vertex_safety_threshold(raw: Option<&str>) -> Option<String> {
    let t = raw?.trim().to_ascii_lowercase();
    if t.is_empty() || t == "default" {
        return None;
    }
    Some(
        match t.as_str() {
            "off" => "off",
            "none" | "block_none" => "none",
            "high" | "block_only_high" => "high",
            "medium" | "block_medium_and_above" => "medium",
            "low" | "block_low_and_above" => "low",
            _ => return None,
        }
        .to_string(),
    )
}

pub(crate) fn normalize_vertex_paygo(raw: Option<&str>) -> Option<String> {
    let t = raw?.trim().to_ascii_lowercase().replace('-', "_");
    if t.is_empty() || t == "default" || t == "standard" || t == "off" {
        return None;
    }
    Some(
        match t.as_str() {
            "priority" | "spillover" => "priority",
            "priority_only" | "shared" | "only" => "priority_only",
            _ => return None,
        }
        .to_string(),
    )
}

#[cfg(test)]
mod paygo_tests {
    use super::normalize_vertex_paygo;

    #[test]
    fn vertex_paygo_aliases() {
        assert_eq!(normalize_vertex_paygo(None), None);
        assert_eq!(normalize_vertex_paygo(Some("")), None);
        assert_eq!(normalize_vertex_paygo(Some("standard")), None);
        assert_eq!(
            normalize_vertex_paygo(Some("priority")).as_deref(),
            Some("priority")
        );
        assert_eq!(
            normalize_vertex_paygo(Some("Priority-Only")).as_deref(),
            Some("priority_only")
        );
        assert_eq!(normalize_vertex_paygo(Some("nope")), None);
    }
}

fn normalize_tool_names(raw: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for s in raw {
        let t = s.trim();
        if t.is_empty() {
            continue;
        }
        if seen.insert(t.to_string()) {
            out.push(t.to_string());
        }
    }
    out
}

fn normalize_tool_descriptions(raw: BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (name, text) in raw {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let text = text.replace("\r\n", "\n").trim().to_string();
        if text.is_empty() {
            continue;
        }
        out.insert(name.to_string(), text);
    }
    out
}

pub fn read_create_doc_echo_content(conn: &DbConn) -> bool {
    conn.query_row(
        "SELECT value FROM settings WHERE key = ?1",
        params![KEY_CREATE_DOC_ECHO_CONTENT],
        |row| row.get::<_, String>(0),
    )
    .ok()
    .map(|v| v == "true" || v == "1")
    .unwrap_or(false)
}

pub fn read_edit_replace_all_default(conn: &DbConn) -> bool {
    conn.query_row(
        "SELECT value FROM settings WHERE key = ?1",
        params![KEY_EDIT_REPLACE_ALL_DEFAULT],
        |row| row.get::<_, String>(0),
    )
    .ok()
    .map(|v| v == "true" || v == "1")
    .unwrap_or(false)
}

pub fn read_paragraph_labels_enabled(conn: &DbConn) -> bool {
    conn.query_row(
        "SELECT value FROM settings WHERE key = ?1",
        params![KEY_READ_PARAGRAPH_LABELS],
        |row| row.get::<_, String>(0),
    )
    .ok()
    .map(|v| v == "true" || v == "1")
    .unwrap_or(false)
}

pub(crate) fn normalize_route_provider_slugs(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for s in raw {
        let t = s.trim();
        if t.is_empty() {
            continue;
        }
        if seen.insert(t.to_ascii_lowercase()) {
            out.push(t.to_string());
        }
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub api_key: String,
    pub endpoint: String,
    pub model: String,
    pub active_provider_id: String,
    pub model_services: Vec<ModelProvider>,
    /// Provider id of the "quick model" used for lightweight tasks such as
    /// auto-generating session titles. Empty means unset.
    #[serde(default)]
    pub quick_model_provider_id: String,
    /// Model id of the "quick model". Empty means unset.
    #[serde(default)]
    pub quick_model: String,
    /// System prompt the quick model uses when naming a session. Empty means
    /// the built-in prompt (`DEFAULT_TITLE_SYSTEM_PROMPT`); `read` always fills it in.
    #[serde(default)]
    pub quick_model_prompt: String,
    pub default_aspect_ratio: String,
    pub default_image_size: String,
    /// Global default for the composer thinking toggle (reasoning models only).
    #[serde(default)]
    pub default_thinking_enabled: bool,
    /// Global default reasoning effort; empty means provider default (high).
    #[serde(default)]
    pub default_thinking_effort: String,
    pub system_prompt: String,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub max_tokens: Option<i64>,
    pub frequency_penalty: Option<f64>,
    pub presence_penalty: Option<f64>,
    /// Number of prior messages (user + assistant, oldest dropped first)
    /// to include as multi-turn context. 0 disables history.
    pub history_turns: i64,
    /// Master switch for the web-search tools/command.
    #[serde(default = "default_web_search_enabled")]
    pub web_search_enabled: bool,
    /// Active search backend: `local` or an API provider kind.
    #[serde(default = "default_web_search_backend")]
    pub web_search_backend: String,
    /// Engine used by the local scraper: `duckduckgo` | `bing`.
    #[serde(default = "default_web_search_local_engine")]
    pub web_search_local_engine: String,
    /// Default number of hits to return.
    #[serde(default = "default_web_search_max_results")]
    pub web_search_max_results: i64,
    /// Configured API search providers.
    #[serde(default)]
    pub web_search_providers: Vec<crate::ai::search::WebSearchProviderConfig>,
    /// Master switch for modular auto-backup.
    #[serde(default)]
    pub auto_backup_enabled: bool,
    /// Custom backup root directory; empty means `{data_dir}/backups`.
    #[serde(default)]
    pub auto_backup_dir: String,
    /// Chat-module auto-backup interval in minutes (15 / 30 / 60 recommended).
    #[serde(default = "default_auto_backup_chat_interval_minutes")]
    pub auto_backup_chat_interval_minutes: i64,
    /// How many config/usage auto-backups to retain.
    #[serde(default = "default_auto_backup_config_keep")]
    pub auto_backup_config_keep: i64,
    /// How many chat auto-backups to retain.
    #[serde(default = "default_auto_backup_chat_keep")]
    pub auto_backup_chat_keep: i64,
    /// Skill ids the user has enabled for @ mention and optional auto-inject.
    #[serde(default)]
    pub enabled_skill_ids: Vec<String>,
    /// Tool names denied for every agent. Empty means all registered tools stay available.
    #[serde(default)]
    pub disabled_tools: Vec<String>,
    /// Per-tool description overrides sent to the model. Missing / empty
    /// values keep the built-in [`crate::ai::agent::tools::ToolSpec::description`].
    #[serde(default)]
    pub tool_descriptions: BTreeMap<String, String>,
    /// Tool names forced on the opening Vertex turn (`ANY` allow-list).
    /// Empty means the model may call any available tool or answer in prose.
    #[serde(default)]
    pub forced_tools: Vec<String>,
    /// Agent types (built-in or custom) that the `Agent` tool must not dispatch.
    #[serde(default)]
    pub disabled_agents: Vec<String>,
    /// When true, CreateDoc echoes the written body in the tool result.
    #[serde(default)]
    pub create_doc_echo_content: bool,
    /// When true, Edit treats a missing `replace_all` as true.
    #[serde(default)]
    pub edit_replace_all_default: bool,
    /// When true, Read prefixes each returned line with `[P001]`.
    #[serde(default)]
    pub read_paragraph_labels: bool,
    /// Reader toolbar: two full-width spaces at the start of each prose paragraph.
    #[serde(default = "default_reader_format_enabled")]
    pub reader_first_line_indent: bool,
    /// Reader toolbar: a blank line between adjacent prose paragraphs.
    #[serde(default = "default_reader_format_enabled")]
    pub reader_paragraph_spacing: bool,
    /// Master switch for the outbound HTTP/SOCKS proxy.
    #[serde(default)]
    pub http_proxy_enabled: bool,
    /// Proxy URL, e.g. `http://127.0.0.1:7890` or `socks5://127.0.0.1:7891`.
    #[serde(default)]
    pub http_proxy_url: String,
    /// Maximum retries inside the agent loop when a turn hits HTTP 429 / rate-limit errors.
    /// 0 disables agent-loop retries.
    #[serde(default = "default_agent_loop_max_retries")]
    pub agent_loop_max_retries: i64,
    /// Global defaults for long-conversation anti-drift / instruction refresh.
    #[serde(default)]
    pub anti_drift: crate::ai::agent::core::directive::AntiDriftConfig,
    /// Consecutive failures of the same tool before injecting an anti-loop
    /// corrective system directive (0 disables anti-loop injection).
    #[serde(default = "default_anti_loop_max_failures")]
    pub anti_loop_max_consecutive_failures: u32,
    /// NovelAI image-generation tool credentials and default parameters.
    #[serde(default)]
    pub novelai: crate::ai::nai::NovelAiSettings,
    /// Reader rewrite / expand prompts and sampling parameters.
    #[serde(default)]
    pub rewrite: crate::ai::rewrite_config::RewriteSettings,
}

fn default_web_search_enabled() -> bool {
    true
}

fn default_anti_loop_max_failures() -> u32 {
    DEFAULT_ANTI_LOOP_MAX_FAILURES
}

fn default_reader_format_enabled() -> bool {
    true
}

fn default_web_search_backend() -> String {
    "local".into()
}

fn default_web_search_local_engine() -> String {
    "duckduckgo".into()
}

fn default_web_search_max_results() -> i64 {
    crate::ai::search::DEFAULT_MAX_RESULTS
}

fn default_auto_backup_chat_interval_minutes() -> i64 {
    DEFAULT_AUTO_BACKUP_CHAT_INTERVAL_MINUTES
}

fn default_auto_backup_config_keep() -> i64 {
    DEFAULT_AUTO_BACKUP_CONFIG_KEEP
}

fn default_auto_backup_chat_keep() -> i64 {
    DEFAULT_AUTO_BACKUP_CHAT_KEEP
}

fn default_agent_loop_max_retries() -> i64 {
    DEFAULT_AGENT_LOOP_MAX_RETRIES
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            endpoint: String::new(),
            model: String::new(),
            active_provider_id: String::new(),
            model_services: Vec::new(),
            quick_model_provider_id: String::new(),
            quick_model: String::new(),
            quick_model_prompt: DEFAULT_TITLE_SYSTEM_PROMPT.to_string(),
            default_aspect_ratio: String::new(),
            default_image_size: String::new(),
            default_thinking_enabled: false,
            default_thinking_effort: String::new(),
            system_prompt: String::new(),
            temperature: None,
            top_p: None,
            max_tokens: None,
            frequency_penalty: None,
            presence_penalty: None,
            history_turns: DEFAULT_HISTORY_TURNS,
            web_search_enabled: default_web_search_enabled(),
            web_search_backend: default_web_search_backend(),
            web_search_local_engine: default_web_search_local_engine(),
            web_search_max_results: default_web_search_max_results(),
            web_search_providers: Vec::new(),
            auto_backup_enabled: false,
            auto_backup_dir: String::new(),
            auto_backup_chat_interval_minutes: default_auto_backup_chat_interval_minutes(),
            auto_backup_config_keep: default_auto_backup_config_keep(),
            auto_backup_chat_keep: default_auto_backup_chat_keep(),
            enabled_skill_ids: Vec::new(),
            disabled_tools: Vec::new(),
            tool_descriptions: BTreeMap::new(),
            forced_tools: Vec::new(),
            disabled_agents: Vec::new(),
            create_doc_echo_content: false,
            edit_replace_all_default: false,
            read_paragraph_labels: false,
            reader_first_line_indent: true,
            reader_paragraph_spacing: true,
            http_proxy_enabled: false,
            http_proxy_url: String::new(),
            agent_loop_max_retries: default_agent_loop_max_retries(),
            anti_drift: Default::default(),
            anti_loop_max_consecutive_failures: default_anti_loop_max_failures(),
            novelai: crate::ai::nai::NovelAiSettings::default(),
            rewrite: crate::ai::rewrite_config::RewriteSettings::default(),
        }
    }
}

/// Marker type for patch fields:
/// - field absent → `Unset` (don't touch persistent value)
/// - field present with `null` → `Set(None)` (clear stored value)
/// - field present with a value → `Set(Some(v))`
#[derive(Debug, Clone, Default)]
pub enum Patchable<T> {
    #[default]
    Unset,
    Set(Option<T>),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Patchable<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Patchable::Set(Option::<T>::deserialize(d)?))
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SettingsPatch {
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub active_provider_id: Option<String>,
    #[serde(default)]
    pub model_services: Option<Vec<ModelProvider>>,
    #[serde(default)]
    pub quick_model_provider_id: Option<String>,
    #[serde(default)]
    pub quick_model: Option<String>,
    #[serde(default)]
    pub quick_model_prompt: Option<String>,
    #[serde(default)]
    pub default_aspect_ratio: Option<String>,
    #[serde(default)]
    pub default_image_size: Option<String>,
    #[serde(default)]
    pub default_thinking_enabled: Option<bool>,
    #[serde(default)]
    pub default_thinking_effort: Option<String>,
    #[serde(default)]
    pub system_prompt: Option<String>,
    #[serde(default)]
    pub temperature: Patchable<f64>,
    #[serde(default)]
    pub top_p: Patchable<f64>,
    #[serde(default)]
    pub max_tokens: Patchable<i64>,
    #[serde(default)]
    pub frequency_penalty: Patchable<f64>,
    #[serde(default)]
    pub presence_penalty: Patchable<f64>,
    #[serde(default)]
    pub history_turns: Option<i64>,
    #[serde(default)]
    pub web_search_enabled: Option<bool>,
    #[serde(default)]
    pub web_search_backend: Option<String>,
    #[serde(default)]
    pub web_search_local_engine: Option<String>,
    #[serde(default)]
    pub web_search_max_results: Option<i64>,
    #[serde(default)]
    pub web_search_providers: Option<Vec<crate::ai::search::WebSearchProviderConfig>>,
    #[serde(default)]
    pub auto_backup_enabled: Option<bool>,
    #[serde(default)]
    pub auto_backup_dir: Option<String>,
    #[serde(default)]
    pub auto_backup_chat_interval_minutes: Option<i64>,
    #[serde(default)]
    pub auto_backup_config_keep: Option<i64>,
    #[serde(default)]
    pub auto_backup_chat_keep: Option<i64>,
    #[serde(default)]
    pub enabled_skill_ids: Option<Vec<String>>,
    #[serde(default)]
    pub disabled_tools: Option<Vec<String>>,
    #[serde(default)]
    pub tool_descriptions: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub forced_tools: Option<Vec<String>>,
    #[serde(default)]
    pub disabled_agents: Option<Vec<String>>,
    #[serde(default)]
    pub create_doc_echo_content: Option<bool>,
    #[serde(default)]
    pub edit_replace_all_default: Option<bool>,
    #[serde(default)]
    pub read_paragraph_labels: Option<bool>,
    #[serde(default)]
    pub reader_first_line_indent: Option<bool>,
    #[serde(default)]
    pub reader_paragraph_spacing: Option<bool>,
    #[serde(default)]
    pub http_proxy_enabled: Option<bool>,
    #[serde(default)]
    pub http_proxy_url: Option<String>,
    #[serde(default)]
    pub agent_loop_max_retries: Option<i64>,
    #[serde(default)]
    pub anti_drift: Option<crate::ai::agent::core::directive::AntiDriftConfig>,
    #[serde(default)]
    pub anti_loop_max_consecutive_failures: Option<u32>,
    #[serde(default)]
    pub novelai: Option<crate::ai::nai::NovelAiSettings>,
    #[serde(default)]
    pub rewrite: Option<crate::ai::rewrite_config::RewriteSettings>,
}

pub fn read(conn: &DbConn) -> AppResult<Settings> {
    let mut stmt = conn.prepare("SELECT key, value FROM settings")?;
    let rows = stmt.query_map(params![], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut s = Settings {
        default_aspect_ratio: "auto".into(),
        default_image_size: "auto".into(),
        ..Default::default()
    };
    let mut parsed_services: Option<Vec<ModelProvider>> = None;
    for r in rows {
        let (k, v) = r?;
        match k.as_str() {
            KEY_API_KEY => s.api_key = v,
            KEY_ENDPOINT => s.endpoint = v,
            KEY_MODEL => s.model = v,
            KEY_ACTIVE_PROVIDER_ID => s.active_provider_id = v,
            KEY_MODEL_SERVICES => {
                parsed_services = serde_json::from_str::<Vec<ModelProvider>>(&v).ok()
            }
            KEY_QUICK_MODEL_PROVIDER_ID => s.quick_model_provider_id = v,
            KEY_QUICK_MODEL => s.quick_model = v,
            // Empty keeps the built-in prompt (that is how
            // restore default is stored).
            KEY_QUICK_MODEL_PROMPT => {
                if !v.trim().is_empty() {
                    s.quick_model_prompt = v;
                }
            }
            KEY_DEFAULT_RATIO => s.default_aspect_ratio = v,
            KEY_DEFAULT_SIZE => s.default_image_size = v,
            KEY_DEFAULT_THINKING_ENABLED => s.default_thinking_enabled = v == "true" || v == "1",
            KEY_DEFAULT_THINKING_EFFORT => s.default_thinking_effort = v,
            KEY_SYSTEM_PROMPT => s.system_prompt = v,
            KEY_TEMPERATURE => s.temperature = parse_optional_f64(&v),
            KEY_TOP_P => s.top_p = parse_optional_f64(&v),
            KEY_MAX_TOKENS => s.max_tokens = parse_optional_i64(&v),
            KEY_FREQ_PENALTY => s.frequency_penalty = parse_optional_f64(&v),
            KEY_PRES_PENALTY => s.presence_penalty = parse_optional_f64(&v),
            KEY_HISTORY_TURNS => {
                if let Some(n) = parse_optional_i64(&v) {
                    s.history_turns = n.max(0);
                }
            }
            KEY_WEB_SEARCH_ENABLED => s.web_search_enabled = v == "true" || v == "1",
            KEY_WEB_SEARCH_BACKEND => {
                if !v.trim().is_empty() {
                    s.web_search_backend = v;
                }
            }
            KEY_WEB_SEARCH_LOCAL_ENGINE => {
                if !v.trim().is_empty() {
                    s.web_search_local_engine = v;
                }
            }
            KEY_WEB_SEARCH_MAX_RESULTS => {
                if let Some(n) = parse_optional_i64(&v) {
                    s.web_search_max_results = n.clamp(1, crate::ai::search::MAX_RESULTS_CAP);
                }
            }
            KEY_WEB_SEARCH_PROVIDERS => {
                if let Ok(list) =
                    serde_json::from_str::<Vec<crate::ai::search::WebSearchProviderConfig>>(&v)
                {
                    s.web_search_providers = list;
                }
            }
            KEY_AUTO_BACKUP_ENABLED => s.auto_backup_enabled = v == "true" || v == "1",
            KEY_AUTO_BACKUP_DIR => s.auto_backup_dir = v,
            KEY_AUTO_BACKUP_CHAT_INTERVAL_MINUTES => {
                if let Some(n) = parse_optional_i64(&v) {
                    s.auto_backup_chat_interval_minutes = n.clamp(5, 24 * 60);
                }
            }
            KEY_AUTO_BACKUP_CONFIG_KEEP => {
                if let Some(n) = parse_optional_i64(&v) {
                    s.auto_backup_config_keep = n.clamp(1, 365);
                }
            }
            KEY_AUTO_BACKUP_CHAT_KEEP => {
                if let Some(n) = parse_optional_i64(&v) {
                    s.auto_backup_chat_keep = n.clamp(1, 1000);
                }
            }
            KEY_ENABLED_SKILL_IDS => {
                if let Ok(list) = serde_json::from_str::<Vec<String>>(&v) {
                    s.enabled_skill_ids = list
                        .into_iter()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                }
            }
            KEY_DISABLED_TOOLS => {
                if let Ok(list) = serde_json::from_str::<Vec<String>>(&v) {
                    s.disabled_tools = normalize_tool_names(list);
                }
            }
            KEY_TOOL_DESCRIPTIONS => {
                if let Ok(map) = serde_json::from_str::<BTreeMap<String, String>>(&v) {
                    s.tool_descriptions = normalize_tool_descriptions(map);
                }
            }
            KEY_FORCED_TOOLS => {
                if let Ok(list) = serde_json::from_str::<Vec<String>>(&v) {
                    s.forced_tools = normalize_tool_names(list);
                }
            }
            KEY_DISABLED_AGENTS => {
                if let Ok(list) = serde_json::from_str::<Vec<String>>(&v) {
                    s.disabled_agents = normalize_tool_names(list);
                }
            }
            KEY_CREATE_DOC_ECHO_CONTENT => s.create_doc_echo_content = v == "true" || v == "1",
            KEY_EDIT_REPLACE_ALL_DEFAULT => s.edit_replace_all_default = v == "true" || v == "1",
            KEY_READ_PARAGRAPH_LABELS => s.read_paragraph_labels = v == "true" || v == "1",
            KEY_READER_FIRST_LINE_INDENT => s.reader_first_line_indent = v == "true" || v == "1",
            KEY_READER_PARAGRAPH_SPACING => s.reader_paragraph_spacing = v == "true" || v == "1",
            KEY_HTTP_PROXY_ENABLED => s.http_proxy_enabled = v == "true" || v == "1",
            KEY_HTTP_PROXY_URL => s.http_proxy_url = v,
            KEY_AGENT_LOOP_MAX_RETRIES => {
                if let Some(n) = parse_optional_i64(&v) {
                    s.agent_loop_max_retries = n.clamp(0, MAX_AGENT_LOOP_MAX_RETRIES);
                }
            }
            KEY_ANTI_DRIFT_CONFIG => {
                if let Ok(cfg) = serde_json::from_str::<
                    crate::ai::agent::core::directive::AntiDriftConfig,
                >(&v)
                {
                    s.anti_drift = cfg.normalized();
                }
            }
            KEY_ANTI_LOOP_MAX_FAILURES => {
                if let Ok(n) = v.trim().parse::<u32>() {
                    s.anti_loop_max_consecutive_failures = n.min(MAX_ANTI_LOOP_MAX_FAILURES);
                }
            }
            KEY_NOVELAI => {
                if let Ok(cfg) = serde_json::from_str::<crate::ai::nai::NovelAiSettings>(&v) {
                    s.novelai = crate::ai::nai::normalize_settings(cfg);
                }
            }
            KEY_REWRITE => {
                if let Ok(cfg) =
                    serde_json::from_str::<crate::ai::rewrite_config::RewriteSettings>(&v)
                {
                    s.rewrite = crate::ai::rewrite_config::normalize_settings(cfg);
                }
            }
            _ => {}
        }
    }
    s.model_services = normalize_services(merge_builtin_services(
        conn,
        parsed_services.unwrap_or_default(),
    )?);
    crate::data::llm_catalog::apply_route_provider_overlay(conn, &mut s.model_services)?;
    if s.active_provider_id.trim().is_empty()
        || !s
            .model_services
            .iter()
            .any(|p| p.id == s.active_provider_id)
    {
        s.active_provider_id = s
            .model_services
            .first()
            .map(|p| p.id.clone())
            .unwrap_or_default();
    }
    if !s.active_provider_id.is_empty() {
        let cur_ok = s
            .model_services
            .iter()
            .find(|p| p.id == s.active_provider_id)
            .map(|p| p.enabled)
            .unwrap_or(false);
        if !cur_ok {
            if let Some(p) = s.model_services.iter().find(|p| p.enabled) {
                s.active_provider_id = p.id.clone();
            }
        }
    }
    if let Some((endpoint, api_key, model)) = active_provider(&s).map(|provider| {
        let model = if provider.models.iter().any(|model| model.id == s.model) {
            s.model.clone()
        } else {
            provider
                .models
                .first()
                .map(|model| model.id.clone())
                .unwrap_or_default()
        };
        (provider.endpoint.clone(), provider.api_key.clone(), model)
    }) {
        s.endpoint = endpoint;
        s.api_key = api_key;
        s.model = model;
    } else {
        s.endpoint.clear();
        s.api_key.clear();
        s.model.clear();
    }
    Ok(s)
}

pub fn write_kv(conn: &DbConn, key: &str, value: &str) -> AppResult<()> {
    conn.execute(
        "INSERT INTO settings(key, value) VALUES(?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub fn active_provider(s: &Settings) -> Option<&ModelProvider> {
    if let Some(p) = s
        .model_services
        .iter()
        .find(|p| p.id == s.active_provider_id)
    {
        if p.enabled {
            return Some(p);
        }
    }
    s.model_services
        .iter()
        .find(|p| p.enabled)
        .or_else(|| s.model_services.first())
}

/// Find an enabled provider that offers `model_id` (first match wins).
pub fn find_provider_for_model<'a>(s: &'a Settings, model_id: &str) -> Option<&'a ModelProvider> {
    let mid = model_id.trim();
    if mid.is_empty() {
        return None;
    }
    s.model_services
        .iter()
        .find(|p| p.enabled && p.models.iter().any(|m| m.id == mid))
}

/// Resolve the configured "quick model" into a usable provider + model id.
///
/// Returns `None` when the quick model is unset, the referenced provider is
/// missing/disabled/incomplete (no endpoint or API key), or the model id is no
/// longer present on that provider.
pub fn quick_model_target(s: &Settings) -> Option<(&ModelProvider, String)> {
    let provider_id = s.quick_model_provider_id.trim();
    let model_id = s.quick_model.trim();
    if provider_id.is_empty() || model_id.is_empty() {
        return None;
    }
    let provider = s.model_services.iter().find(|p| p.id == provider_id)?;
    if !provider.enabled
        || provider.endpoint.trim().is_empty()
        || provider.api_key.trim().is_empty()
    {
        return None;
    }
    if !provider.models.iter().any(|m| m.id == model_id) {
        return None;
    }
    Some((provider, model_id.to_string()))
}

pub fn validate_model_param_settings(p: &ModelParamSettings) -> AppResult<()> {
    validate_optional_f64(p.temperature, "temperature")?;
    validate_optional_f64(p.top_p, "top_p")?;
    validate_optional_f64(p.frequency_penalty, "frequency_penalty")?;
    validate_optional_f64(p.presence_penalty, "presence_penalty")?;
    if let Some(n) = p.max_tokens {
        if n < 0 {
            return Err(AppError::Invalid("max_tokens must be non-negative".into()));
        }
    }
    if let Some(ref s) = p.thinking_effort {
        if s.trim().is_empty() {
            return Err(AppError::Invalid(
                "thinking_effort must not be empty when set".into(),
            ));
        }
    }
    Ok(())
}

fn merge_builtin_services(
    conn: &DbConn,
    mut services: Vec<ModelProvider>,
) -> AppResult<Vec<ModelProvider>> {
    let builtin_list = crate::data::llm_catalog::supplier_presets_as_providers(conn)?;
    for builtin in builtin_list {
        if let Some(existing) = services
            .iter_mut()
            .find(|provider| provider.id == builtin.id)
        {
            if existing.name.trim().is_empty() {
                existing.name = builtin.name.clone();
            }
            if existing.sdk.trim().is_empty()
                || existing.sdk.trim().eq_ignore_ascii_case("openrouter")
                || existing.sdk.trim().eq_ignore_ascii_case("deepseek")
            {
                existing.sdk = builtin.sdk.clone();
            }
            if !builtin.avatar.trim().is_empty()
                && (existing.avatar.trim().is_empty() || !avatar_is_image(&existing.avatar))
            {
                existing.avatar = builtin.avatar.clone();
            }
            if existing.endpoint.trim().is_empty() {
                existing.endpoint = builtin.endpoint.clone();
            }
            // Do not merge `builtin.models` into an existing provider: users may remove
            // default/catalog models; re-adding them on every read made deletes ineffective.
        } else {
            services.push(builtin);
        }
    }
    Ok(services)
}

fn normalize_services(mut services: Vec<ModelProvider>) -> Vec<ModelProvider> {
    for (provider_index, provider) in services.iter_mut().enumerate() {
        if provider.id.trim().is_empty() {
            provider.id = format!("provider-{}", provider_index + 1);
        }
        if provider.name.trim().is_empty() {
            provider.name = provider.id.clone();
        }
        provider.sdk = crate::ai::providers::normalize_sdk(&provider.sdk);
        provider.avatar = provider.avatar.trim().to_string();
        if !provider.avatar.is_empty() && !avatar_is_image(&provider.avatar) {
            provider.avatar.clear();
        }
        for model in &mut provider.models {
            if model.name.trim().is_empty() {
                model.name = short_model_name(&model.id);
            }
            if model.group.trim().is_empty() {
                model.group = model_group(&model.id);
            }
            if model.capabilities.is_empty() {
                model.capabilities = infer_capabilities(&model.id);
            }
            model.route_providers = normalize_route_provider_slugs(&model.route_providers);
        }
        provider.safety_threshold =
            normalize_vertex_safety_threshold(provider.safety_threshold.as_deref());
        provider.paygo = normalize_vertex_paygo(provider.paygo.as_deref());
        provider.batch_gcs_bucket = provider.batch_gcs_bucket.trim().to_string();
        apply_local_server_defaults(provider);
    }
    services
}

fn apply_local_server_defaults(provider: &mut ModelProvider) {
    if crate::ai::providers::normalize_sdk(&provider.sdk) != crate::ai::providers::LOCAL_SDK {
        return;
    }
    if provider.local_server_exe.trim().is_empty() {
        provider.local_server_exe = DEFAULT_LOCAL_SERVER_EXE.to_string();
    }
    if provider.local_model_path.trim().is_empty() {
        provider.local_model_path = DEFAULT_LOCAL_MODEL_PATH.to_string();
    }
    if provider.local_context_size <= 0 {
        provider.local_context_size = DEFAULT_LOCAL_CONTEXT_SIZE;
    }
    for model in &mut provider.models {
        if model.id == "rewrite2-27b" && matches!(model.context_window, None | Some(32768)) {
            model.context_window = Some(4096);
        }
    }
}

fn avatar_is_image(avatar: &str) -> bool {
    let avatar = avatar.trim().to_ascii_lowercase();
    avatar.starts_with('/')
        || avatar.starts_with("data:image/")
        || avatar.starts_with("http://")
        || avatar.starts_with("https://")
        || avatar.ends_with(".apng")
        || avatar.ends_with(".avif")
        || avatar.ends_with(".gif")
        || avatar.ends_with(".jpg")
        || avatar.ends_with(".jpeg")
        || avatar.ends_with(".png")
        || avatar.ends_with(".svg")
        || avatar.ends_with(".webp")
}

fn validate_services(services: &[ModelProvider]) -> AppResult<()> {
    for provider in services {
        let sdk = crate::ai::providers::normalize_sdk(&provider.sdk);
        if !crate::ai::providers::is_supported_sdk(&sdk) {
            return Err(AppError::Invalid(format!(
                "unsupported provider sdk: {}",
                provider.sdk
            )));
        }
        for model in &provider.models {
            if model.id.trim().is_empty() {
                return Err(AppError::Invalid("model id cannot be empty".into()));
            }
        }
    }
    Ok(())
}

fn validate_optional_f64(value: Option<f64>, label: &str) -> AppResult<()> {
    if value.map(|n| !n.is_finite()).unwrap_or(false) {
        return Err(AppError::Invalid(format!("{label} must be finite")));
    }
    Ok(())
}

fn short_model_name(id: &str) -> String {
    id.rsplit('/').next().unwrap_or(id).to_string()
}

fn model_group(id: &str) -> String {
    id.split('/').next().unwrap_or("custom").to_string()
}

fn infer_capabilities(id: &str) -> Vec<String> {
    let id = id.to_ascii_lowercase();
    let mut out = Vec::new();
    if id.contains("image")
        || id.contains("vision")
        || id.contains("gemini")
        || id.contains("flux")
        || id.contains("gpt-5")
    {
        out.push("vision".into());
    }
    if id.contains("search") || id.contains("sonar") {
        out.push("web".into());
    }
    if id.contains("reason")
        || id.contains("thinking")
        || id.contains("o1")
        || id.contains("o3")
        || crate::ai::providers::gemini_model::implies_reasoning(&id)
    {
        out.push("reasoning".into());
    }
    if id.contains("image")
        || id.contains("seedream")
        || id.contains("imagine")
        || id.contains("dall")
        || id.contains("flux")
    {
        out.push("image".into());
    }
    if id.contains("seedance") || id.contains("video-generation") {
        out.push("video".into());
        if id.contains("seedance-2") || id.contains("seedance_2") || id.contains("seedance2") {
            out.push("multimodal-ref".into());
        }
    }
    if id.contains("rewrite") {
        out.push("rewrite".into());
    }
    if out.is_empty() {
        out.push("text".into());
    }
    out
}

pub fn apply_patch(conn: &DbConn, patch: SettingsPatch) -> AppResult<Settings> {
    if patch.http_proxy_enabled.is_some() || patch.http_proxy_url.is_some() {
        validate_http_proxy_patch(
            conn,
            patch.http_proxy_enabled,
            patch.http_proxy_url.as_deref(),
        )?;
    }
    if let Some(v) = patch.api_key {
        write_kv(conn, KEY_API_KEY, &v)?;
    }
    if let Some(v) = patch.endpoint {
        write_kv(conn, KEY_ENDPOINT, &v)?;
    }
    if let Some(v) = patch.model {
        write_kv(conn, KEY_MODEL, &v)?;
    }
    if let Some(v) = patch.active_provider_id {
        write_kv(conn, KEY_ACTIVE_PROVIDER_ID, &v)?;
    }
    if let Some(v) = patch.model_services {
        validate_services(&v)?;
        let normalized = normalize_services(v);
        let json =
            serde_json::to_string(&normalized).map_err(|e| AppError::Invalid(e.to_string()))?;
        write_kv(conn, KEY_MODEL_SERVICES, &json)?;
        crate::data::llm_catalog::sync_route_providers(conn, &normalized)?;
    }
    if let Some(v) = patch.quick_model_provider_id {
        write_kv(conn, KEY_QUICK_MODEL_PROVIDER_ID, &v)?;
    }
    if let Some(v) = patch.quick_model {
        write_kv(conn, KEY_QUICK_MODEL, &v)?;
    }
    if let Some(v) = patch.quick_model_prompt {
        write_kv(conn, KEY_QUICK_MODEL_PROMPT, &v)?;
    }
    if let Some(v) = patch.default_aspect_ratio {
        write_kv(conn, KEY_DEFAULT_RATIO, &v)?;
    }
    if let Some(v) = patch.default_image_size {
        write_kv(conn, KEY_DEFAULT_SIZE, &v)?;
    }
    if let Some(v) = patch.default_thinking_enabled {
        write_kv(
            conn,
            KEY_DEFAULT_THINKING_ENABLED,
            if v { "true" } else { "false" },
        )?;
    }
    if let Some(v) = patch.default_thinking_effort {
        write_kv(conn, KEY_DEFAULT_THINKING_EFFORT, &v)?;
    }
    if let Some(v) = patch.system_prompt {
        write_kv(conn, KEY_SYSTEM_PROMPT, &v)?;
    }
    write_optional_f64(conn, KEY_TEMPERATURE, &patch.temperature, "temperature")?;
    write_optional_f64(conn, KEY_TOP_P, &patch.top_p, "top_p")?;
    write_optional_i64(conn, KEY_MAX_TOKENS, &patch.max_tokens, "max_tokens")?;
    write_optional_f64(
        conn,
        KEY_FREQ_PENALTY,
        &patch.frequency_penalty,
        "frequency_penalty",
    )?;
    write_optional_f64(
        conn,
        KEY_PRES_PENALTY,
        &patch.presence_penalty,
        "presence_penalty",
    )?;
    if let Some(n) = patch.history_turns {
        if n < 0 {
            return Err(AppError::Invalid("history_turns 必须是非负整数".into()));
        }
        write_kv(conn, KEY_HISTORY_TURNS, &n.to_string())?;
    }
    if let Some(v) = patch.web_search_enabled {
        write_kv(
            conn,
            KEY_WEB_SEARCH_ENABLED,
            if v { "true" } else { "false" },
        )?;
    }
    if let Some(v) = patch.web_search_backend {
        write_kv(conn, KEY_WEB_SEARCH_BACKEND, &v)?;
    }
    if let Some(v) = patch.web_search_local_engine {
        write_kv(conn, KEY_WEB_SEARCH_LOCAL_ENGINE, &v)?;
    }
    if let Some(n) = patch.web_search_max_results {
        let n = n.clamp(1, crate::ai::search::MAX_RESULTS_CAP);
        write_kv(conn, KEY_WEB_SEARCH_MAX_RESULTS, &n.to_string())?;
    }
    if let Some(v) = patch.web_search_providers {
        let json = serde_json::to_string(&v).map_err(|e| AppError::Invalid(e.to_string()))?;
        write_kv(conn, KEY_WEB_SEARCH_PROVIDERS, &json)?;
    }
    if let Some(v) = patch.auto_backup_enabled {
        write_kv(
            conn,
            KEY_AUTO_BACKUP_ENABLED,
            if v { "true" } else { "false" },
        )?;
    }
    if let Some(v) = patch.auto_backup_dir {
        write_kv(conn, KEY_AUTO_BACKUP_DIR, &v)?;
    }
    if let Some(n) = patch.auto_backup_chat_interval_minutes {
        let n = n.clamp(5, 24 * 60);
        write_kv(conn, KEY_AUTO_BACKUP_CHAT_INTERVAL_MINUTES, &n.to_string())?;
    }
    if let Some(n) = patch.auto_backup_config_keep {
        let n = n.clamp(1, 365);
        write_kv(conn, KEY_AUTO_BACKUP_CONFIG_KEEP, &n.to_string())?;
    }
    if let Some(n) = patch.auto_backup_chat_keep {
        let n = n.clamp(1, 1000);
        write_kv(conn, KEY_AUTO_BACKUP_CHAT_KEEP, &n.to_string())?;
    }
    if let Some(v) = patch.enabled_skill_ids {
        let cleaned: Vec<String> = v
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let json = serde_json::to_string(&cleaned).map_err(|e| AppError::Invalid(e.to_string()))?;
        write_kv(conn, KEY_ENABLED_SKILL_IDS, &json)?;
    }
    if let Some(v) = patch.disabled_tools {
        let cleaned = normalize_tool_names(v);
        let json = serde_json::to_string(&cleaned).map_err(|e| AppError::Invalid(e.to_string()))?;
        write_kv(conn, KEY_DISABLED_TOOLS, &json)?;
    }
    if let Some(v) = patch.tool_descriptions {
        let cleaned = normalize_tool_descriptions(v);
        let json = serde_json::to_string(&cleaned).map_err(|e| AppError::Invalid(e.to_string()))?;
        write_kv(conn, KEY_TOOL_DESCRIPTIONS, &json)?;
    }
    if let Some(v) = patch.forced_tools {
        let cleaned = normalize_tool_names(v);
        let json = serde_json::to_string(&cleaned).map_err(|e| AppError::Invalid(e.to_string()))?;
        write_kv(conn, KEY_FORCED_TOOLS, &json)?;
    }
    if let Some(v) = patch.disabled_agents {
        let cleaned = normalize_tool_names(v);
        let json = serde_json::to_string(&cleaned).map_err(|e| AppError::Invalid(e.to_string()))?;
        write_kv(conn, KEY_DISABLED_AGENTS, &json)?;
    }
    if let Some(v) = patch.create_doc_echo_content {
        write_kv(
            conn,
            KEY_CREATE_DOC_ECHO_CONTENT,
            if v { "true" } else { "false" },
        )?;
    }
    if let Some(v) = patch.edit_replace_all_default {
        write_kv(
            conn,
            KEY_EDIT_REPLACE_ALL_DEFAULT,
            if v { "true" } else { "false" },
        )?;
    }
    if let Some(v) = patch.read_paragraph_labels {
        write_kv(
            conn,
            KEY_READ_PARAGRAPH_LABELS,
            if v { "true" } else { "false" },
        )?;
    }
    if let Some(v) = patch.reader_first_line_indent {
        write_kv(
            conn,
            KEY_READER_FIRST_LINE_INDENT,
            if v { "true" } else { "false" },
        )?;
    }
    if let Some(v) = patch.reader_paragraph_spacing {
        write_kv(
            conn,
            KEY_READER_PARAGRAPH_SPACING,
            if v { "true" } else { "false" },
        )?;
    }
    if let Some(v) = patch.http_proxy_enabled {
        write_kv(
            conn,
            KEY_HTTP_PROXY_ENABLED,
            if v { "true" } else { "false" },
        )?;
    }
    if let Some(v) = patch.http_proxy_url {
        write_kv(conn, KEY_HTTP_PROXY_URL, v.trim())?;
    }
    if let Some(n) = patch.agent_loop_max_retries {
        let n = n.clamp(0, MAX_AGENT_LOOP_MAX_RETRIES);
        write_kv(conn, KEY_AGENT_LOOP_MAX_RETRIES, &n.to_string())?;
    }
    if let Some(v) = patch.anti_drift {
        let cleaned = v.normalized();
        let json = serde_json::to_string(&cleaned).map_err(|e| AppError::Invalid(e.to_string()))?;
        write_kv(conn, KEY_ANTI_DRIFT_CONFIG, &json)?;
    }
    if let Some(n) = patch.anti_loop_max_consecutive_failures {
        let n = n.min(MAX_ANTI_LOOP_MAX_FAILURES);
        write_kv(conn, KEY_ANTI_LOOP_MAX_FAILURES, &n.to_string())?;
    }
    if let Some(v) = patch.novelai {
        let cleaned = crate::ai::nai::normalize_settings(v);
        let json = serde_json::to_string(&cleaned).map_err(|e| AppError::Invalid(e.to_string()))?;
        write_kv(conn, KEY_NOVELAI, &json)?;
    }
    if let Some(v) = patch.rewrite {
        let cleaned = crate::ai::rewrite_config::normalize_settings(v);
        let json = serde_json::to_string(&cleaned).map_err(|e| AppError::Invalid(e.to_string()))?;
        write_kv(conn, KEY_REWRITE, &json)?;
    }
    read(conn)
}

fn read_kv_opt(conn: &DbConn, key: &str) -> Option<String> {
    conn.query_row(
        "SELECT value FROM settings WHERE key = ?1",
        params![key],
        |row| row.get::<_, String>(0),
    )
    .ok()
}

/// Refuse to persist an enabled proxy with an empty/invalid URL, and refuse
/// storing a non-empty URL that cannot be used as a proxy.
fn validate_http_proxy_patch(
    conn: &DbConn,
    enabled: Option<bool>,
    url: Option<&str>,
) -> AppResult<()> {
    let next_url = match url {
        Some(v) => v.trim().to_string(),
        None => read_kv_opt(conn, KEY_HTTP_PROXY_URL).unwrap_or_default(),
    };
    let next_enabled = match enabled {
        Some(v) => v,
        None => {
            let stored = read_kv_opt(conn, KEY_HTTP_PROXY_ENABLED).unwrap_or_default();
            stored == "true" || stored == "1"
        }
    };
    if next_enabled || !next_url.is_empty() {
        crate::ai::http_proxy::validate_proxy_url(&next_url)?;
    }
    Ok(())
}

/// Read only the web-search configuration (a subset of [`Settings`]) without
/// the heavier provider-catalog merge in [`read`]. Used by the search tools
/// and command so they always see live settings.
pub fn read_web_search_config(conn: &DbConn) -> AppResult<crate::ai::search::WebSearchConfig> {
    let mut cfg = crate::ai::search::WebSearchConfig::default();
    let mut stmt = conn.prepare("SELECT key, value FROM settings")?;
    let rows = stmt.query_map(params![], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    for r in rows {
        let (k, v) = r?;
        match k.as_str() {
            KEY_WEB_SEARCH_ENABLED => cfg.enabled = v == "true" || v == "1",
            KEY_WEB_SEARCH_BACKEND => {
                if !v.trim().is_empty() {
                    cfg.backend = v;
                }
            }
            KEY_WEB_SEARCH_LOCAL_ENGINE => {
                if !v.trim().is_empty() {
                    cfg.local_engine = v;
                }
            }
            KEY_WEB_SEARCH_MAX_RESULTS => {
                if let Some(n) = parse_optional_i64(&v) {
                    cfg.max_results = n.clamp(1, crate::ai::search::MAX_RESULTS_CAP);
                }
            }
            KEY_WEB_SEARCH_PROVIDERS => {
                if let Ok(list) =
                    serde_json::from_str::<Vec<crate::ai::search::WebSearchProviderConfig>>(&v)
                {
                    cfg.providers = list;
                }
            }
            _ => {}
        }
    }
    Ok(cfg)
}

/// Read only the NovelAI tool configuration without the heavier
/// [`read`] merge. Used by the tool so config changes apply immediately.
pub fn read_novelai_config(conn: &DbConn) -> crate::ai::nai::NovelAiSettings {
    read_kv_opt(conn, KEY_NOVELAI)
        .and_then(|v| serde_json::from_str::<crate::ai::nai::NovelAiSettings>(&v).ok())
        .map(crate::ai::nai::normalize_settings)
        .unwrap_or_default()
}

fn parse_optional_f64(v: &str) -> Option<f64> {
    let t = v.trim();
    if t.is_empty() {
        None
    } else {
        t.parse().ok()
    }
}

fn parse_optional_i64(v: &str) -> Option<i64> {
    let t = v.trim();
    if t.is_empty() {
        None
    } else {
        t.parse().ok()
    }
}

fn write_optional_f64(
    conn: &DbConn,
    key: &str,
    value: &Patchable<f64>,
    label: &str,
) -> AppResult<()> {
    match value {
        Patchable::Unset => Ok(()),
        Patchable::Set(None) => write_kv(conn, key, ""),
        Patchable::Set(Some(n)) => {
            if !n.is_finite() {
                return Err(AppError::Invalid(format!("{label} 必须是有限数值")));
            }
            write_kv(conn, key, &n.to_string())
        }
    }
}

fn write_optional_i64(
    conn: &DbConn,
    key: &str,
    value: &Patchable<i64>,
    label: &str,
) -> AppResult<()> {
    match value {
        Patchable::Unset => Ok(()),
        Patchable::Set(None) => write_kv(conn, key, ""),
        Patchable::Set(Some(n)) => {
            if *n < 0 {
                return Err(AppError::Invalid(format!("{label} 必须是非负整数")));
            }
            write_kv(conn, key, &n.to_string())
        }
    }
}
