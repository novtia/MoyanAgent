//! `/goal` slash command parser and iteration prompt helpers.
//!
//! Supported syntaxes:
//! - `/goal <task>`               → infinite autonomous iterations (`max_iterations: None`)
//! - `/goal ∞ <task>`             → infinite autonomous iterations (`max_iterations: None`)
//! - `/goal inf <task>`           → infinite autonomous iterations (`max_iterations: None`)
//! - `/goal unlimited <task>`     → infinite autonomous iterations (`max_iterations: None`)
//! - `/goal <N> <task>`           → up to `N` iterations (`N >= 1`)
//! - `/goal:<N> <task>` / `/goal=<N> <task>` → up to `N` iterations (`N >= 1`)
//!
//! A leading numeric token is only treated as an iteration count when it is an
//! entire whitespace-delimited token (e.g. `/goal 5 写大纲`), so tasks starting
//! with numbers like `/goal 2026年写完小说` stay in infinite mode with the full
//! text preserved.

use crate::error::{AppError, AppResult};

pub const GOAL_COMPLETE_TAG: &str = "<goal_complete/>";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalCommand {
    /// `None` means infinite iteration until completion or user abort.
    /// `Some(n)` means at most `n` iterations (`n >= 1`).
    pub max_iterations: Option<u32>,
    /// The actual user objective with the leading `/goal [N]` stripped.
    pub goal_prompt: String,
}

/// Parse a leading `/goal` command from a user prompt.
///
/// Returns `Ok(None)` when the prompt does not start with `/goal`.
/// Returns `Err(AppError::Invalid)` when `/goal` is present but malformed
/// (e.g. missing objective or iteration count `0`).
pub fn parse_goal_command(raw: &str) -> AppResult<Option<GoalCommand>> {
    let trimmed = raw.trim_start();
    let Some(prefix) = trimmed.get(..5) else {
        return Ok(None);
    };
    if !prefix.eq_ignore_ascii_case("/goal") {
        return Ok(None);
    }
    let after_cmd = &trimmed[5..];

    // Must be followed by end-of-string, whitespace, `:` or `=`.
    let first_ch = after_cmd.chars().next();
    let (explicit_count_token, rest_after_header) = match first_ch {
        None => {
            return Err(AppError::Invalid("请在 /goal 后输入具体目标内容".into()));
        }
        Some(c) if c == ':' || c == '=' => {
            let after_sep = &after_cmd[c.len_utf8()..];
            let split_at = after_sep
                .find(char::is_whitespace)
                .unwrap_or(after_sep.len());
            let token = &after_sep[..split_at];
            let rest = &after_sep[split_at..];
            (Some(token), rest)
        }
        Some(c) if c.is_whitespace() => (None, after_cmd),
        Some(_) => {
            // e.g. `/goals ...` — not the `/goal` command.
            return Ok(None);
        }
    };

    let (max_iterations, body) = if let Some(tok) = explicit_count_token {
        let count = parse_count_token(tok)?;
        (count, rest_after_header.trim())
    } else {
        let rest = rest_after_header.trim_start();
        if rest.is_empty() {
            return Err(AppError::Invalid("请在 /goal 后输入具体目标内容".into()));
        }
        let split_at = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let first_tok = &rest[..split_at];
        let tail = rest[split_at..].trim_start();

        if is_infinite_token(first_tok) {
            (None, tail.trim())
        } else if !first_tok.is_empty() && first_tok.chars().all(|c| c.is_ascii_digit()) {
            let n = parse_positive_u32(first_tok)?;
            (Some(n), tail.trim())
        } else {
            (None, rest.trim())
        }
    };

    if body.is_empty() {
        return Err(AppError::Invalid("请在 /goal 后输入具体目标内容".into()));
    }

    Ok(Some(GoalCommand {
        max_iterations,
        goal_prompt: body.to_string(),
    }))
}

fn is_infinite_token(tok: &str) -> bool {
    tok == "∞"
        || tok.eq_ignore_ascii_case("inf")
        || tok.eq_ignore_ascii_case("infinite")
        || tok.eq_ignore_ascii_case("unlimited")
}

fn parse_positive_u32(tok: &str) -> AppResult<u32> {
    let n = tok
        .parse::<u32>()
        .map_err(|_| AppError::Invalid(format!("无效的迭代次数：{tok}")))?;
    if n == 0 {
        return Err(AppError::Invalid("迭代次数必须为大于等于 1 的整数".into()));
    }
    Ok(n)
}

fn parse_count_token(tok: &str) -> AppResult<Option<u32>> {
    if tok.is_empty() {
        return Err(AppError::Invalid("请在 /goal: 后指定迭代次数或 ∞".into()));
    }
    if is_infinite_token(tok) {
        return Ok(None);
    }
    if tok.chars().all(|c| c.is_ascii_digit()) {
        return Ok(Some(parse_positive_u32(tok)?));
    }
    Err(AppError::Invalid(format!("无效的迭代次数：{tok}")))
}

/// Strip `<goal_complete/>` (case-insensitive) from assistant text and report
/// whether it was present.
pub fn strip_goal_complete_tag(text: &str) -> (String, bool) {
    let lower = text.to_ascii_lowercase();
    if let Some(idx) = lower.find(GOAL_COMPLETE_TAG) {
        let mut out = String::with_capacity(text.len());
        out.push_str(&text[..idx]);
        out.push_str(&text[idx + GOAL_COMPLETE_TAG.len()..]);
        // Strip any additional occurrences recursively.
        let (cleaned, _) = strip_goal_complete_tag(&out);
        (cleaned.trim().to_string(), true)
    } else {
        (text.to_string(), false)
    }
}

/// Build the system-prompt appendix injected into every turn of a `/goal` run.
pub fn build_goal_system_appendix(max_iterations: Option<u32>, has_goal_tool: bool) -> String {
    let budget_line = match max_iterations {
        Some(n) => format!(
            "- Iteration budget: up to {n} autonomous iterations. Stop early as soon as the goal is completely achieved."
        ),
        None => "- Iteration budget: UNLIMITED autonomous iterations until the goal is completely achieved (or the user stops the run).".to_string(),
    };
    let finish_rule = if has_goal_tool {
        format!(
            "- Completion signal: ONLY when EVERY requirement of the user's goal is completely fulfilled and verified, call the `GoalComplete` tool with a concise summary (or include `{GOAL_COMPLETE_TAG}` at the end of your final reply if tool calling is unavailable). Do NOT call `GoalComplete` prematurely."
        )
    } else {
        format!(
            "- Completion signal: ONLY when EVERY requirement of the user's goal is completely fulfilled and verified, end your final reply with `{GOAL_COMPLETE_TAG}` on its own line. Do NOT emit `{GOAL_COMPLETE_TAG}` while work remains."
        )
    };
    format!(
        "## Autonomous `/goal` Iteration Mode\n\
         You are running in goal-driven autonomous iteration mode.\n\
         {budget_line}\n\
         - Work thoroughly and iteratively: execute, inspect your results, identify gaps or defects, and refine them across iterations.\n\
         - If work still remains after your current pass, simply report your current progress and next focus — the runtime will automatically advance you to the next iteration.\n\
         {finish_rule}"
    )
}

/// Build the continuation prompt sent at the start of iteration `next_iteration` (`>= 2`).
pub fn build_goal_followup_prompt(
    original_goal: &str,
    next_iteration: u32,
    max_iterations: Option<u32>,
    has_goal_tool: bool,
) -> String {
    let progress = match max_iterations {
        Some(n) => format!("第 {next_iteration} 轮迭代 / 共 {n} 轮上限"),
        None => format!("第 {next_iteration} 轮迭代（无限模式）"),
    };
    let finish_hint = if has_goal_tool {
        format!(
            "若确认目标的所有要求均已彻底达成并核验无误，请调用 `GoalComplete` 工具并给出最终总结；否则请继续推进下一步工作。"
        )
    } else {
        format!(
            "若确认目标的所有要求均已彻底达成并核验无误，请在最终回复末尾附上 `{GOAL_COMPLETE_TAG}`；否则请继续推进下一步工作。"
        )
    };
    let final_round_note = match max_iterations {
        Some(n) if next_iteration == n => {
            "\n注意：这是本次任务的最后一轮迭代，请务必完成收尾并输出清晰完整的最终结果。"
        }
        _ => "",
    };
    format!(
        "[Goal 自主迭代 · {progress}]\n\
         原始目标：{original_goal}\n\n\
         请审视你上一轮的工作结果，检查是否还有遗漏、未验证项或可继续优化之处。\
         {finish_hint}{final_round_note}"
    )
}

/// Strip a leading `/goal [N]` prefix for clean session title generation.
pub fn strip_goal_prefix_for_title(prompt: &str) -> &str {
    match parse_goal_command(prompt) {
        Ok(Some(_)) => {
            let trimmed = prompt.trim_start();
            let after_cmd = &trimmed[5..];
            let first_ch = after_cmd.chars().next();
            match first_ch {
                Some(c) if c == ':' || c == '=' => {
                    let after_sep = &after_cmd[c.len_utf8()..];
                    let split_at = after_sep
                        .find(char::is_whitespace)
                        .unwrap_or(after_sep.len());
                    after_sep[split_at..].trim()
                }
                Some(c) if c.is_whitespace() => {
                    let rest = after_cmd.trim_start();
                    let split_at = rest.find(char::is_whitespace).unwrap_or(rest.len());
                    let first_tok = &rest[..split_at];
                    if is_infinite_token(first_tok)
                        || (!first_tok.is_empty() && first_tok.chars().all(|ch| ch.is_ascii_digit()))
                    {
                        rest[split_at..].trim()
                    } else {
                        rest.trim()
                    }
                }
                _ => prompt,
            }
        }
        _ => prompt,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_non_goal_prompts() {
        assert_eq!(parse_goal_command("hello world").unwrap(), None);
        assert_eq!(parse_goal_command("普通中文消息").unwrap(), None);
        assert_eq!(parse_goal_command("use /goal later").unwrap(), None);
        assert_eq!(parse_goal_command("/goals list").unwrap(), None);
    }

    #[test]
    fn parses_infinite_goal() {
        let cmd = parse_goal_command("/goal 把第一章打磨到出版级")
            .unwrap()
            .unwrap();
        assert_eq!(cmd.max_iterations, None);
        assert_eq!(cmd.goal_prompt, "把第一章打磨到出版级");

        let cmd2 = parse_goal_command("  /GOAL ∞ 持续重构  ").unwrap().unwrap();
        assert_eq!(cmd2.max_iterations, None);
        assert_eq!(cmd2.goal_prompt, "持续重构");

        let cmd3 = parse_goal_command("/goal inf keep going").unwrap().unwrap();
        assert_eq!(cmd3.max_iterations, None);
        assert_eq!(cmd3.goal_prompt, "keep going");
    }

    #[test]
    fn parses_custom_iteration_count() {
        let cmd = parse_goal_command("/goal 5 写完三章大纲").unwrap().unwrap();
        assert_eq!(cmd.max_iterations, Some(5));
        assert_eq!(cmd.goal_prompt, "写完三章大纲");

        let cmd2 = parse_goal_command("/goal:3 优化代码").unwrap().unwrap();
        assert_eq!(cmd2.max_iterations, Some(3));
        assert_eq!(cmd2.goal_prompt, "优化代码");

        let cmd3 = parse_goal_command("/goal=10 run tests").unwrap().unwrap();
        assert_eq!(cmd3.max_iterations, Some(10));
        assert_eq!(cmd3.goal_prompt, "run tests");
    }

    #[test]
    fn preserves_numeric_prefix_inside_goal_text() {
        let cmd = parse_goal_command("/goal 2026年写完长篇小说")
            .unwrap()
            .unwrap();
        assert_eq!(cmd.max_iterations, None);
        assert_eq!(cmd.goal_prompt, "2026年写完长篇小说");
    }

    #[test]
    fn rejects_invalid_or_empty_goal() {
        assert!(parse_goal_command("/goal").is_err());
        assert!(parse_goal_command("/goal   ").is_err());
        assert!(parse_goal_command("/goal 5").is_err());
        assert!(parse_goal_command("/goal 0 做任务").is_err());
        assert!(parse_goal_command("/goal:0 做任务").is_err());
        assert!(parse_goal_command("/goal:abc 做任务").is_err());
    }

    #[test]
    fn strips_goal_complete_tag() {
        let (clean, found) = strip_goal_complete_tag("全部完成！\n<goal_complete/>");
        assert!(found);
        assert_eq!(clean, "全部完成！");

        let (clean2, found2) = strip_goal_complete_tag("还在继续中");
        assert!(!found2);
        assert_eq!(clean2, "还在继续中");
    }

    #[test]
    fn strips_goal_prefix_for_title() {
        assert_eq!(strip_goal_prefix_for_title("/goal 5 润色第一章"), "润色第一章");
        assert_eq!(strip_goal_prefix_for_title("/goal 写一个计划"), "写一个计划");
        assert_eq!(strip_goal_prefix_for_title("普通消息"), "普通消息");
    }
}
