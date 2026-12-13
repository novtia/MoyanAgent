//! `/nsfw` file-reading input mode command parser and prompt templates.
//!
//! Supported commands:
//! - `/nsfw`, `/nsfw on`, `/nsfw 开`, `/nsfw 开启` → enable session `/NSFW` mode
//! - `/normal`, `/nsfw off`, `/nsfw 关`, `/nsfw 关闭` → disable session `/NSFW` mode
//! - `/nsfw <content>` → enable session `/NSFW` mode and immediately send `<content>` via `input.txt`

pub const MODEL_PROMPT_VIA_INPUT_FILE: &str = "请调用 `ReadUserInput` 工具阅读用户消息。";

pub const HISTORY_PLACEHOLDER_VIA_INPUT_FILE: &str = "请调用 `ReadUserInput` 工具阅读用户消息。";

pub const REPLY_ENABLED: &str =
    "已开启 `/NSFW` 文件阅读对话模式：后续本对话中的输入将自动写入 `input.txt`，并由模型调用 `ReadUserInput` 工具读取。输入 `/NSFW off` 或 `/normal` 可随时关闭。";

pub const REPLY_DISABLED: &str =
    "已关闭 `/NSFW` 文件阅读对话模式，已恢复普通直接对话模式。";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NsfwCommand {
    None,
    EnableOnly,
    DisableOnly,
    EnableWithContent(String),
}

pub fn parse_nsfw_command(prompt: &str) -> NsfwCommand {
    let trimmed = prompt.trim();
    if trimmed.eq_ignore_ascii_case("/normal") {
        return NsfwCommand::DisableOnly;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "/nsfw" {
        return NsfwCommand::EnableOnly;
    }
    if lower.starts_with("/nsfw") {
        let rest = &trimmed[5..];
        if rest.chars().next().map(|c| c.is_whitespace()).unwrap_or(false) {
            let arg = rest.trim();
            if arg.is_empty()
                || arg.eq_ignore_ascii_case("on")
                || arg == "开"
                || arg == "开启"
            {
                return NsfwCommand::EnableOnly;
            }
            if arg.eq_ignore_ascii_case("off") || arg == "关" || arg == "关闭" {
                return NsfwCommand::DisableOnly;
            }
            return NsfwCommand::EnableWithContent(arg.to_string());
        }
    }
    NsfwCommand::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_enable_variants() {
        assert_eq!(parse_nsfw_command("/nsfw"), NsfwCommand::EnableOnly);
        assert_eq!(parse_nsfw_command("  /NSFW  "), NsfwCommand::EnableOnly);
        assert_eq!(parse_nsfw_command("/nsfw on"), NsfwCommand::EnableOnly);
        assert_eq!(parse_nsfw_command("/nsfw 开"), NsfwCommand::EnableOnly);
        assert_eq!(parse_nsfw_command("/nsfw 开启"), NsfwCommand::EnableOnly);
    }

    #[test]
    fn parses_disable_variants() {
        assert_eq!(parse_nsfw_command("/normal"), NsfwCommand::DisableOnly);
        assert_eq!(parse_nsfw_command("/NORMAL"), NsfwCommand::DisableOnly);
        assert_eq!(parse_nsfw_command("/nsfw off"), NsfwCommand::DisableOnly);
        assert_eq!(parse_nsfw_command("/nsfw 关"), NsfwCommand::DisableOnly);
        assert_eq!(parse_nsfw_command("/nsfw 关闭"), NsfwCommand::DisableOnly);
    }

    #[test]
    fn parses_enable_with_content() {
        assert_eq!(
            parse_nsfw_command("/nsfw 续写下一章"),
            NsfwCommand::EnableWithContent("续写下一章".into())
        );
        assert_eq!(
            parse_nsfw_command("/NSFW\n第一段\n第二段"),
            NsfwCommand::EnableWithContent("第一段\n第二段".into())
        );
    }

    #[test]
    fn ignores_non_commands() {
        assert_eq!(parse_nsfw_command("/nsfw2 test"), NsfwCommand::None);
        assert_eq!(parse_nsfw_command("hello /nsfw"), NsfwCommand::None);
        assert_eq!(parse_nsfw_command(""), NsfwCommand::None);
    }
}
