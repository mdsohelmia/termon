//! A thread with the agent, apart from how it's drawn: what was said, the
//! tool calls and the questions, in order, with the plan and the settings
//! the session reported.

use std::collections::{HashMap, HashSet};

use gpui_kit::SharedString;
use termon_agent::{
    Action, AgentEvent, ApprovalRequest, AuditEntry, Decision, Ending, HostState, PlanStep,
    Progress, SessionOption, StopReason,
};

use super::diff::{self, Kind};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ToolState {
    Running,
    Done,
    Failed,
}

pub(super) enum Item {
    User(SharedString),
    Reply(String),
    Thought(String),
    Tool {
        id: String,
        title: SharedString,
        state: ToolState,
        /// What it did ("run `ls`"), once known.
        detail: Option<SharedString>,
        output: Option<SharedString>,
    },
    /// A question for the user; `request` is taken when it's answered, or
    /// dropped (denied) when the turn ends first.
    Approval {
        action: Action,
        request: Option<ApprovalRequest>,
        answer: Option<Decision>,
        output: Option<SharedString>,
        /// A write's change, worked out once when the card comes in.
        diff: Vec<(Kind, SharedString)>,
        /// A countdown card's plan started (its rollout began).
        started: bool,
    },
    Notice(SharedString),
    /// A command Claude suggests for the user's own prompt.
    Suggestion(SharedString),
    /// A plan's rollout, as the engine reports it.
    Rollout(Rollout),
}

/// A plan's rollout: its batches and where each host is.
pub(super) struct Rollout {
    pub(super) title: SharedString,
    /// `(id, name)` per batch; the first is the canary.
    pub(super) batches: Vec<Vec<(String, String)>>,
    /// The batch running now, from 0.
    pub(super) batch: Option<usize>,
    /// Seconds it waits after the canary, while it waits.
    pub(super) waiting: Option<u64>,
    /// By host id: what it's doing or how it ended.
    pub(super) states: HashMap<String, HostState>,
    /// Why it ended, once it did.
    pub(super) finished: Option<Ending>,
}

impl Rollout {
    /// Each host, in the order they run, with its state.
    pub(super) fn hosts(&self) -> impl Iterator<Item = (&str, &str, Option<&HostState>)> {
        self.batches
            .iter()
            .flatten()
            .map(|(id, name)| (id.as_str(), name.as_str(), self.states.get(id)))
    }
}

/// Where a rollout is, in a few words.
pub(super) fn stage_line(r: &Rollout) -> String {
    let after_canary = r.batches.len().saturating_sub(1);
    match (r.finished, r.waiting, r.batch) {
        (Some(Ending::Completed), ..) => "Done".into(),
        (Some(Ending::SettingsChanged { .. }), ..) => "Stopped: settings changed".into(),
        (Some(Ending::Failed | Ending::Stopped | Ending::WoundDown), ..) => "Stopped".into(),
        (None, Some(secs), _) => format!("Waiting {secs} s after the canary"),
        (None, None, Some(0)) => "Canary".into(),
        (None, None, Some(batch)) => format!("Canary ✓ › batch {batch} of {after_canary}"),
        (None, None, None) => "Starting".into(),
    }
}

/// What a host in a rollout is doing, or how it ended.
pub(super) fn state_text(state: Option<&HostState>) -> String {
    match state {
        None => "not started".into(),
        Some(HostState::Step { index, of, name }) => format!("step {}/{of} {name}…", index + 1),
        Some(HostState::Checking { step }) => format!("checking {step}…"),
        Some(HostState::Verifying) => "verifying…".into(),
        Some(HostState::RollingBack) => "rolling back…".into(),
        Some(HostState::Ended(outcome)) => outcome.label().into(),
    }
}

/// The `termon` tool an adapter's tool title names.
pub(super) fn tool_name(title: &str) -> &str {
    title
        .trim_start_matches("termon: ")
        .trim_start_matches("mcp__termon__")
}

/// Pairs each approval card with its tool call, which arrives just before
/// or just after it: `pairs[card] = Some(tool)`. A paired tool call is
/// shown inside its card rather than as a row of its own.
fn pair_tools(items: &[Item]) -> Vec<Option<usize>> {
    let mut pairs = vec![None; items.len()];
    let mut taken = vec![false; items.len()];
    let matches = |i: usize, action: &Action, taken: &[bool]| {
        matches!(items.get(i), Some(Item::Tool { title, .. })
            if !taken[i] && tool_name(title) == termon_agent::tool_of(action))
    };
    for (index, item) in items.iter().enumerate() {
        let Item::Approval { action, .. } = item else {
            continue;
        };
        let tool = [index.checked_sub(1), Some(index + 1)]
            .into_iter()
            .flatten()
            .find(|&i| matches(i, action, &taken));
        if let Some(tool) = tool {
            taken[tool] = true;
            pairs[index] = Some(tool);
        }
    }
    pairs
}

/// One tab's conversation with the agent.
#[derive(Default)]
pub(super) struct Thread {
    items: Vec<Item>,
    plan: Vec<PlanStep>,
    title: Option<SharedString>,
    /// Context used of the model's window, in tokens.
    usage: Option<(u64, u64)>,
    /// The adapter's model and effort settings.
    options: Vec<SessionOption>,
}

impl Thread {
    pub(super) fn items(&self) -> &[Item] {
        &self.items
    }

    pub(super) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(super) fn plan(&self) -> &[PlanStep] {
        &self.plan
    }

    pub(super) fn title(&self) -> Option<&SharedString> {
        self.title.as_ref()
    }

    pub(super) fn usage(&self) -> Option<(u64, u64)> {
        self.usage
    }

    pub(super) fn options(&self) -> &[SessionOption] {
        &self.options
    }

    /// The session that offered the menus ended.
    pub(super) fn clear_options(&mut self) {
        self.options.clear();
    }

    /// For each item, the tool call shown inside it (see [`pair_tools`]).
    pub(super) fn pairs(&self) -> Vec<Option<usize>> {
        pair_tools(&self.items)
    }

    /// A message the user sent.
    pub(super) fn said(&mut self, text: impl Into<SharedString>) {
        self.items.push(Item::User(text.into()));
    }

    /// Claude's final message since the user last said something: the
    /// reply after its last tool call (its parts joined, past thoughts and
    /// notices), so narration between tool calls isn't part of it.
    pub(super) fn last_reply(&self) -> String {
        let start = self
            .items
            .iter()
            .rposition(|item| {
                matches!(
                    item,
                    Item::User(_)
                        | Item::Tool { .. }
                        | Item::Approval { .. }
                        | Item::Suggestion(_)
                        | Item::Rollout(_)
                )
            })
            .map_or(0, |last| last + 1);
        self.items[start..]
            .iter()
            .filter_map(|item| match item {
                Item::Reply(text) => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    pub(super) fn notice(&mut self, text: impl Into<SharedString>) {
        self.items.push(Item::Notice(text.into()));
    }

    /// Takes in what the session reported. Whether anything shown changed.
    pub(super) fn apply(&mut self, event: AgentEvent) -> bool {
        match event {
            AgentEvent::Text(text) => match self.items.last_mut() {
                Some(Item::Reply(reply)) => reply.push_str(&text),
                _ => self.items.push(Item::Reply(text)),
            },
            AgentEvent::Thought(text) => match self.items.last_mut() {
                Some(Item::Thought(thought)) => thought.push_str(&text),
                _ => self.items.push(Item::Thought(text)),
            },
            // Its card is the suggestion itself.
            AgentEvent::ToolStarted { title, .. } if tool_name(&title) == "suggest_command" => {
                return false;
            }
            AgentEvent::ToolStarted { id, title } => self.items.push(Item::Tool {
                id,
                title: title.into(),
                state: ToolState::Running,
                detail: None,
                output: None,
            }),
            AgentEvent::ToolFinished { id, ok } => {
                for item in self.items.iter_mut().rev() {
                    if let Item::Tool {
                        id: tool, state, ..
                    } = item
                        && *tool == id
                    {
                        *state = if ok {
                            ToolState::Done
                        } else {
                            ToolState::Failed
                        };
                        break;
                    }
                }
            }
            AgentEvent::Plan(steps) => self.plan = steps,
            AgentEvent::TurnEnded(ended) => {
                self.close_withdrawn();
                self.expire_questions();
                for item in &mut self.items {
                    if let Item::Tool { state, .. } = item
                        && *state == ToolState::Running
                    {
                        *state = ToolState::Failed;
                    }
                }
                match ended {
                    Ok(StopReason::Done) => {}
                    Ok(StopReason::Cancelled) => self.notice("Stopped."),
                    Ok(StopReason::Limited) => {
                        self.notice("The agent stopped early: it reached a limit.")
                    }
                    Err(error) => self.notice(error),
                }
            }
            AgentEvent::Options(options) => self.options = options,
            AgentEvent::Title(title) => self.title = Some(title.into()),
            AgentEvent::Usage { used, size } => self.usage = Some((used, size)),
            AgentEvent::Notice(text) => self.notice(text),
            AgentEvent::Suggested { command } => self.items.push(Item::Suggestion(command.into())),
            AgentEvent::Audit(entry) => {
                // A plan that started on its own reports with its card closed.
                let closed = self.close_withdrawn();
                return self.show_output(entry) || closed;
            }
            // The fleet page shows these (not this thread).
            AgentEvent::Fleet { .. } => return false,
            AgentEvent::Rollout(progress) => self.roll(progress),
        }
        true
    }

    /// Takes in the engine's progress: `Started` opens a rollout; the rest
    /// update the last one, in place.
    fn roll(&mut self, progress: Progress) {
        if let Progress::Started { title, batches } = progress {
            // Once it runs, its card's question is gone.
            self.close_withdrawn();
            self.plan_started(&title);
            self.items.push(Item::Rollout(Rollout {
                title: title.into(),
                batches,
                batch: None,
                waiting: None,
                states: HashMap::new(),
                finished: None,
            }));
            return;
        }
        let Some(rollout) = self.items.iter_mut().rev().find_map(|item| match item {
            Item::Rollout(r) => Some(r),
            _ => None,
        }) else {
            return;
        };
        match progress {
            Progress::Started { .. } => {}
            Progress::Batch { index } => {
                rollout.batch = Some(index);
                rollout.waiting = None;
            }
            Progress::Waiting { secs } => rollout.waiting = Some(secs),
            // A host may end more than once (early, then in a final sweep):
            // the last word wins.
            Progress::Host { id, state, .. } => {
                rollout.states.insert(id, state);
            }
            Progress::Finished { ending, .. } => {
                rollout.finished = Some(ending);
                rollout.waiting = None;
            }
        }
    }

    /// A plan titled `title` started: the latest plan card, if it's a
    /// countdown that wasn't cancelled, now reads as started.
    fn plan_started(&mut self, title: &str) {
        let card = self.items.iter_mut().rev().find_map(|item| match item {
            Item::Approval {
                action: Action::RunPlan { review, starts_in },
                request,
                answer,
                started,
                ..
            } => Some((review, starts_in.is_some(), request, answer, started)),
            _ => None,
        });
        let Some((review, countdown, request, answer, started)) = card else {
            return;
        };
        if countdown && !*started && *answer != Some(Decision::Deny) && review.plan.title == title {
            request.take();
            answer.get_or_insert(Decision::Allow);
            *started = true;
        }
    }

    /// The running rollout was hard-stopped and its session ended, so its
    /// report won't come: it reads as stopped.
    pub(super) fn abandon_rollout(&mut self) {
        if let Some(Item::Rollout(r)) = self
            .items
            .iter_mut()
            .rev()
            .find(|item| matches!(item, Item::Rollout(_)))
            && r.finished.is_none()
        {
            r.finished = Some(Ending::Stopped);
            r.waiting = None;
        }
    }

    /// The title of the rollout running now, if one is.
    pub(super) fn running_rollout(&self) -> Option<&SharedString> {
        match self
            .items
            .iter()
            .rev()
            .find(|item| matches!(item, Item::Rollout(_)))
        {
            Some(Item::Rollout(r)) if r.finished.is_none() => Some(&r.title),
            _ => None,
        }
    }

    /// A question for the user, as a card. A write's diff is worked out
    /// here, once, not each time the card is drawn.
    pub(super) fn ask(&mut self, request: ApprovalRequest) {
        let diff = match &request.action {
            Action::WriteFile { before, after, .. } => diff::lines(before.as_deref(), after)
                .into_iter()
                .map(|(kind, text)| (kind, text.into()))
                .collect(),
            _ => Vec::new(),
        };
        self.items.push(Item::Approval {
            action: request.action.clone(),
            request: Some(request),
            answer: None,
            output: None,
            diff,
            started: false,
        });
    }

    /// Answers the card at `index`, if it's still open.
    pub(super) fn answer(&mut self, index: usize, decision: Decision) -> bool {
        if let Some(Item::Approval {
            request, answer, ..
        }) = self.items.get_mut(index)
            && let Some(request) = request.take()
        {
            request.answer(decision);
            *answer = Some(decision);
            return true;
        }
        false
    }

    /// The oldest open card, and what `decision` from the keyboard means
    /// for it: "Always" is only offered for commands; elsewhere it's Allow.
    /// `fleet`: the fleet's reads ask once per host, so "Always" applies
    /// to them too.
    pub(super) fn first_question(
        &self,
        decision: Decision,
        fleet: bool,
    ) -> Option<(usize, Decision)> {
        let index = self.items.iter().position(|item| {
            matches!(
                item,
                Item::Approval {
                    request: Some(_),
                    ..
                }
            )
        })?;
        let decision = match (&self.items[index], decision) {
            (
                Item::Approval {
                    action: Action::RunCommand { .. } | Action::RunOn { .. },
                    ..
                },
                d,
            ) => d,
            (
                Item::Approval {
                    action: Action::ReadFile { .. } | Action::ListDir { .. },
                    ..
                },
                d,
            ) if fleet => d,
            // No "always" for plans: ⌘⌥Y does nothing there.
            (
                Item::Approval {
                    action: Action::RunPlan { .. },
                    ..
                },
                Decision::AllowForSession,
            ) => return None,
            (_, Decision::AllowForSession) => Decision::Allow,
            (_, d) => d,
        };
        Some((index, decision))
    }

    pub(super) fn waiting_for_answer(&self) -> bool {
        self.first_question(Decision::Allow, false).is_some()
    }

    /// Closes the cards whose question was withdrawn (Stop, or a plan's
    /// countdown ran out), as not answered: a countdown card reads as
    /// started only once its plan's rollout does. Whether anything changed.
    pub(super) fn close_withdrawn(&mut self) -> bool {
        let mut changed = false;
        for item in &mut self.items {
            if let Item::Approval { request, .. } = item
                && request.as_ref().is_some_and(ApprovalRequest::is_withdrawn)
            {
                request.take();
                changed = true;
            }
        }
        changed
    }

    /// Whether a plan's countdown card is still open.
    pub(super) fn counting_down(&self) -> bool {
        self.items.iter().any(|item| {
            matches!(
                item,
                Item::Approval {
                    action: Action::RunPlan {
                        starts_in: Some(_),
                        ..
                    },
                    request: Some(_),
                    ..
                }
            )
        })
    }

    /// Questions left unanswered when a turn ends are denied.
    pub(super) fn expire_questions(&mut self) {
        for item in &mut self.items {
            if let Item::Approval { request, .. } = item {
                request.take();
            }
        }
    }

    /// Puts what a tool returned under its card, or its row when nothing
    /// asked. Whether anything changed.
    fn show_output(&mut self, entry: AuditEntry) -> bool {
        let Some(text) = entry.output else {
            return false;
        };
        let text: SharedString = text.trim_end().to_owned().into();
        let card = self.items.iter_mut().rev().find_map(|item| match item {
            Item::Approval {
                action,
                answer: Some(answer),
                output: output @ None,
                ..
            } if *answer != Decision::Deny && action.summary() == entry.action => Some(output),
            _ => None,
        });
        if let Some(output) = card {
            *output = Some(text);
            return true;
        }
        let paired: HashSet<usize> = self.pairs().into_iter().flatten().collect();
        let row = (0..self.items.len()).rev().find(|i| {
            !paired.contains(i)
                && matches!(&self.items[*i], Item::Tool { title, output: None, .. }
                    if tool_name(title) == entry.tool)
        });
        if let Some(Item::Tool { detail, output, .. }) = row.map(|i| &mut self.items[i]) {
            *detail = Some(entry.action.into());
            *output = Some(text);
            return true;
        }
        false
    }

    /// A long thread, for timing: `turns` questions, each with a markdown
    /// reply and a tool call with output.
    #[cfg(test)]
    pub(super) fn fill_for_timing(&mut self, turns: usize) {
        let reply = "Here is what I found:\n\n- **Disk**: 42% used on `/`\n- **Memory**: 1.2 GiB free\n\n```\nFilesystem  Size  Used Avail Use%\n/dev/vda1    50G   21G   29G  42%\n```\n\nEverything looks healthy. ".repeat(3);
        let output: SharedString = (0..40)
            .map(|i| format!("line {i}: some command output\n"))
            .collect::<String>()
            .into();
        for i in 0..turns {
            self.said(format!("question {i}"));
            self.items.push(Item::Tool {
                id: format!("t{i}"),
                title: "Run command".into(),
                state: ToolState::Done,
                detail: Some("run `df -h`".into()),
                output: Some(output.clone()),
            });
            self.items.push(Item::Reply(reply.clone()));
        }
    }

    /// The conversation as lines, for tests: who said what, and the cards.
    #[cfg(test)]
    pub(super) fn transcript(&self) -> Vec<String> {
        self.items
            .iter()
            .map(|item| match item {
                Item::User(text) => format!("you: {text}"),
                Item::Reply(text) => format!("claude: {text}"),
                Item::Thought(text) => format!("thinking: {text}"),
                Item::Tool { title, state, .. } => match state {
                    ToolState::Running => format!("tool running: {title}"),
                    ToolState::Done => format!("tool done: {title}"),
                    ToolState::Failed => format!("tool failed: {title}"),
                },
                Item::Approval {
                    action,
                    request,
                    answer,
                    started,
                    ..
                } => match (request, answer) {
                    (Some(_), _) => format!("asks: {}", action.summary()),
                    (None, _) if *started => format!("Started: {}", action.summary()),
                    (None, None)
                        if matches!(
                            action,
                            Action::RunPlan {
                                starts_in: Some(_),
                                ..
                            }
                        ) =>
                    {
                        format!("not started: {}", action.summary())
                    }
                    (None, Some(answer)) => format!("{answer:?}: {}", action.summary()),
                    (None, None) => format!("unanswered: {}", action.summary()),
                },
                Item::Notice(text) => format!("note: {text}"),
                Item::Suggestion(command) => format!("suggests: {command}"),
                Item::Rollout(r) => format!("rollout: {} ({})", r.title, stage_line(r)),
            })
            .collect()
    }

    /// The last rollout's hosts, for tests: name and state, in order.
    #[cfg(test)]
    pub(super) fn rollout_hosts(&self) -> Vec<(String, String)> {
        self.items
            .iter()
            .rev()
            .find_map(|item| match item {
                Item::Rollout(r) => Some(
                    r.hosts()
                        .map(|(_, name, state)| (name.to_owned(), state_text(state)))
                        .collect(),
                ),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// The outputs shown, for tests.
    #[cfg(test)]
    pub(super) fn outputs(&self) -> Vec<String> {
        self.items
            .iter()
            .filter_map(|item| match item {
                Item::Tool { output, .. } | Item::Approval { output, .. } => {
                    output.as_ref().map(|o| o.to_string())
                }
                _ => None,
            })
            .collect()
    }

    /// The thread's title and its settings, for tests.
    #[cfg(test)]
    pub(super) fn header_state(&self) -> (String, Vec<(String, String)>) {
        (
            self.title.as_deref().unwrap_or("").to_owned(),
            self.options
                .iter()
                .map(|o| (o.id.clone(), o.current.clone()))
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use termon_agent::{AuditEntry, approvals};

    use super::*;

    #[test]
    fn a_suggestion_is_its_own_card_without_a_tool_row() {
        let mut thread = Thread::default();
        assert!(!thread.apply(AgentEvent::ToolStarted {
            id: "1".into(),
            title: "mcp__termon__suggest_command".into(),
        }));
        thread.apply(AgentEvent::Suggested {
            command: "systemctl restart nginx".into(),
        });
        thread.apply(AgentEvent::ToolFinished {
            id: "1".into(),
            ok: true,
        });
        assert_eq!(thread.transcript(), ["suggests: systemctl restart nginx"]);
    }

    fn tool(name: &str) -> Item {
        Item::Tool {
            id: name.into(),
            title: format!("termon: {name}").into(),
            state: ToolState::Running,
            detail: None,
            output: None,
        }
    }
    fn card(action: Action) -> Item {
        Item::Approval {
            action,
            request: None,
            answer: None,
            output: None,
            diff: Vec::new(),
            started: false,
        }
    }
    fn run() -> Action {
        Action::RunCommand {
            command: "ls".into(),
        }
    }
    /// An open question, as the session would ask it.
    fn request(action: Action) -> ApprovalRequest {
        let (approver, mut asks) = approvals();
        drop(approver.approve(action));
        asks.try_recv().expect("the question")
    }

    #[test]
    fn the_last_reply_is_what_follows_the_turns_last_tool_call() {
        let mut thread = Thread::default();
        thread.said("Check all servers");
        thread.apply(AgentEvent::Text("Let me look around.".into()));
        thread.items.push(tool("fleet_run"));
        thread.apply(AgentEvent::Text("Now the disks.".into()));
        thread.items.push(card(run()));
        thread.apply(AgentEvent::Thought("All fine.".into()));
        thread.apply(AgentEvent::Text("## Summary\n".into()));
        thread.apply(AgentEvent::Thought("Hmm.".into()));
        thread.apply(AgentEvent::Text("All good.".into()));
        assert_eq!(thread.last_reply(), "## Summary\n\n\nAll good.");

        // Without tool calls, the whole reply; nothing after the last call
        // is no report.
        let mut thread = Thread::default();
        thread.said("hello");
        thread.apply(AgentEvent::Text("Hi.".into()));
        assert_eq!(thread.last_reply(), "Hi.");
        thread.said("again");
        thread.apply(AgentEvent::Text("Looking.".into()));
        thread.items.push(tool("fleet_run"));
        assert_eq!(thread.last_reply(), "");
    }

    #[test]
    fn each_card_takes_its_own_tool_call() {
        // Before or after the card, and one each when two cards follow.
        let items = [
            tool("run_command"),
            card(run()),
            card(run()),
            tool("run_command"),
            tool("run_command"),
            card(run()),
            Item::User("hi".into()),
            card(Action::ReadFile { path: "/x".into() }),
            tool("run_command"),
        ];
        assert_eq!(
            pair_tools(&items),
            [
                None,
                Some(0),
                Some(3),
                None,
                None,
                Some(4),
                None,
                // A read card doesn't take a command's tool call.
                None,
                None,
            ]
        );
    }

    #[test]
    fn a_turn_streams_in_and_its_end_closes_what_was_left_open() {
        let mut thread = Thread::default();
        thread.said("check the disk");
        for event in [
            AgentEvent::Thought("Let me ".into()),
            AgentEvent::Thought("look.".into()),
            AgentEvent::ToolStarted {
                id: "1".into(),
                title: "termon: run_command".into(),
            },
            AgentEvent::ToolStarted {
                id: "2".into(),
                title: "termon: read_file".into(),
            },
            AgentEvent::ToolFinished {
                id: "1".into(),
                ok: true,
            },
            AgentEvent::Text("Disk is ".into()),
            AgentEvent::Text("fine.".into()),
            AgentEvent::Title("Disk".into()),
            AgentEvent::Usage {
                used: 1_000,
                size: 200_000,
            },
        ] {
            assert!(thread.apply(event));
        }
        thread.ask(request(run()));
        assert!(thread.waiting_for_answer());
        thread.apply(AgentEvent::TurnEnded(Ok(StopReason::Cancelled)));
        assert_eq!(
            thread.transcript(),
            [
                "you: check the disk",
                "thinking: Let me look.",
                "tool done: termon: run_command",
                // Still running when the turn ended.
                "tool failed: termon: read_file",
                "claude: Disk is fine.",
                // Never answered: denied.
                "unanswered: run `ls`",
                "note: Stopped.",
            ]
        );
        assert!(!thread.waiting_for_answer());
        assert_eq!(thread.header_state().0, "Disk");
        assert_eq!(thread.usage(), Some((1_000, 200_000)));
    }

    #[test]
    fn output_goes_under_its_card_or_else_its_row() {
        let mut thread = Thread::default();
        let audit = |action: &Action, tool, output: Option<&str>| {
            AgentEvent::Audit(AuditEntry {
                action: action.summary(),
                tool,
                outcome: termon_agent::Outcome::Ran { ok: true },
                output: output.map(str::to_owned),
            })
        };
        thread.apply(AgentEvent::ToolStarted {
            id: "1".into(),
            title: "termon: run_command".into(),
        });
        thread.ask(request(run()));
        assert!(thread.answer(1, Decision::Allow));
        assert!(!thread.answer(1, Decision::Deny), "answered once");
        assert!(
            !thread.apply(audit(&run(), "run_command", None)),
            "nothing to show"
        );
        assert!(thread.apply(audit(&run(), "run_command", Some("a\nb\n"))));
        // No card asked for this one: its row shows it.
        let read = Action::ReadFile { path: "/x".into() };
        thread.apply(AgentEvent::ToolStarted {
            id: "2".into(),
            title: "termon: read_file".into(),
        });
        assert!(thread.apply(audit(&read, "read_file", Some("text"))));
        assert_eq!(thread.outputs(), ["a\nb", "text"]);
    }

    #[test]
    fn the_keyboard_answers_the_oldest_card_and_always_only_for_commands() {
        let mut thread = Thread::default();
        assert_eq!(thread.first_question(Decision::Allow, false), None);
        let read = Action::ReadFile { path: "/x".into() };
        thread.ask(request(read));
        thread.ask(request(run()));
        assert_eq!(
            thread.first_question(Decision::AllowForSession, false),
            Some((0, Decision::Allow))
        );
        // The fleet's reads are allowed per host for the thread.
        assert_eq!(
            thread.first_question(Decision::AllowForSession, true),
            Some((0, Decision::AllowForSession))
        );
        thread.answer(0, Decision::Allow);
        assert_eq!(
            thread.first_question(Decision::AllowForSession, false),
            Some((1, Decision::AllowForSession))
        );
        assert_eq!(
            thread.first_question(Decision::Deny, false),
            Some((1, Decision::Deny))
        );
    }

    fn plan(starts_in: Option<u64>) -> Action {
        Action::RunPlan {
            review: Box::new(crate::agent::reviewed_for_test(&["a", "b", "c"], 60)),
            starts_in,
        }
    }

    #[test]
    fn the_keyboard_approves_a_plan_once_never_always() {
        let mut thread = Thread::default();
        thread.ask(request(plan(None)));
        // ⌘⌥Y on a plan does nothing: there's no "always" for plans.
        assert_eq!(thread.first_question(Decision::AllowForSession, true), None);
        assert_eq!(
            thread.first_question(Decision::Allow, true),
            Some((0, Decision::Allow))
        );
        assert_eq!(
            thread.first_question(Decision::Deny, true),
            Some((0, Decision::Deny))
        );
        // The same on a countdown card: ⌘Y runs it now, ⌘⌥Z cancels.
        let mut thread = Thread::default();
        thread.ask(request(plan(Some(10))));
        assert_eq!(thread.first_question(Decision::AllowForSession, true), None);
        assert_eq!(
            thread.first_question(Decision::Allow, true),
            Some((0, Decision::Allow))
        );
    }

    fn started(title: &str) -> AgentEvent {
        AgentEvent::Rollout(Progress::Started {
            title: title.into(),
            batches: vec![vec![("a".into(), "a".into())]],
        })
    }

    #[test]
    fn a_countdown_card_reads_started_only_once_its_plan_starts() {
        let mut thread = Thread::default();
        // Still asked: it stays open.
        let (approver, mut asks) = approvals();
        let waiting = approver.approve(plan(Some(10)));
        thread.ask(asks.try_recv().unwrap());
        assert!(!thread.close_withdrawn());
        assert!(thread.counting_down());
        // The countdown ran out: the tool stopped asking. Nothing says it
        // started yet.
        drop(waiting);
        // Withdrawn by Stop, not a countdown: not answered.
        thread.ask(request(run()));
        assert!(thread.close_withdrawn());
        assert!(!thread.counting_down());
        assert!(!thread.close_withdrawn(), "closed once");
        let lines = thread.transcript();
        assert!(lines[0].starts_with("not started: "), "{lines:?}");
        assert_eq!(lines[1], "unanswered: run `ls`");
        // Its plan starts: now it reads started.
        assert!(thread.apply(started("Reload nginx")));
        let lines = thread.transcript();
        assert!(lines[0].starts_with("Started: "), "{lines:?}");
    }

    #[test]
    fn a_countdown_whose_plan_never_starts_reads_not_started() {
        let mut thread = Thread::default();
        let (approver, mut asks) = approvals();
        let waiting = approver.approve(plan(Some(10)));
        thread.ask(asks.try_recv().unwrap());
        // Settings changed while it counted down: the tool stops asking,
        // refuses, and the turn ends.
        drop(waiting);
        thread.apply(AgentEvent::Audit(AuditEntry {
            action: plan(None).summary(),
            tool: "submit_plan",
            outcome: termon_agent::Outcome::Denied,
            output: None,
        }));
        thread.apply(AgentEvent::TurnEnded(Ok(StopReason::Done)));
        let lines = thread.transcript();
        assert!(lines[0].starts_with("not started: "), "{lines:?}");
        assert!(!lines.iter().any(|l| l.starts_with("Started")), "{lines:?}");
        assert!(!lines.iter().any(|l| l.starts_with("rollout")), "{lines:?}");

        // A later plan, asked of the user, doesn't start the old card.
        let index = thread.items().len();
        thread.ask(request(plan(None)));
        assert!(thread.answer(index, Decision::Allow));
        thread.apply(started("Reload nginx"));
        let lines = thread.transcript();
        assert!(lines[0].starts_with("not started: "), "{lines:?}");
    }

    #[test]
    fn run_now_reads_started_once_the_plan_does() {
        let mut thread = Thread::default();
        thread.ask(request(plan(Some(10))));
        assert!(thread.answer(0, Decision::Allow));
        assert!(!thread.transcript()[0].starts_with("Started"));
        // Another plan's start doesn't count.
        thread.apply(started("Something else"));
        assert!(!thread.transcript()[0].starts_with("Started"));
        thread.apply(started("Reload nginx"));
        assert!(thread.transcript()[0].starts_with("Started: "));
    }

    #[test]
    fn a_rollout_is_one_item_updated_in_place() {
        let mut thread = Thread::default();
        let batches = vec![
            vec![("1".into(), "a".into())],
            vec![("2".into(), "b".into()), ("3".into(), "c".into())],
        ];
        let host = |id: &str, state| {
            AgentEvent::Rollout(Progress::Host {
                id: id.into(),
                name: String::new(),
                state,
            })
        };
        assert!(thread.apply(AgentEvent::Rollout(Progress::Started {
            title: "Reload nginx".into(),
            batches,
        })));
        assert_eq!(
            thread.running_rollout().map(|t| t.as_ref()),
            Some("Reload nginx")
        );
        for event in [
            AgentEvent::Rollout(Progress::Batch { index: 0 }),
            host(
                "1",
                HostState::Step {
                    index: 0,
                    of: 1,
                    name: "reload".into(),
                },
            ),
            host("1", HostState::Ended(termon_agent::HostOutcome::Done)),
            AgentEvent::Rollout(Progress::Waiting { secs: 60 }),
        ] {
            assert!(thread.apply(event));
        }
        assert_eq!(
            thread.transcript(),
            ["rollout: Reload nginx (Waiting 60 s after the canary)"]
        );
        thread.apply(AgentEvent::Rollout(Progress::Batch { index: 1 }));
        thread.apply(host(
            "2",
            HostState::Checking {
                step: "reload".into(),
            },
        ));
        assert_eq!(
            thread.transcript(),
            ["rollout: Reload nginx (Canary ✓ › batch 1 of 1)"]
        );
        assert_eq!(
            thread.rollout_hosts(),
            [
                ("a".to_owned(), "done".to_owned()),
                ("b".to_owned(), "checking reload…".to_owned()),
                ("c".to_owned(), "not started".to_owned()),
            ]
        );
        thread.apply(AgentEvent::Rollout(Progress::Finished {
            ok: false,
            ending: Ending::Failed,
        }));
        assert_eq!(thread.transcript(), ["rollout: Reload nginx (Stopped)"]);
        assert_eq!(thread.running_rollout(), None);
    }

    #[test]
    fn stage_and_state_lines() {
        let mut r = Rollout {
            title: "t".into(),
            batches: vec![vec![]; 4],
            batch: None,
            waiting: None,
            states: HashMap::new(),
            finished: None,
        };
        assert_eq!(stage_line(&r), "Starting");
        r.batch = Some(0);
        assert_eq!(stage_line(&r), "Canary");
        r.waiting = Some(30);
        assert_eq!(stage_line(&r), "Waiting 30 s after the canary");
        r.waiting = None;
        r.batch = Some(2);
        assert_eq!(stage_line(&r), "Canary ✓ › batch 2 of 3");
        r.finished = Some(Ending::Completed);
        assert_eq!(stage_line(&r), "Done");
        r.finished = Some(Ending::Stopped);
        assert_eq!(stage_line(&r), "Stopped");
        r.finished = Some(Ending::Failed);
        assert_eq!(stage_line(&r), "Stopped");
        r.finished = Some(Ending::SettingsChanged { batch: 2 });
        assert_eq!(stage_line(&r), "Stopped: settings changed");

        use termon_agent::HostOutcome;
        assert_eq!(state_text(None), "not started");
        let step = HostState::Step {
            index: 1,
            of: 3,
            name: "reload".into(),
        };
        assert_eq!(state_text(Some(&step)), "step 2/3 reload…");
        assert_eq!(state_text(Some(&HostState::Verifying)), "verifying…");
        assert_eq!(state_text(Some(&HostState::RollingBack)), "rolling back…");
        assert_eq!(
            state_text(Some(&HostState::Ended(HostOutcome::Interrupted))),
            "interrupted (state unknown)"
        );
    }

    #[test]
    fn a_write_card_works_out_its_diff_once() {
        let mut thread = Thread::default();
        let before = diff::computed();
        thread.ask(request(Action::WriteFile {
            path: "/etc/motd".into(),
            before: Some("hello\n".into()),
            after: "hello\nworld\n".into(),
        }));
        assert_eq!(diff::computed(), before + 1);
        let Some(Item::Approval { diff, .. }) = thread.items().last() else {
            panic!("a card");
        };
        assert!(diff.contains(&(Kind::Added, "world".into())));
        thread.ask(request(run()));
        assert_eq!(diff::computed(), before + 1, "only writes have one");
    }
}
