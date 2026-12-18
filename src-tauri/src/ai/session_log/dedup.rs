//! Content deduplication, settings diffing, and structure-preserving truncation.

use serde_json::{Map, Value};

use super::schema::{BlobKind, ContentBlob, SessionConfig, SessionLogDocument};

/// Maximum characters kept for a single string field inside a tool input/output
/// JSON structure before truncating that field in place.
pub const MAX_FIELD_CHARS: usize = 6_000;

/// Maximum characters kept for a single context blob or serialized tool payload.
pub const MAX_PAYLOAD_CHARS: usize = 16_384;

/// Maximum items kept in a JSON array inside a tool input/output payload.
const MAX_ARRAY_ITEMS: usize = 64;

/// Intern a system prompt in `doc.blobs` and return its stable key (`sp_1`, `sp_2`, ...).
/// Identical system prompts always reuse the existing key.
pub fn intern_system_prompt(doc: &mut SessionLogDocument, prompt: &str) -> Option<String> {
    if prompt.is_empty() {
        return None;
    }
    if let Some((key, _)) = doc
        .blobs
        .iter()
        .find(|(_, blob)| blob.kind == BlobKind::SystemPrompt && blob.content == prompt)
    {
        return Some(key.clone());
    }
    let next_id = next_blob_key(doc, "sp_");
    let chars = prompt.chars().count();
    doc.blobs.insert(
        next_id.clone(),
        ContentBlob {
            kind: BlobKind::SystemPrompt,
            source: None,
            label: None,
            chars,
            truncated: false,
            content: prompt.to_string(),
        },
    );
    Some(next_id)
}

/// Intern an injected context block in `doc.blobs` and return its stable key (`ctx_1`, `ctx_2`, ...).
/// Identical `(source, content)` pairs reuse the existing key.
pub fn intern_context(
    doc: &mut SessionLogDocument,
    source: &str,
    label: &str,
    content: &str,
) -> String {
    let total_chars = content.chars().count();
    let (preview, truncated) = truncate_str_chars(content, MAX_PAYLOAD_CHARS);

    if let Some((key, _)) = doc.blobs.iter().find(|(_, blob)| {
        blob.kind == BlobKind::Context
            && blob.source.as_deref() == Some(source)
            && blob.content == preview
    }) {
        return key.clone();
    }

    let next_id = next_blob_key(doc, "ctx_");
    doc.blobs.insert(
        next_id.clone(),
        ContentBlob {
            kind: BlobKind::Context,
            source: (!source.is_empty()).then(|| source.to_string()),
            label: (!label.is_empty()).then(|| label.to_string()),
            chars: total_chars,
            truncated,
            content: preview,
        },
    );
    next_id
}

fn next_blob_key(doc: &SessionLogDocument, prefix: &str) -> String {
    let mut max_idx = 0usize;
    for key in doc.blobs.keys() {
        if let Some(rest) = key.strip_prefix(prefix) {
            if let Ok(n) = rest.parse::<usize>() {
                max_idx = max_idx.max(n);
            }
        }
    }
    format!("{prefix}{}", max_idx + 1)
}

/// Parse raw settings `Value` into a normalized [`SessionConfig`] (interning
/// `system_prompt` into `doc.blobs`) plus the per-round `regenerate` flag.
pub fn parse_settings_into_config(
    doc: &mut SessionLogDocument,
    settings: Value,
) -> (SessionConfig, bool) {
    let Value::Object(mut map) = settings else {
        return (SessionConfig::default(), false);
    };

    let regenerate = map
        .remove("regenerate")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let system_prompt_ref = map
        .remove("system_prompt")
        .and_then(|v| match v {
            Value::String(s) => intern_system_prompt(doc, &s),
            _ => None,
        });

    let model = take_non_empty_string(&mut map, "model");
    let provider = take_non_empty_string(&mut map, "provider");
    let agent_type = take_non_empty_string(&mut map, "agent_type");
    let thinking_enabled = map.remove("thinking_enabled").and_then(|v| v.as_bool());
    let thinking_effort = take_non_empty_string(&mut map, "thinking_effort");
    let generation_params = map.remove("generation_params").filter(|v| !v.is_null());
    let agent_chain = map.remove("agent_chain").filter(|v| !v.is_null());

    // Any remaining unknown keys go into `extra` so nothing is silently lost.
    map.retain(|_, v| !v.is_null());

    (
        SessionConfig {
            model,
            provider,
            agent_type,
            thinking_enabled,
            thinking_effort,
            generation_params,
            agent_chain,
            system_prompt_ref,
            extra: map,
        },
        regenerate,
    )
}

fn take_non_empty_string(map: &mut Map<String, Value>, key: &str) -> Option<String> {
    map.remove(key).and_then(|v| match v {
        Value::String(s) if !s.is_empty() => Some(s),
        _ => None,
    })
}

/// Compute the effective [`SessionConfig`] after applying all rounds' patches up
/// to (but excluding) `exclude_round_idx` (or all rounds when `None`).
pub fn effective_config(
    doc: &SessionLogDocument,
    up_to_exclusive: Option<usize>,
) -> SessionConfig {
    let mut cfg = doc.config.clone().unwrap_or_default();
    let limit = up_to_exclusive.unwrap_or(doc.rounds.len());
    for round in doc.rounds.iter().take(limit) {
        if let Some(ref patch) = round.config_changes {
            apply_config_patch(&mut cfg, patch);
        }
    }
    cfg
}

pub fn apply_config_patch(cfg: &mut SessionConfig, patch: &Map<String, Value>) {
    for (k, v) in patch {
        match k.as_str() {
            "model" => cfg.model = v.as_str().map(str::to_string),
            "provider" => cfg.provider = v.as_str().map(str::to_string),
            "agent_type" => cfg.agent_type = v.as_str().map(str::to_string),
            "thinking_enabled" => cfg.thinking_enabled = v.as_bool(),
            "thinking_effort" => cfg.thinking_effort = v.as_str().map(str::to_string),
            "generation_params" => cfg.generation_params = (!v.is_null()).then(|| v.clone()),
            "agent_chain" => cfg.agent_chain = (!v.is_null()).then(|| v.clone()),
            "system_prompt_ref" => cfg.system_prompt_ref = v.as_str().map(str::to_string),
            _ => {
                if v.is_null() {
                    cfg.extra.remove(k);
                } else {
                    cfg.extra.insert(k.clone(), v.clone());
                }
            }
        }
    }
}

/// Compute a minimal JSON diff between `prev` and `next`. Returns `None` if
/// both configs are identical.
pub fn diff_config(prev: &SessionConfig, next: &SessionConfig) -> Option<Map<String, Value>> {
    let mut patch = Map::new();

    diff_opt_str(&mut patch, "model", &prev.model, &next.model);
    diff_opt_str(&mut patch, "provider", &prev.provider, &next.provider);
    diff_opt_str(&mut patch, "agent_type", &prev.agent_type, &next.agent_type);
    if prev.thinking_enabled != next.thinking_enabled {
        patch.insert(
            "thinking_enabled".into(),
            next.thinking_enabled.map_or(Value::Null, Value::Bool),
        );
    }
    diff_opt_str(
        &mut patch,
        "thinking_effort",
        &prev.thinking_effort,
        &next.thinking_effort,
    );
    if prev.generation_params != next.generation_params {
        patch.insert(
            "generation_params".into(),
            next.generation_params.clone().unwrap_or(Value::Null),
        );
    }
    if prev.agent_chain != next.agent_chain {
        patch.insert(
            "agent_chain".into(),
            next.agent_chain.clone().unwrap_or(Value::Null),
        );
    }
    diff_opt_str(
        &mut patch,
        "system_prompt_ref",
        &prev.system_prompt_ref,
        &next.system_prompt_ref,
    );

    for (k, v) in &next.extra {
        if prev.extra.get(k) != Some(v) {
            patch.insert(k.clone(), v.clone());
        }
    }
    for k in prev.extra.keys() {
        if !next.extra.contains_key(k) {
            patch.insert(k.clone(), Value::Null);
        }
    }

    (!patch.is_empty()).then_some(patch)
}

fn diff_opt_str(
    patch: &mut Map<String, Value>,
    key: &str,
    prev: &Option<String>,
    next: &Option<String>,
) {
    if prev != next {
        patch.insert(
            key.into(),
            next.as_ref()
                .map_or(Value::Null, |s| Value::String(s.clone())),
        );
    }
}

/// Truncate a string by character count, preserving a clean marker showing how
/// many characters were omitted.
pub fn truncate_str_chars(s: &str, max_chars: usize) -> (String, bool) {
    let total = s.chars().count();
    if total <= max_chars {
        return (s.to_string(), false);
    }
    let truncated: String = s.chars().take(max_chars).collect();
    let omitted = total - max_chars;
    (
        format!("{truncated}\n...[truncated {omitted} chars, total {total}]"),
        true,
    )
}

/// Structure-preserving truncation for tool inputs & outputs:
/// 1. Truncates oversized string fields *in place* inside JSON objects/arrays
///    so keys like `path`, `old_str`, `new_str`, `content` stay readable JSON.
/// 2. Caps huge arrays to [`MAX_ARRAY_ITEMS`].
/// 3. Falls back to serialized truncation only if the overall JSON still exceeds
///    [`MAX_PAYLOAD_CHARS`].
pub fn sanitize_tool_value(val: &Value) -> (Value, bool) {
    let mut truncated = false;
    let cleaned = truncate_value_recursive(val, &mut truncated);
    let serialized = serde_json::to_string(&cleaned).unwrap_or_default();
    if serialized.chars().count() <= MAX_PAYLOAD_CHARS {
        return (cleaned, truncated);
    }
    let pretty = serde_json::to_string_pretty(&cleaned).unwrap_or(serialized);
    let (preview, _) = truncate_str_chars(&pretty, MAX_PAYLOAD_CHARS);
    (Value::String(preview), true)
}

fn truncate_value_recursive(val: &Value, truncated: &mut bool) -> Value {
    match val {
        Value::String(s) => {
            let (out, was_cut) = truncate_str_chars(s, MAX_FIELD_CHARS);
            if was_cut {
                *truncated = true;
            }
            Value::String(out)
        }
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len().min(MAX_ARRAY_ITEMS + 1));
            for item in items.iter().take(MAX_ARRAY_ITEMS) {
                out.push(truncate_value_recursive(item, truncated));
            }
            if items.len() > MAX_ARRAY_ITEMS {
                *truncated = true;
                out.push(Value::String(format!(
                    "...[truncated {} more items, total {}]",
                    items.len() - MAX_ARRAY_ITEMS,
                    items.len()
                )));
            }
            Value::Array(out)
        }
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), truncate_value_recursive(v, truncated));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}
