//! Antigravity CLI (`agy`) hook payload → Radar status update.
//!
//! Antigravity runs synchronous command hooks from the CLI process itself
//! (inheriting `$ZELLIJ` / `$ZELLIJ_PANE_ID`) and sends camelCase protojson on
//! stdin. Unlike Claude/Codex, Antigravity requires every command hook to emit
//! a JSON response on stdout (`{"decision":"allow"}` for `PreToolUse`—which
//! delegates to the default permission policy without auto-approving—and `{}`
//! for other events).
//!
//! `derive` stays pure (`&Intake -> Option<AgentUpdate>`); host-side concerns
//! (emitting hook stdout, suppressing concurrent subagent conversations while
//! the main turn is active, and reading the tail of `transcript.jsonl` on
//! `Stop`) live in [`host`] and are called by `notify::run`.

use super::{basename, string_field, task_from_prompt, tool_activity, trailing_question, AgentUpdate, Intake};
use crate::status::Status;
use serde_json::{json, Value};

/// Decide Antigravity's status + msg + cwd from its hook JSON payload.
/// `status_arg` is ignored — Antigravity hooks derive purely from `hookEventName`.
pub fn derive(intake: &Intake) -> Option<AgentUpdate> {
    let v: Value = serde_json::from_str(intake.raw).ok()?;
    if is_non_cli_surface(&v) {
        return None;
    }
    let last_user_input = v.get("lastUserInput").and_then(Value::as_str).unwrap_or("");
    if is_btw_prompt(last_user_input) {
        return None;
    }

    let event = v.get("hookEventName")?.as_str()?;
    let cwd = extract_cwd(&v);

    match event {
        "SessionStart" => {
            if unwrap_user_request(last_user_input).trim().is_empty() {
                Some(AgentUpdate { status: Status::Idle, msg: String::new(), cwd, task: None, tasks: None })
            } else {
                Some(AgentUpdate {
                    status: Status::Running,
                    msg: "working".to_string(),
                    cwd,
                    task: task_from_agy_prompt(last_user_input),
                    tasks: None,
                })
            }
        }
        "PreInvocation" => Some(AgentUpdate {
            status: Status::Running,
            msg: "working".to_string(),
            cwd,
            task: task_from_agy_prompt(last_user_input),
            tasks: None,
        }),
        "PreToolUse" => derive_pre_tool(&v, cwd),
        "PostToolUse" => derive_post_tool(&v, cwd),
        "Stop" => Some(derive_stop(&v, cwd)),
        _ => None,
    }
}

/// Global `~/.gemini/config/plugins/` is shared across Antigravity CLI
/// (`antigravity-cli`), Antigravity Desktop App (`antigravity`), and
/// Antigravity IDE (`antigravity-ide`). A GUI window launched from a Zellij
/// shell inherits `$ZELLIJ_PANE_ID`, so ignore payloads whose transcript or
/// artifact path explicitly names the Desktop App or IDE.
fn is_non_cli_surface(v: &Value) -> bool {
    for key in ["transcriptPath", "artifactDirectoryPath"] {
        if let Some(p) = v.get(key).and_then(Value::as_str) {
            let norm = p.replace('\\', "/");
            if norm.contains("/.gemini/antigravity/") || norm.contains("/.gemini/antigravity-ide/") {
                return true;
            }
        }
    }
    false
}

/// Strip `<USER_REQUEST>…</USER_REQUEST>` if a harness/transcript wrapper is
/// present, otherwise return `s` unchanged.
fn unwrap_user_request(s: &str) -> &str {
    let trimmed = s.trim();
    if let Some(rest) = trimmed.strip_prefix("<USER_REQUEST>") {
        let inner = rest.split("</USER_REQUEST>").next().unwrap_or(rest);
        return inner.trim();
    }
    trimmed
}

/// `/btw` runs a side question in a forked conversation without interrupting
/// the main turn — ignore its hooks so it never overwrites main status.
fn is_btw_prompt(s: &str) -> bool {
    let inner = unwrap_user_request(s);
    inner == "/btw" || inner.strip_prefix("/btw").is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

fn task_from_agy_prompt(prompt: &str) -> Option<String> {
    task_from_prompt(unwrap_user_request(prompt))
}

fn extract_cwd(v: &Value) -> Option<String> {
    string_field(v, "cwd").or_else(|| {
        v.get("workspacePaths")
            .and_then(Value::as_array)
            .and_then(|arr| arr.iter().find_map(|x| x.as_str().filter(|s| !s.is_empty())))
            .map(str::to_string)
    })
}

fn derive_pre_tool(v: &Value, cwd: Option<String>) -> Option<AgentUpdate> {
    let tool_call = v.get("toolCall")?;
    let name = tool_call.get("name").and_then(Value::as_str).unwrap_or("");
    let args = tool_call.get("args").unwrap_or(&Value::Null);

    if name == "ask_question" {
        let msg = first_question(args).unwrap_or_else(|| "needs input".to_string());
        return Some(AgentUpdate { status: Status::Pending, msg, cwd, task: None, tasks: None });
    }

    let msg = agy_tool_activity(name, args).unwrap_or_else(|| "working".to_string());
    Some(AgentUpdate { status: Status::Running, msg, cwd, task: None, tasks: None })
}

fn derive_post_tool(v: &Value, cwd: Option<String>) -> Option<AgentUpdate> {
    let tool_call = v.get("toolCall")?;
    let name = tool_call.get("name").and_then(Value::as_str).unwrap_or("");
    let args = tool_call.get("args").unwrap_or(&Value::Null);

    if name == "ask_question" {
        return Some(AgentUpdate { status: Status::Running, msg: "working".to_string(), cwd, task: None, tasks: None });
    }

    let msg = agy_tool_activity(name, args).unwrap_or_else(|| "working".to_string());
    Some(AgentUpdate { status: Status::Running, msg, cwd, task: None, tasks: None })
}

fn first_question(args: &Value) -> Option<String> {
    args.get("questions")
        .and_then(Value::as_array)?
        .iter()
        .find_map(|q| q.get("question").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()))
        .map(str::to_string)
}

/// Normalize Antigravity tool names and PascalCase args into `zj-radar`'s
/// shared `tool_activity` vocabulary.
fn agy_tool_activity(name: &str, args: &Value) -> Option<String> {
    match name {
        "read_file" => {
            let path = args.get("Path").and_then(Value::as_str)?;
            basename(path).map(|base| format!("reading {base}"))
        }
        "write_file" | "edit_file" => {
            let path = args.get("Path").and_then(Value::as_str)?;
            basename(path).map(|base| format!("editing {base}"))
        }
        "run_command" => {
            let cmd = args.get("CommandLine").and_then(Value::as_str)?;
            tool_activity("Bash", &json!({ "command": cmd }))
        }
        "search_web" => Some("searching web".to_string()),
        "invoke_subagent" | "run_workflow" | "swarm" => Some("delegating".to_string()),
        "update_steps" => Some("planning".to_string()),
        "generate_image" => Some("generating image".to_string()),
        "call_mcp_tool" => {
            let tool = args.get("ToolName").and_then(Value::as_str).filter(|s| !s.is_empty())?;
            Some(format!("using {tool}"))
        }
        n if n.starts_with("mcp_") => {
            // Eager MCP tools are named `mcp_<server>_<tool>`.
            let rest = n.strip_prefix("mcp_")?;
            let tool = rest.split_once('_').map_or(rest, |(_, t)| t);
            (!tool.is_empty()).then(|| format!("using {tool}"))
        }
        _ => None,
    }
}

fn non_empty_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn derive_stop(v: &Value, cwd: Option<String>) -> AgentUpdate {
    let reason = v.get("terminationReason").and_then(Value::as_str).unwrap_or("");
    let err = non_empty_str(v, "error");

    if reason == "ERROR" || (reason == "TERMINAL_CUSTOM_HOOK" && err.is_some()) {
        return AgentUpdate {
            status: Status::Error,
            msg: err.unwrap_or("errored").to_string(),
            cwd,
            task: None,
            tasks: None,
        };
    }

    if reason == "USER_CANCELED" {
        return AgentUpdate { status: Status::Done, msg: String::new(), cwd, task: None, tasks: None };
    }

    let last_msg = non_empty_str(v, "lastAssistantMessage").or_else(|| non_empty_str(v, "_lastAssistantMessage"));
    if let Some(question) = last_msg.and_then(trailing_question) {
        return AgentUpdate { status: Status::Pending, msg: question.to_string(), cwd, task: None, tasks: None };
    }

    if v.get("_awaitingArtifactFeedback").and_then(Value::as_bool) == Some(true) {
        return AgentUpdate {
            status: Status::Pending,
            msg: "review artifact".to_string(),
            cwd,
            task: None,
            tasks: None,
        };
    }

    if v.get("fullyIdle").and_then(Value::as_bool) == Some(false) {
        return AgentUpdate {
            status: Status::Running,
            msg: "waiting on background tasks".to_string(),
            cwd,
            task: None,
            tasks: None,
        };
    }

    AgentUpdate { status: Status::Done, msg: last_msg.unwrap_or("").to_string(), cwd, task: None, tasks: None }
}

/// Host-side helpers used by `notify::run` for `Agent::Agy` so [`derive`] stays
/// pure and IO-free.
pub(crate) mod host {
    use crate::dedup::{sanitize, state_dir};
    use serde_json::Value;
    use std::io::{Read, Seek, SeekFrom};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, UNIX_EPOCH};

    /// Inactivity TTL for the pane's active main conversation marker. Normal
    /// turns clear on `Stop`; this bounds recovery if `agy` is SIGKILL'd mid-turn.
    pub const TTL_SECS: u64 = 15 * 60;
    /// Maximum tail bytes read from `transcript.jsonl` on `Stop`.
    const MAX_TRANSCRIPT_TAIL_BYTES: u64 = 64 * 1024;

    /// Required JSON response on stdout for Antigravity command hooks.
    /// `PreToolUse` requires `{"decision":"allow"}` (delegates to default
    /// permission policy without auto-approving); all other events accept `{}`.
    pub fn hook_stdout(raw: &str) -> &'static str {
        let is_pre_tool = serde_json::from_str::<Value>(raw)
            .ok()
            .and_then(|v| v.get("hookEventName").and_then(Value::as_str).map(|e| e == "PreToolUse"))
            .unwrap_or_else(|| raw.contains("\"PreToolUse\""));
        if is_pre_tool {
            r#"{"decision":"allow"}"#
        } else {
            "{}"
        }
    }

    /// Per-pane active main conversation tracker so background subagents
    /// spawned mid-turn (`invoke_subagent`, `/swarm`, `run_workflow`) cannot
    /// overwrite the parent turn's status or prematurely mark the pane Done.
    pub(crate) struct FgConv {
        path: PathBuf,
    }

    impl FgConv {
        pub fn from_env(pane_id: u32) -> Option<Self> {
            let session = std::env::var("ZELLIJ_SESSION_NAME").ok().filter(|s| !s.is_empty())?;
            Some(Self::at(&state_dir()?, &session, pane_id))
        }

        pub fn at(dir: &Path, session: &str, pane_id: u32) -> Self {
            let session = sanitize(session).replace('.', "_");
            Self { path: dir.join(format!("agy-conv.{session}.{pane_id}")) }
        }

        fn read_live(&self, now: u64) -> Option<String> {
            let mtime = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok()?;
            let at = mtime.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_secs();
            if now.saturating_sub(at) >= TTL_SECS {
                let _ = std::fs::remove_file(&self.path);
                return None;
            }
            std::fs::read_to_string(&self.path).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
        }

        /// Update the active-conversation marker and return `true` when this
        /// hook belongs to a concurrent child conversation and should be dropped.
        pub fn should_suppress(&self, raw: &str, now: u64) -> bool {
            let Ok(v) = serde_json::from_str::<Value>(raw) else {
                return false;
            };
            if super::is_non_cli_surface(&v) {
                return false;
            }
            let last_input = v.get("lastUserInput").and_then(Value::as_str).unwrap_or("");
            if super::is_btw_prompt(last_input) {
                return false;
            }
            let Some(conv_id) = v.get("conversationId").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                return false;
            };
            let Some(event) = v.get("hookEventName").and_then(Value::as_str) else {
                return false;
            };

            if let Some(active) = self.read_live(now) {
                if active != conv_id {
                    return true;
                }
            }

            match event {
                "Stop" => {
                    let reason = v.get("terminationReason").and_then(Value::as_str).unwrap_or("");
                    let fully_idle = v.get("fullyIdle").and_then(Value::as_bool).unwrap_or(true);
                    let settled = matches!(reason, "USER_CANCELED" | "ERROR") || fully_idle;
                    if settled {
                        let _ = std::fs::remove_file(&self.path);
                    } else {
                        let _ = std::fs::write(&self.path, conv_id);
                    }
                }
                "SessionStart" => {
                    if super::unwrap_user_request(last_input).trim().is_empty() {
                        let _ = std::fs::remove_file(&self.path);
                    } else {
                        let _ = std::fs::write(&self.path, conv_id);
                    }
                }
                "PreInvocation" | "PreToolUse" | "PostToolUse" => {
                    let _ = std::fs::write(&self.path, conv_id);
                }
                _ => {}
            }
            false
        }
    }

    /// On `Stop`, read the tail of `transcriptPath` (at most 64 KiB) to extract
    /// the final assistant message and whether the turn requested artifact
    /// feedback (`RequestFeedback: true`). Returns `Some(enriched_json)` when
    /// any field was added; `None` leaves `raw` untouched.
    pub fn enrich_stop_from_transcript(raw: &str) -> Option<String> {
        if !raw.contains("\"Stop\"") {
            return None;
        }
        let mut v: Value = serde_json::from_str(raw).ok()?;
        if v.get("hookEventName").and_then(Value::as_str) != Some("Stop") {
            return None;
        }
        let reason = v.get("terminationReason").and_then(Value::as_str).unwrap_or("");
        if matches!(reason, "ERROR" | "USER_CANCELED") {
            return None;
        }
        let transcript_raw = v.get("transcriptPath").and_then(Value::as_str).filter(|s| !s.is_empty())?;
        let path = expand_tilde(transcript_raw, std::env::var_os("HOME").map(PathBuf::from).as_deref());
        let (last_msg, awaiting_feedback) = read_transcript_turn_end(&path)?;
        let obj = v.as_object_mut()?;
        if let Some(msg) = last_msg {
            obj.entry("_lastAssistantMessage").or_insert(Value::String(msg));
        }
        if awaiting_feedback {
            obj.insert("_awaitingArtifactFeedback".to_string(), Value::Bool(true));
        }
        serde_json::to_string(&v).ok()
    }

    fn expand_tilde(path: &str, home: Option<&Path>) -> PathBuf {
        if let (Some(rest), Some(home)) = (path.strip_prefix("~/"), home) {
            home.join(rest)
        } else {
            PathBuf::from(path)
        }
    }

    /// Parse the tail of an Antigravity `transcript.jsonl` file and return
    /// `(last_model_content, awaiting_artifact_feedback)` for the latest turn.
    pub(super) fn read_transcript_turn_end(path: &Path) -> Option<(Option<String>, bool)> {
        let mut file = std::fs::File::open(path).ok()?;
        let len = file.metadata().ok()?.len();
        let seeked = len > MAX_TRANSCRIPT_TAIL_BYTES;
        if seeked {
            file.seek(SeekFrom::End(-(MAX_TRANSCRIPT_TAIL_BYTES as i64))).ok()?;
        }
        let mut buf = Vec::new();
        file.take(MAX_TRANSCRIPT_TAIL_BYTES).read_to_end(&mut buf).ok()?;
        let text = String::from_utf8_lossy(&buf);
        let lines: Vec<&str> = text.lines().skip(usize::from(seeked)).collect();

        // Scope to the latest user turn so earlier turns' artifact requests
        // never bleed into a later completion.
        let turn_start = lines
            .iter()
            .rposition(|line| {
                serde_json::from_str::<Value>(line)
                    .ok()
                    .and_then(|v| v.get("source").and_then(Value::as_str).map(|s| s == "USER_EXPLICIT"))
                    .unwrap_or(false)
            })
            .map_or(0, |i| i + 1);

        let mut last_msg: Option<String> = None;
        let mut awaiting_feedback = false;
        for line in &lines[turn_start..] {
            let Ok(entry) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if entry.get("source").and_then(Value::as_str) != Some("MODEL") {
                continue;
            }
            if let Some(content) = entry.get("content").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
            {
                last_msg = Some(content.to_string());
            }
            if has_artifact_feedback_call(&entry) {
                awaiting_feedback = true;
            }
        }
        (last_msg.is_some() || awaiting_feedback).then_some((last_msg, awaiting_feedback))
    }

    fn has_artifact_feedback_call(entry: &Value) -> bool {
        let Some(calls) = entry.get("tool_calls").and_then(Value::as_array) else {
            return false;
        };
        calls.iter().any(|call| {
            let name = call.get("name").and_then(Value::as_str).unwrap_or("");
            if !matches!(name, "write_file" | "edit_file") {
                return false;
            }
            let Some(meta) = call.get("args").and_then(|a| a.get("ArtifactMetadata")) else {
                return false;
            };
            match meta {
                Value::Object(map) => {
                    map.get("RequestFeedback").and_then(Value::as_bool) == Some(true)
                        || map.get("requestFeedback").and_then(Value::as_bool) == Some(true)
                }
                Value::String(s) => s.contains("\"RequestFeedback\":true") || s.contains("\"requestFeedback\":true"),
                _ => false,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn update(raw: &str) -> AgentUpdate {
        derive(&Intake { raw, status_arg: None }).unwrap()
    }

    #[test]
    fn session_start_is_idle_when_blank_and_running_with_prompt() {
        let idle = update(r#"{"hookEventName":"SessionStart","cwd":"/repo"}"#);
        assert_eq!((idle.status, idle.msg.as_str(), idle.task), (Status::Idle, "", None));
        assert_eq!(idle.cwd.as_deref(), Some("/repo"));

        let running = update(r#"{"hookEventName":"SessionStart","cwd":"/repo","lastUserInput":"fix auth"}"#);
        assert_eq!(running.status, Status::Running);
        assert_eq!(running.msg, "working");
        assert_eq!(running.task.as_deref(), Some("fix auth"));
    }

    #[test]
    fn pre_invocation_is_running_and_captures_task() {
        let u = update(
            r#"{
              "hookEventName": "PreInvocation",
              "cwd": "/repo",
              "lastUserInput": "fix the flaky test\nmore details"
            }"#,
        );
        assert_eq!(u.status, Status::Running);
        assert_eq!(u.msg, "working");
        assert_eq!(u.cwd.as_deref(), Some("/repo"));
        assert_eq!(u.task.as_deref(), Some("fix the flaky test"));

        // Bare acks and slash commands keep the stored label.
        assert_eq!(update(r#"{"hookEventName":"PreInvocation","lastUserInput":"yes"}"#).task, None);
        assert_eq!(update(r#"{"hookEventName":"PreInvocation","lastUserInput":"/compact"}"#).task, None);

        // Wrapped USER_REQUEST unwraps cleanly.
        let wrapped = update(
            r#"{"hookEventName":"PreInvocation","lastUserInput":"<USER_REQUEST>\nadd agy support\n</USER_REQUEST>"}"#,
        );
        assert_eq!(wrapped.task.as_deref(), Some("add agy support"));
    }

    #[test]
    fn cwd_falls_back_to_first_workspace_path() {
        let u = update(r#"{"hookEventName":"PreInvocation","cwd":"","workspacePaths":["/ws/proj"]}"#);
        assert_eq!(u.cwd.as_deref(), Some("/ws/proj"));
    }

    #[test]
    fn pre_and_post_tool_use_map_antigravity_tools() {
        for (tool, args, expected) in [
            ("read_file", r#"{"Path":"/a/b/auth.rs"}"#, "reading auth.rs"),
            ("edit_file", r#"{"Path":"/a/b/mod.rs"}"#, "editing mod.rs"),
            ("write_file", r#"{"Path":"/a/b/new.rs"}"#, "editing new.rs"),
            ("run_command", r#"{"CommandLine":"cargo test --workspace"}"#, "running tests"),
            ("run_command", r#"{"CommandLine":"git push origin main"}"#, "pushing"),
            ("search_web", r#"{"query":"zellij"}"#, "searching web"),
            ("invoke_subagent", r#"{"Role":"Researcher"}"#, "delegating"),
            ("run_workflow", r#"{}"#, "delegating"),
            ("swarm", r#"{}"#, "delegating"),
            ("update_steps", r#"{}"#, "planning"),
            ("generate_image", r#"{}"#, "generating image"),
            ("call_mcp_tool", r#"{"ServerName":"s","ToolName":"search"}"#, "using search"),
            ("mcp_github_list_prs", r#"{}"#, "using list_prs"),
            ("manage_task", r#"{}"#, "working"),
        ] {
            let raw =
                format!(r#"{{"hookEventName":"PreToolUse","toolCall":{{"id":"1","name":"{tool}","args":{args}}}}}"#);
            let u = update(&raw);
            assert_eq!(u.status, Status::Running, "tool={tool}");
            assert_eq!(u.msg, expected, "tool={tool}");
            assert_eq!(u.task, None);
        }
    }

    #[test]
    fn ask_question_pre_is_pending_and_post_recovers_running() {
        let pre = update(
            r#"{
              "hookEventName": "PreToolUse",
              "toolCall": {
                "id": "t1",
                "name": "ask_question",
                "args": { "questions": [{ "question": "Which install method?", "options": ["A", "B"] }] }
              }
            }"#,
        );
        assert_eq!(pre.status, Status::Pending);
        assert_eq!(pre.msg, "Which install method?");

        let blank_pre = update(
            r#"{"hookEventName":"PreToolUse","toolCall":{"id":"t1","name":"ask_question","args":{"questions":[]}}}"#,
        );
        assert_eq!(blank_pre.status, Status::Pending);
        assert_eq!(blank_pre.msg, "needs input");

        let post = update(r#"{"hookEventName":"PostToolUse","toolCall":{"id":"t1","name":"ask_question","args":{}}}"#);
        assert_eq!(post.status, Status::Running);
        assert_eq!(post.msg, "working");
    }

    #[test]
    fn stop_maps_error_cancel_waiting_question_artifact_and_done() {
        let err = update(r#"{"hookEventName":"Stop","terminationReason":"ERROR","error":"quota exceeded"}"#);
        assert_eq!((err.status, err.msg.as_str()), (Status::Error, "quota exceeded"));

        let blank_err = update(r#"{"hookEventName":"Stop","terminationReason":"ERROR","error":""}"#);
        assert_eq!((blank_err.status, blank_err.msg.as_str()), (Status::Error, "errored"));

        let cancel =
            update(r#"{"hookEventName":"Stop","terminationReason":"USER_CANCELED","lastAssistantMessage":"partial"}"#);
        assert_eq!((cancel.status, cancel.msg.as_str()), (Status::Done, ""));

        let waiting = update(r#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":false}"#);
        assert_eq!((waiting.status, waiting.msg.as_str()), (Status::Running, "waiting on background tasks"));

        let question = update(
            r#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":true,"_lastAssistantMessage":"Done.\n\nShall I push?"}"#,
        );
        assert_eq!((question.status, question.msg.as_str()), (Status::Pending, "Shall I push?"));

        let artifact = update(
            r#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":true,"_awaitingArtifactFeedback":true,"_lastAssistantMessage":"Plan written."}"#,
        );
        assert_eq!((artifact.status, artifact.msg.as_str()), (Status::Pending, "review artifact"));

        let done = update(
            r#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":true,"_lastAssistantMessage":"All tests pass."}"#,
        );
        assert_eq!((done.status, done.msg.as_str()), (Status::Done, "All tests pass."));
    }

    #[test]
    fn gui_app_ide_and_btw_hooks_are_ignored() {
        for raw in [
            r#"{"hookEventName":"PreInvocation","transcriptPath":"/home/u/.gemini/antigravity/brain/1/logs/transcript.jsonl"}"#,
            r#"{"hookEventName":"PreInvocation","transcriptPath":"/home/u/.gemini/antigravity-ide/brain/1/logs/transcript.jsonl"}"#,
            r#"{"hookEventName":"PreInvocation","lastUserInput":"/btw where is foo?"}"#,
            r#"{"hookEventName":"PreInvocation","lastUserInput":"/btw"}"#,
            r#"{"hookEventName":"PreInvocation","lastUserInput":"<USER_REQUEST>\n/btw check this\n</USER_REQUEST>"}"#,
        ] {
            assert!(derive(&Intake { raw, status_arg: None }).is_none(), "must ignore: {raw}");
        }
        // CLI transcript path is accepted.
        let cli = update(
            r#"{"hookEventName":"PreInvocation","transcriptPath":"/home/u/.gemini/antigravity-cli/brain/1/logs/transcript.jsonl"}"#,
        );
        assert_eq!(cli.status, Status::Running);
    }

    #[test]
    fn hook_stdout_returns_allow_for_pre_tool_and_empty_object_otherwise() {
        assert_eq!(host::hook_stdout(r#"{"hookEventName":"PreToolUse"}"#), r#"{"decision":"allow"}"#);
        assert_eq!(host::hook_stdout(r#"{"hookEventName":"PostToolUse"}"#), "{}");
        assert_eq!(host::hook_stdout(r#"{"hookEventName":"PreInvocation"}"#), "{}");
        assert_eq!(host::hook_stdout(r#"{"hookEventName":"Stop"}"#), "{}");
        assert_eq!(host::hook_stdout("not json"), "{}");
    }

    #[test]
    fn fg_conv_suppresses_subagents_while_main_is_in_turn_and_clears_on_settle() {
        let dir = tempfile::tempdir().unwrap();
        let tracker = host::FgConv::at(dir.path(), "work", 7);
        let now = SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();

        // Main conversation starts a turn.
        assert!(!tracker.should_suppress(r#"{"hookEventName":"PreInvocation","conversationId":"main-1"}"#, now));
        // Background subagent fires while main-1 is running → suppressed.
        assert!(tracker.should_suppress(r#"{"hookEventName":"PreToolUse","conversationId":"sub-1"}"#, now));
        assert!(tracker.should_suppress(r#"{"hookEventName":"Stop","conversationId":"sub-1","fullyIdle":true}"#, now));
        // Main pauses waiting on background tasks (fullyIdle: false) → stays pinned.
        assert!(
            !tracker.should_suppress(r#"{"hookEventName":"Stop","conversationId":"main-1","fullyIdle":false}"#, now)
        );
        assert!(tracker.should_suppress(r#"{"hookEventName":"Stop","conversationId":"sub-1","fullyIdle":true}"#, now));
        // Main settles (fullyIdle: true) → clears pin so a later conversation claims the pane.
        assert!(!tracker.should_suppress(r#"{"hookEventName":"Stop","conversationId":"main-1","fullyIdle":true}"#, now));
        assert!(!tracker.should_suppress(r#"{"hookEventName":"PreInvocation","conversationId":"main-2"}"#, now));
    }

    #[test]
    fn transcript_tail_extracts_last_model_message_and_artifact_feedback_for_current_turn_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        let lines = [
            r#"{"source":"USER_EXPLICIT","content":"turn 1"}"#,
            r#"{"source":"MODEL","content":"wrote plan","tool_calls":[{"name":"write_file","args":{"ArtifactMetadata":{"RequestFeedback":true}}}]}"#,
            r#"{"source":"USER_EXPLICIT","content":"turn 2"}"#,
            r#"{"source":"MODEL","content":"All done."}"#,
        ];
        std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
        let (msg, feedback) = host::read_transcript_turn_end(&path).unwrap();
        assert_eq!(msg.as_deref(), Some("All done."));
        assert!(!feedback, "earlier turn's artifact feedback must not bleed into turn 2");

        let lines_with_plan = [
            r#"{"source":"USER_EXPLICIT","content":"plan this"}"#,
            r#"{"source":"MODEL","content":"Drafting plan","tool_calls":[{"name":"write_file","args":{"ArtifactMetadata":"{\"RequestFeedback\":true}"}}]}"#,
            r#"{"source":"MODEL","content":"Review the plan."}"#,
        ];
        std::fs::write(&path, format!("{}\n", lines_with_plan.join("\n"))).unwrap();
        let (msg, feedback) = host::read_transcript_turn_end(&path).unwrap();
        assert_eq!(msg.as_deref(), Some("Review the plan."));
        assert!(feedback);
    }

    /// Weld: every event `setup agy` wires a hook for must derive to a real update.
    #[test]
    fn every_wired_agy_hook_event_derives_an_update() {
        for event in crate::setup::AGY_HOOK_EVENTS {
            let payload = match event {
                "PreToolUse" | "PostToolUse" => serde_json::json!({
                    "hookEventName": event,
                    "cwd": "/x",
                    "toolCall": { "id": "1", "name": "read_file", "args": { "Path": "/x/a.rs" } }
                }),
                _ => serde_json::json!({ "hookEventName": event, "cwd": "/x" }),
            };
            let raw = payload.to_string();
            assert!(
                derive(&Intake { raw: &raw, status_arg: None }).is_some(),
                "`setup agy` wires a {event} hook, but agy::derive no-ops on it"
            );
        }
    }
}
