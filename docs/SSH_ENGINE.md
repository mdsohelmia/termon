# SSH engine

Status: **implemented** (Phase 2). Crate: `termon-ssh` (GPUI-free, russh
0.66 on Tokio). `termon-core` wraps it as `SessionService`.

## API

```rust
let conn = termon_ssh::connect(spec, events_tx).await?;   // ConnectSpec, mpsc::Sender<Event>
let shell = conn.open_shell(PtySize::cells(cols, rows)).await?;  // xterm-256color PTY
shell.writer.send(ShellInput::Data(bytes)).await?;           // or Resize(PtySize)
while let Some(out) = shell.output.recv().await { … }        // Data(bytes) … Closed { exit_status } | Lost(reason)
conn.ping(Duration::from_secs(5)).await;                     // false: the link is dead
conn.run_command(FIXED_COMMAND, limit).await?;              // capped stdout, no PTY
conn.disconnect().await;
```

The engine never decides trust and never talks to the user. It sends
`Event`s and, for questions, waits on the enclosed `oneshot` reply; a dropped
reply counts as "no".

| Event | Meaning |
| --- | --- |
| `Stage(Resolving / Connecting / Handshake / Authenticating / OpeningShell)` | Progress |
| `VerifyHostKey { key, reply: HostKeyVerdict }` | Handshake paused for a verdict: `Trusted`, `Rejected`, or `Mismatch { expected }` |
| `Secret { request, reply }` | Password or key passphrase; `retry: true` after a wrong one |
| `Challenge { name, instructions, fields, reply }` | Keyboard-interactive round |
| `Banner(text)` | Server pre-auth banner (capped at 4 KiB) |

## Lifecycle and timeouts

`Resolving → Connecting → Handshake (host key) → Authenticating`, then the
caller opens channels. Resolved addresses are raced (RFC 8305 "Happy
Eyeballs"): families alternate, a new attempt starts every 250 ms or as soon
as one fails, the first to connect wins. An unreachable IPv6 address no longer
uses up the timeout before IPv4 is tried. DNS, TCP and the handshake share the host's
`connect_timeout_secs`; the clock **pauses** while the user is deciding about
a host key (that question itself times out as rejected after 5 minutes).
Keepalives use `keepalive_interval_secs` (3 missed = disconnected).

Errors are `SshError` variants, each with a user-facing message:
`DnsFailed`, `ConnectTimeout`, `Network`, `HostKeyRejected`,
`HostKeyMismatch { expected, actual }`, `AuthFailed { tried }`, `NoUsername`,
`Cancelled`, `Key`, `Agent`, `Disconnected`, `Misbehaved`, `ChannelRefused`,
`Protocol`. `Disconnected` is a lost link; `Misbehaved` is a server breaking
the protocol (closing a channel before answering, or sending more than 1 MiB
before the shell starts). `is_final()` marks the ones a retry can't fix;
`is_transient()` marks network trouble (`DnsFailed`, `ConnectTimeout`,
`Network`, `Disconnected`) that an established session retries on its own.

## Host keys

`SessionService` answers `VerifyHostKey` from the `known_hosts` table
(migration 3, one key per lowercased host + port):

- same fingerprint → `Trusted`, silently;
- different key → `Mismatch`: the connection fails showing both SHA-256
  fingerprints. The only way forward is **Remove saved key…** (with a
  confirmation), after which the next attempt asks again;
- no key → the UI shows the SHA-256 fingerprint and algorithm; **Trust and
  connect** saves it, **Cancel** rejects;
- a database error → `Rejected` (unknown and changed can't be told apart).

`KnownHostRepository::trust` refuses to overwrite a different saved key.
Host certificates are rejected until a CA trust model exists.

## Authentication

The host's method goes first; then, if the server still offers them,
keyboard-interactive, else password, each prompting the user (who can cancel):

| Method | Behaviour |
| --- | --- |
| Password | Saved password first (read from the keychain just in time), then up to 3 prompts. Servers that take passwords only through keyboard-interactive (PAM) get the saved password for a single hidden prompt. |
| Private key | The saved key from the keychain; OpenSSH format, or PEM/PKCS#8 via russh. Encrypted keys use the remembered passphrase or prompt (3 tries). RSA uses the best `rsa-sha2-*` the server supports. |
| Agent | Every identity from `SSH_AUTH_SOCK`; a key the agent declines is skipped. |
| Keyboard-interactive | Each round's prompts are shown as a form; hidden fields are masked. Capped at 16 rounds. |

Secrets travel as zeroizing `Secret`s. russh's API takes `String`s for
passwords and keyboard-interactive answers, so those copies are not zeroized.

## Channels

PTYs request `xterm-256color` with echo, `ICRNL` and `IUTF8`. Input is a
bounded queue (256); output is a bounded queue (64 chunks), and when the UI
falls behind the pump stops reading so SSH flow control slows the server.
Closing every writer closes the channel. Input typed while connecting is
discarded, never sent late; a resize made meanwhile is applied when the shell
opens.

A shell's output ends with `Closed { exit_status }` when it exited or the
server closed the channel, and with `Lost(reason)` when the connection dropped
first (no exit status, signal or end-of-output before the link went away).

## Agent forwarding

`ConnectSpec::forward_agent` is the local agent socket, set by the core only
for hosts with forwarding turned on. The shell then sends
`auth-agent-req@openssh.com` (a refusal is only logged). An agent channel the
server opens is joined to a fresh connection to that socket; without
forwarding turned on, `server_channel_open_agent_forward` refuses it (russh's
default would accept). Unix only. Tested with a fake agent socket: asked for,
answered, and refused when not asked.

A host that already has a trusted key gets that key's algorithm first in the
negotiation (`prefer_host_key`), so a server offering several keys doesn't
present a different one and trip the changed-key check.

## Shared connections (`SessionGroup`)

`SessionService::open_in(group, host, size)` opens a shell on the group's
connection. The group keeps a `Weak<Connection>` behind an async mutex: the
first session to find none (or a closed one) connects while holding the
lock, so the others wait and then share it; each session holds an
`Arc`. A session that ends disconnects only if it held the last reference.
Reconnection works per session: each sees `Lost`, and the first back opens
the new connection for the rest. Typed passwords and passphrases live in the
group (`Remembered`), so any session's reconnection can use them. Dropping a
`Connection` sends `SSH_MSG_DISCONNECT` at once from a short task, rather
than waiting for every channel to wind down.

## Server stats (`termon-core/src/stats.rs`)

While a shell is open, and unless Settings → Terminal → **Show server stats**
is off, the session opens one more channel on the same connection
(`Connection::exec_stream`) running the fixed `STATS_COMMAND`: `exec sh -c
'…'`, a POSIX loop that prints named sections between `@sample` and `@end`
every 2 seconds: `@uptime` (`/proc/uptime`), `@cpu` (the `cpu` line of
`/proc/stat` and the core count), `@mem` (`MemTotal`/`MemAvailable`),
`@load` (`/proc/loadavg`), `@net` (`/proc/net/dev`), `@df` (`df -kPl`, or
`df -kP /` where `-l` isn't known) and `@ps` (top five by CPU; empty where
`ps` can't sort, as on BusyBox). It stops by itself after an hour (Termon starts it again
after 5 s), and once the channel closes its next write kills it. Without
`/proc/stat` it prints `@unsupported` and exits.

The core parses each frame (`Sample::parse`) and works out rates from the
previous one (`Sample::since`): CPU busy share from jiffies (idle + iowait
as idle), bytes per second over the server's own uptime, summed over
interfaces except `lo` and container/bridge ones (`veth*`, `docker*`,
`br-*`, `virbr*`, `cni*`, `flannel*`, `cali*`, `vxlan*`), and space used on
`/` (the root mount; every local mount is listed, up to 16), memory used as
total minus available, and load per core. Process `%CPU` is `ps`'s lifetime
average, and the details popover labels it so. Counters that go backwards
give no figure. Each sample is a
`SessionEvent::Stats(StatsUpdate::Sample(..))`; the first has only the disk.
A server that refuses the channel, prints `@unsupported` or closes it before
any sample gets `Unsupported` once and isn't asked again on that connection
(turning the setting off and on retries). `SessionInput::show_stats(bool)`
starts and stops it (`Off`); lines are capped at 4 KiB and frames at 256
lines (1024 per frame), and a stall of 15 s restarts the loop. It runs beside the shell pump
and never ends or delays the shell.

The terminal's status bar (`termon-ui/src/sessions/stats.rs`) shows CPU,
memory, load, disk (tooltip: used of size on `/`), received and sent per
second; CPU turns amber at 70 % and red at 90 %, memory and disk at 80 % and
90 %, load at 1 and 2 per core. Clicking it opens details: uptime,
five-minute graphs (150 points), disks, interfaces and processes. The latest
figures also go to `LiveStats`, which colours the host card's dot. It hides while
reconnecting, in files-only tabs and when turned off, and says "Server stats
need a Linux server" when unsupported.

## Background reconnection (`termon-core`)

A session whose shell has opened survives a dropped connection:

1. `SessionEvent::ConnectionLost { reason }`; the first attempt starts at once.
2. Each failed attempt sends `Reconnecting { attempt, delay, reason }` and
   waits 1, 2, 4, 8, 16, then 30 s between attempts, without limit, until it
   works or the tab is closed. `SessionInput::reconnect_now()` skips the wait.
3. Success sends `Connected { shell }` with a new `ShellId`: a new login shell.
   Remote programs from the old shell are not resumed (that needs tmux/screen
   on the server).

Only transient errors retry. A changed host key, a refused login, a cancelled
prompt or a setup error stops with `Failed`, as on first connect. Host keys
are verified exactly as on first connect. A password or passphrase the user
typed during the session is remembered in memory (zeroizing) for later
attempts and dropped with the tab. Keyboard-interactive codes are asked again.

**No replay.** Keystrokes are tagged with the `ShellId` the user was typing
into, and the core drops any tagged for an earlier shell. A keystroke in
flight when the link dropped can't land in the new shell. Input during the
outage is discarded; only the latest terminal size carries over.

**Noticing a dead link early.** Besides keepalives (`keepalive_interval_secs`,
3 missed), the session pings the server (5 s limit) when the wall clock jumps
(the computer slept), when typing gets no output for 5 s, and on "Reconnect
now". A failed ping counts as a lost connection.

**First connections don't retry by themselves**; they show the error with
Try again.

On a host's first connection (OS still unknown) the core runs
`cat /etc/os-release 2>/dev/null || uname -s` (5 s, 8 KiB cap), maps it with
`HostOs::detect`, and saves the result unless the user picked an OS meanwhile.

## Tests

- `crates/termon-ssh/tests/engine.rs` (16): an in-process russh server
  (`termon_ssh::testing`, feature `testing`) covers the interactive shell,
  echo, resize and exit status; unknown key declined, dropped and changed;
  saved, wrong and cancelled passwords; encrypted keys with a wrong then right
  passphrase; key → password fallback; keyboard-interactive; PAM-style
  password; capped commands; closed port; silent server timeout; a cut
  connection reports `Lost` and fails `ping`; the agent is forwarded only
  when asked, and an unasked agent channel is refused. A unit test covers address
  interleaving. The test server can cut connections (`drop_connections`) and
  go down and come back with the same key (`stop` / `resume`).
- `crates/termon-core/tests/sessions.rs`: trust once, OS detection,
  silent reconnect, changed key blocked, removal re-asks; a dropped
  connection reconnects with the typed password and no questions, doesn't
  replay input typed for the lost shell, and keeps the latest size; a failed
  first connection doesn't retry. A unit test covers the backoff schedule.
  Stats: frames stream on their own channel with nothing sent to the shell,
  rates from the second sample, off and on again; a server that can't run
  the loop is told once, not retried. Unit tests parse `/proc` and `df`
  output, skip `lo` and `docker0`, survive a reboot, refuse garbage, and
  check the command stays one single-quoted `sh` script.
- `examples/ssh_probe.rs`: read-only smoke test against a real server, which
  refuses unknown keys unless the expected fingerprint is passed. Run against
  Ubuntu 24.04 (OpenSSH) with password auth.

Not covered yet: agent authentication against a real agent, and an OpenSSH
server in a container.
