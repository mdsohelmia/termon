//! A scripted ACP agent for tests (feature `testing`): no adapter, no
//! network, no model. It stands in for Claude, calling the `termon` tools
//! over ACP as the real adapter does.
//!
//! What a prompt does, by its text:
//! - `run CMD` calls `run_command` with `CMD`;
//! - `read PATH` calls `read_file`;
//! - `list PATH` calls `list_dir`;
//! - `write PATH TEXT` calls `write_file`;
//! - `suggest CMD` calls `suggest_command`;
//! - `hosts TARGET` calls `fleet_hosts`;
//! - `fleet TARGET CMD` calls `fleet_run` with `CMD` on `TARGET`;
//! - `fread HOST PATH` calls `fleet_read_file`;
//! - `plan JSON` calls `submit_plan` with the parsed JSON;
//! - `wait` streams "Working…" and ends only when the turn is cancelled;
//! - a snippet draft request (ending in `Description: TEXT`) is answered
//!   with a snippet named TEXT, in a code fence, in two chunks;
//! - anything else is answered "You said: TEXT", after a two-step plan.
//!
//! Sessions offer two settings, a model (`opus`, `sonnet`) and an effort
//! (`low`, `medium`, `high`), and can be renamed: the first prompt sets
//! the session's title to its text.
//!
//! A tool call is reported as a tool call (`ToolStarted`, then
//! `ToolFinished`), then the tool's text is sent back as the reply.

use std::sync::{Arc, Mutex};

use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::{Agent, Client, ConnectTo, Responder, UntypedMessage, V1};
use serde_json::{Value, json};
use tokio::sync::oneshot;

/// The MCP revision the SDK speaks over ACP.
const MCP_VERSION: &str = "2026-07-28";

#[derive(Default)]
struct State {
    /// The id the client gave its `termon` server in `session/new`.
    server: Option<Value>,
    /// Every `session/new` params object, for assertions.
    sessions: Vec<Value>,
    /// Ends the waiting turn.
    cancel: Option<oneshot::Sender<()>>,
    calls: u64,
    model: String,
    effort: String,
    titled: bool,
    /// Every prompt's text, in order.
    prompts: Vec<String>,
    /// What the client answered to each `session/request_permission`.
    permission_outcomes: Vec<Value>,
}

fn config_options(state: &State) -> Value {
    let select = |id: &str, name: &str, category: &str, current: &str, choices: &[(&str, &str)]| {
        json!({
            "id": id,
            "name": name,
            "category": category,
            "type": "select",
            "currentValue": current,
            "options": choices
                .iter()
                .map(|(value, name)| json!({ "value": value, "name": name }))
                .collect::<Vec<_>>(),
        })
    };
    json!([
        select(
            "model",
            "Model",
            "model",
            &state.model,
            &[("opus", "Opus"), ("sonnet", "Sonnet")]
        ),
        select(
            "effort",
            "Effort",
            "thought_level",
            &state.effort,
            &[("low", "Low"), ("medium", "Medium"), ("high", "High")],
        ),
        // Left out by the client: Claude's own permission modes.
        select("mode", "Mode", "mode", "default", &[("default", "Default")]),
    ])
}

/// What the scripted agent saw. Cheap to clone.
#[derive(Clone, Default)]
pub struct Seen(Arc<Mutex<State>>);

impl Seen {
    /// The params of every `session/new` so far.
    pub fn sessions(&self) -> Vec<Value> {
        self.0.lock().unwrap().sessions.clone()
    }

    /// Every prompt's text so far.
    pub fn prompts(&self) -> Vec<String> {
        self.0.lock().unwrap().prompts.clone()
    }

    /// The client's answers to `session/request_permission` (the `outcome`
    /// objects).
    pub fn permission_outcomes(&self) -> Vec<Value> {
        self.0.lock().unwrap().permission_outcomes.clone()
    }
}

/// The agent, and a view of what it was sent.
pub fn scripted_agent() -> (impl ConnectTo<Client> + 'static, Seen) {
    scripted_agent_with(Caps {
        acp: true,
        http: false,
    })
}

/// How the scripted agent can take MCP servers.
#[derive(Debug, Clone, Copy)]
pub struct Caps {
    /// Over ACP itself (`mcpCapabilities.acp`).
    pub acp: bool,
    /// Over HTTP (`mcpCapabilities.http`). Without `acp`, the prompt
    /// `tools` lists the `termon` tools over the HTTP server it was given.
    pub http: bool,
}

/// The scripted agent with `caps`.
pub fn scripted_agent_with(caps: Caps) -> (impl ConnectTo<Client> + 'static, Seen) {
    let seen = Seen::default();
    let state = seen.0.clone();
    let cancels = seen.0.clone();
    let agent = Agent
        .v1()
        .on_receive_request(
            async move |request: UntypedMessage, responder: Responder<Value, V1>, cx| {
                let params = request.params().clone();
                match request.method() {
                    "initialize" => responder.respond(json!({
                        "protocolVersion": 1,
                        "agentCapabilities": {
                            "mcpCapabilities": { "acp": caps.acp, "http": caps.http },
                        },
                        "authMethods": [],
                    })),
                    "session/set_config_option" => {
                        let mut state = state.lock().unwrap();
                        let value = params["value"].as_str().unwrap_or_default().to_owned();
                        match params["configId"].as_str() {
                            Some("model") => state.model = value,
                            Some("effort") => state.effort = value,
                            _ => {
                                return responder.respond_with_error(
                                    agent_client_protocol::Error::invalid_params(),
                                );
                            }
                        }
                        responder.respond(json!({ "configOptions": config_options(&state) }))
                    }
                    "session/new" => {
                        let mut state = state.lock().unwrap();
                        // Each session starts at the defaults, like the adapter.
                        state.model = "opus".into();
                        state.effort = "high".into();
                        state.server = params["mcpServers"]
                            .as_array()
                            .and_then(|s| s.iter().find(|s| s["name"] == "termon"))
                            .map(|s| s["serverId"].clone());
                        state.sessions.push(params);
                        let id = format!("s{}", state.sessions.len());
                        responder.respond(json!({
                            "sessionId": id,
                            "configOptions": config_options(&state),
                        }))
                    }
                    "session/prompt" => {
                        let session = params["sessionId"].clone();
                        let text = params["prompt"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|block| block["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n");
                        state.lock().unwrap().prompts.push(text.clone());
                        let state = state.clone();
                        let connection = cx.clone();
                        // Off the dispatch loop: a tool call waits on the client.
                        cx.spawn(async move {
                            let stop = turn(&connection, &state, session, text).await?;
                            responder.respond(json!({ "stopReason": stop }))
                        })
                    }
                    method => responder.respond_with_error(
                        agent_client_protocol::Error::method_not_found().data(method),
                    ),
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            async move |notification: UntypedMessage, _cx| {
                if notification.method() == "session/cancel"
                    && let Some(cancel) = cancels.lock().unwrap().cancel.take()
                {
                    let _ = cancel.send(());
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        );
    (agent, seen)
}

fn update(session: &Value, update: Value) -> Result<UntypedMessage, agent_client_protocol::Error> {
    UntypedMessage::new(
        "session/update",
        json!({ "sessionId": session, "update": update }),
    )
}

fn say(
    cx: &ConnectionTo<Client>,
    session: &Value,
    text: &str,
) -> Result<(), agent_client_protocol::Error> {
    cx.send_notification(update(
        session,
        json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": text },
        }),
    )?)
}

/// Plays one turn; returns its stop reason.
async fn turn(
    cx: &ConnectionTo<Client>,
    state: &Arc<Mutex<State>>,
    session: Value,
    text: String,
) -> Result<&'static str, agent_client_protocol::Error> {
    let titled = std::mem::replace(&mut state.lock().unwrap().titled, true);
    if !titled {
        cx.send_notification(update(
            &session,
            json!({ "sessionUpdate": "session_info_update", "title": text }),
        )?)?;
    }
    let (word, rest) = text.split_once(' ').unwrap_or((text.as_str(), ""));
    let tool = match word {
        "run" => Some(("run_command", json!({ "command": rest }))),
        "read" => Some(("read_file", json!({ "path": rest }))),
        "list" => Some(("list_dir", json!({ "path": rest }))),
        "suggest" => Some(("suggest_command", json!({ "command": rest }))),
        "hosts" => Some(("fleet_hosts", json!({ "target": rest }))),
        // `fleet TARGET CMD…`
        "fleet" => {
            let (target, command) = rest.split_once(' ').unwrap_or((rest, ""));
            Some(("fleet_run", json!({ "target": target, "command": command })))
        }
        // `fread HOST PATH`
        "fread" => {
            let (host, path) = rest.split_once(' ').unwrap_or((rest, ""));
            Some(("fleet_read_file", json!({ "host": host, "path": path })))
        }
        // `plan {json}`
        "plan" => Some((
            "submit_plan",
            serde_json::from_str(rest).unwrap_or(Value::String(rest.to_owned())),
        )),
        "write" => {
            let (path, content) = rest.split_once(' ').unwrap_or((rest, ""));
            Some(("write_file", json!({ "path": path, "content": content })))
        }
        _ => None,
    };
    if let Some((_, description)) = text.rsplit_once("Description: ") {
        let idea = json!({
            "name": description,
            "command": "echo {{word:hi}}",
            "tags": ["test"],
        });
        say(cx, &session, "```json\n")?;
        say(cx, &session, &format!("{idea}\n```"))?;
        return Ok("end_turn");
    }
    // Asks to run its own tool, as an agent with built-in tools would.
    if word == "perm" {
        let request = UntypedMessage::new(
            "session/request_permission",
            json!({
                "sessionId": session,
                "toolCall": { "toolCallId": "own-1", "title": "Run `id` here", "kind": "execute" },
                "options": [
                    { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "reject", "name": "Reject", "kind": "reject_once" },
                ],
            }),
        )?;
        let answer = cx.send_request(request).block_task().await?;
        state
            .lock()
            .unwrap()
            .permission_outcomes
            .push(answer["outcome"].clone());
        say(cx, &session, "Asked.")?;
        return Ok("end_turn");
    }
    if word == "tools" {
        let server = state.lock().unwrap().sessions.last().and_then(|params| {
            params["mcpServers"]
                .as_array()
                .and_then(|s| s.iter().find(|s| s["name"] == "termon"))
                .cloned()
        });
        let Some(server) = server.filter(|s| s["type"] == "http") else {
            say(cx, &session, "No HTTP tools.")?;
            return Ok("end_turn");
        };
        let token = server["headers"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|h| h["name"] == "Authorization")
            .and_then(|h| h["value"].as_str())
            .map(|v| v.trim_start_matches("Bearer ").to_owned());
        let url = server["url"].as_str().unwrap_or_default().to_owned();
        let (_, body) = mcp_post(&url, token.as_deref(), "tools/list").await;
        let names: Vec<String> = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| v["result"]["tools"].as_array().cloned())
            .into_iter()
            .flatten()
            .filter_map(|t| t["name"].as_str().map(str::to_owned))
            .collect();
        say(cx, &session, &format!("Tools: {}", names.join(", ")))?;
        return Ok("end_turn");
    }
    if word == "wait" {
        let (cancel, cancelled) = oneshot::channel();
        state.lock().unwrap().cancel = Some(cancel);
        say(cx, &session, "Working…")?;
        let _ = cancelled.await;
        return Ok("cancelled");
    }
    let Some((name, arguments)) = tool else {
        cx.send_notification(update(
            &session,
            json!({
                "sessionUpdate": "plan",
                "entries": [
                    { "content": "Read the question", "priority": "high", "status": "completed" },
                    { "content": "Answer", "priority": "high", "status": "in_progress" },
                ],
            }),
        )?)?;
        say(cx, &session, "You said: ")?;
        say(cx, &session, &text)?;
        return Ok("end_turn");
    };

    let (server, call) = {
        let mut state = state.lock().unwrap();
        state.calls += 1;
        (state.server.clone(), format!("call-{}", state.calls))
    };
    cx.send_notification(update(
        &session,
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": call,
            "title": format!("termon: {name}"),
            "kind": "execute",
            "status": "pending",
        }),
    )?)?;
    let request = UntypedMessage::new(
        "mcp/message",
        json!({
            "serverId": server,
            "requestId": call,
            "method": "tools/call",
            "sessionId": session,
            "toolCallId": call,
            "params": {
                "name": name,
                "arguments": arguments,
                "_meta": {
                    "io.modelcontextprotocol/protocolVersion": MCP_VERSION,
                    "io.modelcontextprotocol/clientCapabilities": {},
                },
            },
        }),
    )?;
    let result = cx.send_request(request).block_task().await;
    let (ok, reply) = match result {
        Ok(reply) => {
            // `mcp/message` wraps the inner MCP response.
            let result = &reply["result"];
            let text: String = result["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c["text"].as_str())
                .collect();
            (result["isError"] != json!(true), text)
        }
        Err(error) => (false, error.to_string()),
    };
    cx.send_notification(update(
        &session,
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": call,
            "status": if ok { "completed" } else { "failed" },
        }),
    )?)?;
    say(cx, &session, &reply)?;
    Ok("end_turn")
}

/// Sends the MCP request `method` (no params) to the HTTP server at `url`
/// with `token` as its bearer token; returns the status and body.
pub async fn mcp_post(url: &str, token: Option<&str>, method: &str) -> (u16, String) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let rest = url.trim_start_matches("http://");
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": {
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": MCP_VERSION,
                "io.modelcontextprotocol/clientCapabilities": {},
                "io.modelcontextprotocol/clientInfo": { "name": "scripted", "version": "1" },
            },
        },
    })
    .to_string();
    let auth = token
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    let request = format!(
        "POST /{path} HTTP/1.0\r\nHost: {host}\r\nContent-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\nMCP-Protocol-Version: {MCP_VERSION}\r\n\
         Mcp-Method: {method}\r\n\
         {auth}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let Ok(mut stream) = tokio::net::TcpStream::connect(host).await else {
        return (0, String::new());
    };
    if stream.write_all(request.as_bytes()).await.is_err() {
        return (0, String::new());
    }
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response).await;
    let status = response
        .split(' ')
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default();
    (status, body)
}
