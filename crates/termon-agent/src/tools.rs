//! The `termon` tools Claude gets: the only way it can touch a server.
//! Every call goes through the session's [`Gate`] and, when the gate says
//! so, the user's approval, before the [`Backend`] runs anything.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use rmcp::{
    ErrorData, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
};
use serde::Deserialize;
use tokio::sync::mpsc;

use crate::policy::{Action, Decision, Gate, Ruling};
use crate::{AgentEvent, AuditEntry, Outcome};

/// A boxed, sendable future.
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// The most text of a file Claude gets.
pub const MAX_READ: usize = 256 * 1024;
/// The most text Claude may write in one go.
pub const MAX_WRITE: usize = 1024 * 1024;
/// The most entries of a listing Claude gets.
pub const MAX_ENTRIES: usize = 1000;

/// What a command printed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandResult {
    pub status: Option<u32>,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: Option<u64>,
}

/// Does the work on the server, over the tab's connection. Errors are
/// shown to Claude as they are, so they must not contain secrets.
pub trait Backend: Send + Sync + 'static {
    /// Runs one command on a channel of its own, with the backend's own
    /// time and output limits.
    fn run_command(&self, command: String) -> BoxFuture<Result<CommandResult, String>>;
    /// The file's text, at most `limit` bytes; `Ok(None)` if it doesn't exist.
    fn read_file(&self, path: String, limit: usize) -> BoxFuture<Result<Option<String>, String>>;
    fn list_dir(&self, path: String) -> BoxFuture<Result<Vec<DirEntry>, String>>;
    /// Writes `content`, but only if the file still holds `expected`
    /// (`None`: still doesn't exist). Keeps the file's mode and owner.
    fn write_file(
        &self,
        path: String,
        content: String,
        expected: Option<String>,
    ) -> BoxFuture<Result<(), String>>;
}

/// Asks the user. Resolves when they answer; dropping the question (the
/// panel closed) must resolve to [`Decision::Deny`].
pub trait Approver: Send + Sync + 'static {
    fn approve(&self, action: Action) -> BoxFuture<Decision>;
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct CommandParams {
    /// The shell command to run on the server, as you would type it.
    command: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SuggestParams {
    /// One line for the user's shell prompt, as they would type it.
    command: String,
}

/// The longest command Claude may suggest.
pub const MAX_SUGGESTION: usize = 4096;

/// Why `command` can't be suggested: it must be one line the user can read
/// in full before running it. A newline or other control character could
/// run it, or something else, when typed.
pub(crate) fn check_suggestion(command: &str) -> Result<&str, &'static str> {
    let command = command.trim();
    if command.is_empty() {
        Err("The command is empty.")
    } else if command.len() > MAX_SUGGESTION {
        Err("That's too long to suggest; keep it under 4 KiB.")
    } else if command.chars().any(char::is_control) {
        Err("Suggest one line without control characters (no newlines or tabs).")
    } else {
        Ok(command)
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct PathParams {
    /// An absolute path on the server.
    path: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct WriteParams {
    /// An absolute path on the server.
    path: String,
    /// The file's complete new text.
    content: String,
}

/// The tool server for one agent session.
#[derive(Clone)]
pub(crate) struct TermonTools {
    backend: Arc<dyn Backend>,
    approver: Arc<dyn Approver>,
    gate: Arc<Mutex<Gate>>,
    events: mpsc::UnboundedSender<AgentEvent>,
    #[allow(dead_code)] // Read by the `tool_handler` expansion.
    tool_router: ToolRouter<TermonTools>,
}

impl TermonTools {
    pub(crate) fn new(
        backend: Arc<dyn Backend>,
        approver: Arc<dyn Approver>,
        gate: Gate,
        events: mpsc::UnboundedSender<AgentEvent>,
    ) -> Self {
        Self {
            backend,
            approver,
            gate: Arc::new(Mutex::new(gate)),
            events,
            tool_router: Self::tool_router(),
        }
    }

    /// The session's gate, to change its mode while it runs.
    pub(crate) fn gate(&self) -> Arc<Mutex<Gate>> {
        self.gate.clone()
    }

    /// Asks the gate, then the user if needed. `Err` is the refusal shown
    /// to Claude.
    async fn permit(&self, action: &Action) -> Result<(), &'static str> {
        match self.rule(action) {
            Ruling::Allowed => Ok(()),
            Ruling::Forbidden(why) => {
                self.audit(action, Outcome::Forbidden);
                Err(why)
            }
            Ruling::Ask => {
                let decision = self.approver.approve(action.clone()).await;
                if let Ok(mut gate) = self.gate.lock() {
                    gate.record(action, decision);
                }
                if decision == Decision::Deny {
                    self.audit(action, Outcome::Denied);
                    Err("The user declined this. Don't retry it; ask them instead.")
                } else {
                    Ok(())
                }
            }
        }
    }

    /// The gate's ruling, before asking anyone.
    fn rule(&self, action: &Action) -> Ruling {
        let ruling = self.gate.lock().map(|g| g.rule(action));
        ruling.unwrap_or(Ruling::Forbidden("The agent is unavailable."))
    }

    fn audit(&self, action: &Action, outcome: Outcome) {
        self.report(action, outcome, None);
    }

    /// Audits `action` with what it returned, for the user to see.
    fn report(&self, action: &Action, outcome: Outcome, output: Option<&str>) {
        let output = output.map(|text| {
            if text.len() <= crate::OUTPUT_SHOWN {
                return text.to_owned();
            }
            let mut end = crate::OUTPUT_SHOWN;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            format!("{}\n…", &text[..end])
        });
        let _ = self.events.send(AgentEvent::Audit(AuditEntry {
            action: action.summary(),
            tool: crate::policy::tool_of(action),
            outcome,
            output,
        }));
    }
}

fn refusal(why: &str) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(why.to_owned())])
}

fn text(body: String) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(body)])
}

/// How Claude sees a command's result.
pub(crate) fn describe(result: &CommandResult) -> String {
    let mut out = match result.status {
        Some(status) => format!("exit status: {status}\n"),
        None => "exit status: unknown (the command was cut off)\n".to_owned(),
    };
    if !result.stdout.is_empty() {
        out.push_str("stdout:\n");
        out.push_str(&result.stdout);
        if !result.stdout.ends_with('\n') {
            out.push('\n');
        }
    }
    if !result.stderr.is_empty() {
        out.push_str("stderr:\n");
        out.push_str(&result.stderr);
        if !result.stderr.ends_with('\n') {
            out.push('\n');
        }
    }
    if result.truncated {
        out.push_str("(output truncated)\n");
    }
    out
}

#[tool_router]
impl TermonTools {
    #[tool(
        description = "Run one shell command on the connected server (not in the user's terminal) and return its exit status, stdout and stderr. The user approves each command. Prefer read-only commands; never run interactive programs."
    )]
    async fn run_command(
        &self,
        Parameters(p): Parameters<CommandParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let command = p.command;
        let action = Action::RunCommand {
            command: command.clone(),
        };
        if let Err(why) = self.permit(&action).await {
            return Ok(refusal(why));
        }
        match self.backend.run_command(command).await {
            Ok(result) => {
                let ok = result.status == Some(0);
                let out = describe(&result);
                self.report(&action, Outcome::Ran { ok }, Some(&out));
                Ok(text(out))
            }
            Err(error) => {
                self.report(&action, Outcome::Failed, Some(&error));
                Ok(refusal(&error))
            }
        }
    }

    #[tool(
        description = "Suggest one shell command for the user to run themselves in their own terminal on this server. It's shown to them with a button that types it at their prompt; it is never run for them. Use this for commands that change things, need a terminal, or that the user should run, instead of run_command. One line only."
    )]
    async fn suggest_command(
        &self,
        Parameters(p): Parameters<SuggestParams>,
    ) -> Result<CallToolResult, ErrorData> {
        match check_suggestion(&p.command) {
            Ok(command) => {
                let _ = self.events.send(AgentEvent::Suggested {
                    command: command.to_owned(),
                });
                Ok(text(
                    "Shown to the user. It's typed at their prompt only if they choose to, \
                     and they run it themselves."
                        .to_owned(),
                ))
            }
            Err(why) => Ok(refusal(why)),
        }
    }

    #[tool(description = "Read a text file on the connected server.")]
    async fn read_file(
        &self,
        Parameters(p): Parameters<PathParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let path = p.path;
        let action = Action::ReadFile { path: path.clone() };
        if let Err(why) = self.permit(&action).await {
            return Ok(refusal(why));
        }
        match self.backend.read_file(path, MAX_READ).await {
            Ok(Some(content)) => {
                self.report(&action, Outcome::Ran { ok: true }, Some(&content));
                Ok(text(content))
            }
            Ok(None) => {
                self.audit(&action, Outcome::Failed);
                Ok(refusal("No such file."))
            }
            Err(error) => {
                self.audit(&action, Outcome::Failed);
                Ok(refusal(&error))
            }
        }
    }

    #[tool(description = "List a directory on the connected server.")]
    async fn list_dir(
        &self,
        Parameters(p): Parameters<PathParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let path = p.path;
        let action = Action::ListDir { path: path.clone() };
        if let Err(why) = self.permit(&action).await {
            return Ok(refusal(why));
        }
        match self.backend.list_dir(path).await {
            Ok(entries) => {
                let mut out = String::new();
                for entry in entries.iter().take(MAX_ENTRIES) {
                    match (entry.is_dir, entry.size) {
                        (true, _) => out.push_str(&format!("{}/\n", entry.name)),
                        (false, Some(size)) => {
                            out.push_str(&format!("{}  ({size} bytes)\n", entry.name))
                        }
                        (false, None) => out.push_str(&format!("{}\n", entry.name)),
                    }
                }
                if entries.len() > MAX_ENTRIES {
                    out.push_str(&format!("… and {} more\n", entries.len() - MAX_ENTRIES));
                }
                self.report(&action, Outcome::Ran { ok: true }, Some(&out));
                Ok(text(out))
            }
            Err(error) => {
                self.audit(&action, Outcome::Failed);
                Ok(refusal(&error))
            }
        }
    }

    #[tool(
        description = "Replace a text file's whole content on the connected server, or create it. The user sees a diff and approves every write. Read the file first."
    )]
    async fn write_file(
        &self,
        Parameters(p): Parameters<WriteParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if p.content.len() > MAX_WRITE {
            return Ok(refusal("That's too large to write in one go."));
        }
        let (path, after) = (p.path, p.content);
        // A host that forbids writes is refused before anything is read.
        let unread = Action::WriteFile {
            path: path.clone(),
            before: None,
            after: after.clone(),
        };
        if let Ruling::Forbidden(why) = self.rule(&unread) {
            self.audit(&unread, Outcome::Forbidden);
            return Ok(refusal(why));
        }
        // The diff needs the current text; a write is refused if it changes
        // between the approval and the write.
        let before = match self.backend.read_file(path.clone(), MAX_WRITE).await {
            Ok(before) => before,
            Err(error) => return Ok(refusal(&error)),
        };
        let action = Action::WriteFile {
            path: path.clone(),
            before: before.clone(),
            after: after.clone(),
        };
        if let Err(why) = self.permit(&action).await {
            return Ok(refusal(why));
        }
        match self.backend.write_file(path.clone(), after, before).await {
            Ok(()) => {
                self.audit(&action, Outcome::Ran { ok: true });
                Ok(text(format!("Saved {path}.")))
            }
            Err(error) => {
                self.audit(&action, Outcome::Failed);
                Ok(refusal(&error))
            }
        }
    }
}

#[tool_handler]
impl ServerHandler for TermonTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("termon", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Tools for the server the user is connected to in Termon. They run on that \
                 server, not on this computer, and the user approves them.",
            )
    }
}

/// One question for the user, from [`approvals`]. Dropping it unanswered
/// denies the action.
pub struct ApprovalRequest {
    pub action: Action,
    reply: tokio::sync::oneshot::Sender<Decision>,
}

impl ApprovalRequest {
    pub fn answer(self, decision: Decision) {
        let _ = self.reply.send(decision);
    }

    /// The question was withdrawn: whoever asked stopped waiting (Stop, or a
    /// countdown ran out). The card should close.
    pub fn is_withdrawn(&self) -> bool {
        self.reply.is_closed()
    }
}

/// An [`Approver`] that hands each question to whoever reads the receiver,
/// usually the agent panel.
pub fn approvals() -> (Arc<dyn Approver>, mpsc::UnboundedReceiver<ApprovalRequest>) {
    struct Channel(mpsc::UnboundedSender<ApprovalRequest>);
    impl Approver for Channel {
        fn approve(&self, action: Action) -> BoxFuture<Decision> {
            let (reply, answer) = tokio::sync::oneshot::channel();
            let sent = self.0.send(ApprovalRequest { action, reply }).is_ok();
            Box::pin(async move {
                match sent {
                    true => answer.await.unwrap_or(Decision::Deny),
                    false => Decision::Deny,
                }
            })
        }
    }
    let (tx, rx) = mpsc::unbounded_channel();
    (Arc::new(Channel(tx)), rx)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_suggestion_is_one_readable_line() {
        assert_eq!(check_suggestion("  df -h /  "), Ok("df -h /"));
        for bad in ["", "   ", "ls\nrm -rf /", "ls\rx", "a\tb", "echo \u{1b}[2J"] {
            assert!(check_suggestion(bad).is_err(), "{bad:?}");
        }
        assert!(check_suggestion(&"x".repeat(MAX_SUGGESTION + 1)).is_err());
    }

    use std::collections::{HashMap, VecDeque};

    use super::*;
    use crate::policy::{Mode, Policy};

    /// Files in a map; commands echo themselves with status 0.
    #[derive(Default)]
    struct FakeServer {
        files: Mutex<HashMap<String, String>>,
        ran: Mutex<Vec<String>>,
        read: Mutex<Vec<String>>,
    }

    impl Backend for Arc<FakeServer> {
        fn run_command(&self, command: String) -> BoxFuture<Result<CommandResult, String>> {
            self.ran.lock().unwrap().push(command.clone());
            Box::pin(async move {
                Ok(CommandResult {
                    status: Some(0),
                    stdout: command,
                    ..CommandResult::default()
                })
            })
        }
        fn read_file(&self, path: String, _: usize) -> BoxFuture<Result<Option<String>, String>> {
            self.read.lock().unwrap().push(path.clone());
            let found = self.files.lock().unwrap().get(&path).cloned();
            Box::pin(async move { Ok(found) })
        }
        fn list_dir(&self, _: String) -> BoxFuture<Result<Vec<DirEntry>, String>> {
            let entries = (0..MAX_ENTRIES + 2)
                .map(|i| DirEntry {
                    name: format!("f{i}"),
                    is_dir: i == 0,
                    size: Some(3),
                })
                .collect();
            Box::pin(async move { Ok(entries) })
        }
        fn write_file(
            &self,
            path: String,
            content: String,
            expected: Option<String>,
        ) -> BoxFuture<Result<(), String>> {
            let mut files = self.files.lock().unwrap();
            let result = if files.get(&path) == expected.as_ref() {
                files.insert(path, content);
                Ok(())
            } else {
                Err("The file changed meanwhile.".to_owned())
            };
            Box::pin(async move { result })
        }
    }

    /// Answers from a script and keeps what it was asked.
    #[derive(Default)]
    struct Script {
        answers: Mutex<VecDeque<Decision>>,
        asked: Mutex<Vec<Action>>,
    }

    impl Approver for Arc<Script> {
        fn approve(&self, action: Action) -> BoxFuture<Decision> {
            self.asked.lock().unwrap().push(action);
            let answer = self.answers.lock().unwrap().pop_front();
            Box::pin(async move { answer.expect("an unexpected question") })
        }
    }

    struct Rig {
        tools: TermonTools,
        server: Arc<FakeServer>,
        script: Arc<Script>,
        events: mpsc::UnboundedReceiver<AgentEvent>,
    }

    fn rig(policy: Policy, answers: &[Decision]) -> Rig {
        let server = Arc::new(FakeServer::default());
        let script = Arc::new(Script::default());
        script.answers.lock().unwrap().extend(answers);
        let (tx, events) = mpsc::unbounded_channel();
        let tools = TermonTools::new(
            Arc::new(server.clone()),
            Arc::new(script.clone()),
            Gate::new(policy),
            tx,
        );
        Rig {
            tools,
            server,
            script,
            events,
        }
    }

    impl Rig {
        fn audit(&mut self) -> Vec<(String, Outcome)> {
            let mut out = Vec::new();
            while let Ok(event) = self.events.try_recv() {
                if let AgentEvent::Audit(entry) = event {
                    out.push((entry.action, entry.outcome));
                }
            }
            out
        }
    }

    fn body(result: &CallToolResult) -> String {
        result
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.clone()))
            .collect()
    }

    fn command(c: &str) -> Parameters<CommandParams> {
        Parameters(CommandParams { command: c.into() })
    }

    fn path(p: &str) -> Parameters<PathParams> {
        Parameters(PathParams { path: p.into() })
    }

    #[tokio::test]
    async fn commands_run_only_when_approved_and_are_audited() {
        let mut rig = rig(
            Policy::default(),
            &[Decision::Deny, Decision::AllowForSession],
        );

        let refused = rig.tools.run_command(command("uptime")).await.unwrap();
        assert_eq!(refused.is_error, Some(true));
        assert!(body(&refused).contains("declined"));
        assert!(rig.server.ran.lock().unwrap().is_empty());

        let ran = rig.tools.run_command(command("uptime")).await.unwrap();
        assert_eq!(body(&ran), "exit status: 0\nstdout:\nuptime\n");
        // The user is shown what Claude got.
        let shown: Vec<_> = std::iter::from_fn(|| rig.events.try_recv().ok())
            .filter_map(|event| match event {
                AgentEvent::Audit(entry) => Some((entry.tool, entry.output)),
                _ => None,
            })
            .collect();
        assert_eq!(
            shown,
            [("run_command", None), ("run_command", Some(body(&ran))),]
        );
        // "Always" for this exact command: no second question.
        rig.tools.run_command(command("uptime")).await.unwrap();
        assert_eq!(rig.script.asked.lock().unwrap().len(), 2);
        assert_eq!(rig.server.ran.lock().unwrap().len(), 2);

        assert_eq!(
            rig.audit(),
            vec![("run `uptime`".to_owned(), Outcome::Ran { ok: true })]
        );
    }

    #[tokio::test]
    async fn auto_read_asks_for_the_first_read_only() {
        let mut rig = rig(Policy::default(), &[Decision::Allow]);
        rig.server
            .files
            .lock()
            .unwrap()
            .insert("/etc/hostname".into(), "box\n".into());

        let read = rig.tools.read_file(path("/etc/hostname")).await.unwrap();
        assert_eq!(body(&read), "box\n");
        let missing = rig.tools.read_file(path("/nope")).await.unwrap();
        assert_eq!(missing.is_error, Some(true));
        let listing = rig.tools.list_dir(path("/")).await.unwrap();
        let listing = body(&listing);
        assert!(listing.starts_with("f0/\nf1  (3 bytes)\n"), "{listing}");
        assert!(listing.ends_with("… and 2 more\n"), "{listing}");
        assert_eq!(rig.script.asked.lock().unwrap().len(), 1);
        assert_eq!(rig.audit().len(), 3);
    }

    #[tokio::test]
    async fn read_only_hosts_refuse_without_asking() {
        let mut rig = rig(
            Policy {
                mode: Mode::AutoRead,
                read_only: true,
            },
            &[],
        );
        let refused = rig.tools.run_command(command("reboot")).await.unwrap();
        assert_eq!(refused.is_error, Some(true));
        assert!(body(&refused).contains("read-only"));
        let write = Parameters(WriteParams {
            path: "/tmp/x".into(),
            content: "x".into(),
        });
        assert_eq!(
            rig.tools.write_file(write).await.unwrap().is_error,
            Some(true)
        );
        assert!(rig.script.asked.lock().unwrap().is_empty());
        assert!(rig.server.ran.lock().unwrap().is_empty());
        assert!(rig.server.read.lock().unwrap().is_empty(), "nothing read");
        assert!(rig.server.files.lock().unwrap().is_empty());
        assert!(
            rig.audit()
                .iter()
                .all(|(_, outcome)| *outcome == Outcome::Forbidden)
        );
    }

    #[tokio::test]
    async fn writes_show_the_current_text_and_always_ask() {
        let mut rig = rig(
            Policy::default(),
            &[Decision::AllowForSession, Decision::Deny],
        );
        rig.server
            .files
            .lock()
            .unwrap()
            .insert("/etc/motd".into(), "old\n".into());
        let write = |content: &str| {
            Parameters(WriteParams {
                path: "/etc/motd".into(),
                content: content.into(),
            })
        };

        let saved = rig.tools.write_file(write("new\n")).await.unwrap();
        assert_eq!(body(&saved), "Saved /etc/motd.");
        assert_eq!(
            rig.script.asked.lock().unwrap()[0],
            Action::WriteFile {
                path: "/etc/motd".into(),
                before: Some("old\n".into()),
                after: "new\n".into(),
            }
        );

        // "Always" doesn't carry over to writes.
        let refused = rig.tools.write_file(write("newer\n")).await.unwrap();
        assert_eq!(refused.is_error, Some(true));
        assert_eq!(rig.server.files.lock().unwrap()["/etc/motd"], "new\n");

        let huge = rig
            .tools
            .write_file(write(&"x".repeat(MAX_WRITE + 1)))
            .await;
        assert_eq!(huge.unwrap().is_error, Some(true));
        assert_eq!(rig.script.asked.lock().unwrap().len(), 2);
        assert_eq!(
            rig.audit(),
            vec![
                ("edit /etc/motd".to_owned(), Outcome::Ran { ok: true }),
                ("edit /etc/motd".to_owned(), Outcome::Denied),
            ]
        );
    }

    #[test]
    fn results_name_the_status_streams_and_truncation() {
        let result = CommandResult {
            status: None,
            stdout: String::new(),
            stderr: "boom".into(),
            truncated: true,
        };
        assert_eq!(
            describe(&result),
            "exit status: unknown (the command was cut off)\nstderr:\nboom\n(output truncated)\n"
        );
    }
}
