//! `ReadUserInput` 工具：读取已写入本地 `input.txt` 的用户最新输入内容。
//!
//! 开启 `/NSFW` 文件阅读模式后，每次用户从输入框提交消息时，后端会将原始输入写入：
//! - 绑定了工作目录的项目会话：直接写入 `<project_root>/input.txt`；
//! - 未绑定项目目录的普通会话：回退写入 `<data_dir>/agent_inputs/<session_id>/input.txt`
//!   （并同步一份最新镜像到 `<data_dir>/agent_inputs/input.txt`），
//! 再由模型主动调用本工具读取。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::ai::agent::tools::{Tool, ToolFuture, ToolInvocation, ToolResult, ToolSpec};
use crate::error::{AppError, AppResult};

pub const TOOL_NAME: &str = "ReadUserInput";
pub const INPUT_FILE_NAME: &str = "input.txt";

fn is_safe_session_seg(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && !s.contains('/')
        && !s.contains('\\')
        && !s.contains('\0')
}

/// 返回指定会话的 `input.txt` 路径；无有效 `session_id` 时回退到根目录 `input.txt`。
pub fn input_file_path(input_root: &Path, session_id: Option<&str>) -> PathBuf {
    if let Some(sid) = session_id
        .map(str::trim)
        .filter(|s| is_safe_session_seg(s))
    {
        input_root.join(sid).join(INPUT_FILE_NAME)
    } else {
        input_root.join(INPUT_FILE_NAME)
    }
}

/// 将用户输入写入目标 `input.txt`：
/// - 若会话绑定了有效项目根目录 `project_cwd`，直接写入 `<project_cwd>/input.txt`；
/// - 否则回退到 `fallback_root/<session_id>/input.txt`（并同步更新 `fallback_root/input.txt`）。
pub fn write_user_input_for_session(
    project_cwd: Option<&Path>,
    fallback_root: &Path,
    session_id: &str,
    content: &str,
) -> AppResult<PathBuf> {
    if let Some(cwd) = project_cwd.filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(cwd)?;
        let path = cwd.join(INPUT_FILE_NAME);
        std::fs::write(&path, content)?;
        return Ok(path);
    }
    write_user_input(fallback_root, session_id, content)
}

/// 将用户输入写入会话专属 `input.txt`，并同步更新根目录 `input.txt`。
pub fn write_user_input(input_root: &Path, session_id: &str, content: &str) -> AppResult<PathBuf> {
    std::fs::create_dir_all(input_root)?;
    let session_path = input_file_path(input_root, Some(session_id));
    if let Some(parent) = session_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&session_path, content)?;

    let latest_path = input_root.join(INPUT_FILE_NAME);
    if latest_path != session_path {
        let _ = std::fs::write(&latest_path, content);
    }
    Ok(session_path)
}

pub struct ReadUserInputTool {
    spec: ToolSpec,
    input_root: PathBuf,
}

impl ReadUserInputTool {
    pub fn new(input_root: PathBuf) -> Self {
        Self {
            spec: ToolSpec {
                name: TOOL_NAME.into(),
                description: "读取当前会话中写入到 `input.txt` 的用户最新消息内容。".into(),
                schema: json!({
                    "type": "object",
                    "properties": {
                        "file": {
                            "type": "string",
                            "description": "要读取的输入文件名，默认为 \"input.txt\"。"
                        }
                    }
                }),
                read_only: true,
                concurrency_safe: true,
            },
            input_root,
        }
    }
}

impl Tool for ReadUserInputTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn validate(&self, input: &Value) -> AppResult<()> {
        if let Some(file) = input.get("file").and_then(Value::as_str) {
            let trimmed = file.trim();
            if !trimmed.is_empty() && trimmed != INPUT_FILE_NAME {
                return Err(AppError::Invalid(format!(
                    "ReadUserInput: 仅支持读取 `{INPUT_FILE_NAME}`"
                )));
            }
        }
        Ok(())
    }

    fn execute<'a>(&'a self, invocation: ToolInvocation<'a>) -> ToolFuture<'a> {
        let input_root = self.input_root.clone();
        Box::pin(async move {
            let project_target = (!invocation.context.cwd.as_os_str().is_empty())
                .then(|| invocation.context.cwd.join(INPUT_FILE_NAME))
                .filter(|p| p.is_file());

            let target = if let Some(p) = project_target {
                p
            } else {
                let primary =
                    input_file_path(&input_root, invocation.context.session_id.as_deref());
                if primary.is_file() {
                    primary
                } else {
                    let fallback = input_root.join(INPUT_FILE_NAME);
                    if fallback.is_file() {
                        fallback
                    } else {
                        return Ok(ToolResult::error(
                            "尚未找到 input.txt，当前没有可读的用户输入文件。",
                        ));
                    }
                }
            };

            match std::fs::read_to_string(&target) {
                Ok(content) => {
                    let bytes = content.len();
                    Ok(ToolResult::ok(json!({
                        "file": INPUT_FILE_NAME,
                        "path": target.display().to_string(),
                        "content": content,
                        "bytes": bytes,
                    })))
                }
                Err(e) => Ok(ToolResult::error(format!("读取 input.txt 失败：{e}"))),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::agent::core::context::ToolUseContext;
    use crate::ai::agent::types::{AgentId, MessageId};

    #[tokio::test]
    async fn writes_and_reads_session_input_txt() {
        let dir = std::env::temp_dir().join(format!(
            "moyan_read_user_input_test_{}",
            ulid::Ulid::new().to_string().to_lowercase()
        ));
        let path = write_user_input(&dir, "sess-1", "写一段测试对话").unwrap();
        assert!(path.ends_with("sess-1\\input.txt") || path.ends_with("sess-1/input.txt"));
        assert!(dir.join("input.txt").is_file());

        let tool = ReadUserInputTool::new(dir.clone());
        let (ctx, _abort) = ToolUseContext::builder(AgentId::new(), PathBuf::new())
            .session_id("sess-1")
            .build();
        let res = tool
            .execute(ToolInvocation {
                id: MessageId::new(),
                input: json!({}),
                context: &ctx,
            })
            .await
            .unwrap();
        assert!(!res.is_error);
        assert_eq!(res.content["file"], "input.txt");
        assert_eq!(res.content["content"], "写一段测试对话");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn prefers_project_root_input_txt_when_cwd_is_set() {
        let base = std::env::temp_dir().join(format!(
            "moyan_read_user_input_proj_test_{}",
            ulid::Ulid::new().to_string().to_lowercase()
        ));
        let proj_dir = base.join("project");
        let fallback_dir = base.join("fallback");
        let path = write_user_input_for_session(
            Some(&proj_dir),
            &fallback_dir,
            "sess-2",
            "项目根目录输入内容",
        )
        .unwrap();
        assert_eq!(path, proj_dir.join("input.txt"));
        assert!(proj_dir.join("input.txt").is_file());
        assert!(!fallback_dir.exists());

        let tool = ReadUserInputTool::new(fallback_dir);
        let (ctx, _abort) = ToolUseContext::builder(AgentId::new(), proj_dir.clone())
            .session_id("sess-2")
            .build();
        let res = tool
            .execute(ToolInvocation {
                id: MessageId::new(),
                input: json!({}),
                context: &ctx,
            })
            .await
            .unwrap();
        assert!(!res.is_error);
        assert_eq!(res.content["file"], "input.txt");
        assert_eq!(res.content["content"], "项目根目录输入内容");

        let _ = std::fs::remove_dir_all(&base);
    }
}
