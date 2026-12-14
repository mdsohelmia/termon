# Termon: SSH with AI that never holds your keys

A script for a video of about 90 seconds (around 230 words of voiceover).
Each scene says what to show on screen and what the voiceover says.

- **Length:** about 90 seconds
- **Tone:** calm and confident
- **Theme on screen:** Termon Dark

## 1. Hook (0:00–0:08)

**On screen:** A terminal with a stack of server tabs. Cut to a chat box with
a password pasted into it, blurred out with a red ✕.

**Voiceover:**

> AI can fix your servers. But to do that, most tools want your SSH keys. We
> didn't think that was okay.

## 2. Why Termon (0:08–0:20)

**On screen:** Termon opens on the Hosts page. A key icon slides into a
"Keychain" lock.

**Voiceover:**

> Meet Termon, an AI-native SSH workstation. Claude works on your servers, but
> your passwords and private keys stay in your system keychain. Termon keeps
> the connection. Claude only gets what you allow.

## 3. Host levels (0:20–0:30)

**On screen:** Settings → AI agent. Pick a level for each host: Off,
Read-only, Ask, Autonomous. Mark `prod` as **Ask**.

**Voiceover:**

> You choose what Claude can do on each server, from fully off to fully
> autonomous, and production can always ask you first.

## 4. Fleet agent (0:30–0:48)

**On screen:** Press `⌘6`. Pick the `web` tag and click **Check all
servers**. Read-only checks run side by side on several hosts, then a report
appears.

**Voiceover:**

> Ask about one server or your whole fleet. Read-only checks run in parallel.
> When a change touches several hosts, Termon runs it as a plan: one canary
> first, a check after every step, and an automatic rollback if anything
> fails. Every action is recorded, host by host.

## 5. The everyday workstation (0:48–1:10)

Quick cuts of about 3 seconds each:

| On screen | Caption |
| --- | --- |
| Tabs and splits: `⌘D`, then `⌘⇧D` | Split terminals on the same connection. |
| A grey inline hint fills in a git branch | Completion that knows your server. |
| `⌘4`, drag a file from your Mac to the server | Drag-and-drop file transfer. |
| `⌘E` on `nginx.conf`, edit, `⌘S` | Edit server files safely. |
| `⌘5`, run a snippet with a `{{placeholder}}` | Saved commands, ready to run. |
| The status bar with CPU, memory and network graphs | Live server health. |

**Voiceover (over the cuts):**

> And it's a complete SSH workstation: tabs and splits, smart completion,
> drag-and-drop SFTP, safe file editing, snippets, and live server health.
> It's native Rust, fast, and not Electron.

## 6. Privacy (1:10–1:20)

**On screen:** Settings → Sync, with a folder picker (iCloud Drive /
Syncthing) and a passphrase field. An "Offline" badge.

**Voiceover:**

> No account and no cloud of ours. Termon works offline. Sync is optional,
> encrypted with your passphrase, and goes through a folder you choose.

## 7. Close (1:20–1:30)

**On screen:** The Termon logo, then
`brew install --cask mdsohelmia/termon/termon`, then the GitHub URL. Small
text: macOS · Linux.

**Voiceover:**

> Termon. Your servers, your keys, with AI that works for you. Free and open
> source for macOS and Linux.

## Production notes

- **"Never holds your keys" is accurate** for login credentials. Don't show
  Claude reading a `.env` file: the output of that command does reach Claude
  (see [AI_AGENT.md](AI_AGENT.md#security-rules)).
- **Fleet plans have only run in tests so far.** For scene 4, show **Check all
  servers** (read-only) rather than a live change to several hosts.
- **Live server health only works for Linux servers**, so use a Linux host in
  scene 5.
- **"Free and open source"** comes from the Apache-2.0 license. Change that
  line if you'd rather not say it.
- Existing screenshots in [screenshots/](screenshots/) can serve as
  storyboard frames.
