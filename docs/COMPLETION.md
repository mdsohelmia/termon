# Shell completion

Status: **implemented**. Code: `crates/termon-suggest` (the engine, no GPUI,
no I/O), `crates/termon-ui/src/sessions/prompt.rs` (prompt tracking, menu,
keys), `sessions/completion.rs` (background fetching, the integration hook),
`sessions/element.rs` (the grey hint), `crates/termon-terminal/src/marks.rs`
(OSC 7 / OSC 133).

Completion works with the server's own Bash, Zsh or Fish as they are: nothing is
installed, and the shell's line editor stays in charge. Termon reads what's
typed from the screen, works out what can come next, and types the missing
characters when you accept an item.

## What it completes

| At the cursor | From |
| --- | --- |
| A command (first word, or after `|`, `;`, `&&`, `sudo`, `watch`…) | Commands with specs, a built-in list of common ones, and every program on the server's `PATH` |
| A subcommand (`git che`, `docker compose u`, `systemctl res`) | Specs |
| An option (`git commit --am`), an option's value (`journalctl -u ng`, `grep --color=al`) | Specs |
| An argument: branch, tag, remote, changed file, container, image, network, volume, compose service, systemd unit, SSH host, user, group, pid, process name | Allow-listed server queries named by specs |
| A path (`cat /etc/ho`, `cd ~/pro`, `vim src/ma`, after `>`) | The server's folders, listed over SFTP |
| The whole line | Commands run before (this host first) |
| An argument used before in the same place (`ssh ` → hosts you connected to) | History |
| Anything else typed after a command | Words on screen (a file `ls` printed, a container id) |

Matching is by prefix first, then fuzzy (`chpk` → `cherry-pick`): the
letters in order, the first one at a word start, at least two typed. Smart
case: lowercase ignores case, a capital makes it exact.

## Order

1. Prefix matches before fuzzy ones.
2. Whole history lines (most used first, this host counting double).
3. **What you used here before.** For the words before the cursor, the
   500 most recent history lines say which word followed them (`systemctl
   status` → `ssh`), weighted by uses, this host double. Every command of a
   line counts (`systemctl status ssh | head` teaches `ssh`). A value also
   counts uses of its stem, so `ssh` lifts `ssh.service` and `ssh.socket`.
   The item keeps its own kind and description and adds `· 2×`.
   An option you used with its value glued on (`--color=always`) is
   offered as `--color=`, with no space, ready for the value.
4. Kind: subcommands and values; then files, folders and options; then
   commands (those from specs and the built-in list before ones only on the
   server's `PATH`); then words from history; then words on screen.
5. Match quality, then name.

Nothing extra is stored: learning reads the command history Termon
already keeps.

## Hard-to-undo lines

A history line that does something hard to undo gets a red warning icon
and says why, in red: `rm -r…` (deletes recursively), `git push -f` or
`+branch`, `git reset --hard`, `git clean -f`, `git branch -D`, `dd of=`,
`mkfs`, `wipefs`, `shred`, writing to `/dev/sd*` and other disks,
`chmod`/`chown -R … /`, `reboot`/`shutdown`/`systemctl poweroff`,
`crontab -r`, `iptables -F`, `ufw disable`, `docker … prune`,
`docker volume rm`, `kubectl delete`, `terraform destroy`, and SQL
`DROP`/`TRUNCATE TABLE`. Words are read as the shell splits them, past
`sudo` and similar wrappers and in every command of the line, so
`echo 'rm -rf /'` isn't flagged (`risk.rs`).

Choosing such a line and pressing Enter types it without running it. It's
a reminder, not a guard: the same command typed by hand runs as always.

## Mid-line

Text after the cursor is read up to a zsh right-hand prompt (the first
4-space gap). With the cursor inside a word, there's no menu. Before a
space (`ca| /etc/hosts`), the word is completed without a trailing space,
there's no grey hint, and whole history lines aren't offered.

## Long commands

A command that wraps onto more rows completes like any other; the menu
goes under the cursor's row. See TERMINAL_ENGINE.md for how the prompt is
followed.

## The menu

Each row has an icon for its kind (history, command, subcommand, option,
value, folder, file, screen), the label with the matched letters in bold,
and on the right the description: for a history line, how often and when
(`3× · 2h ago`); for an item used before, the description and `· N×`. When
the highlighted row's description is cut off, the line under the list
shows it whole. The footer shows the position in a long list and the keys.
New server data keeps the highlight on an item you moved it to; otherwise
the best item stays highlighted.

## Keys

| Key | With the menu open |
| --- | --- |
| **Tab** | Types the highlighted item. With no menu, Tab goes to the shell's own completion. |
| **⌘I** (macOS), **Ctrl+Space** | Opens the menu now: after Esc, or when it opens only on demand. Ctrl+Space is macOS's input-source shortcut unless turned off in System Settings, so ⌘I is the Mac key; away from a prompt Ctrl+Space goes to the program. |
| **→** / **End** | Types the grey hint after the cursor (if there is one); otherwise goes to the shell. |
| **↑ / ↓**, **PgUp / PgDn** | Move the highlight (the list scrolls; 8 show at once). |
| **Enter** | After moving the highlight: types the item and runs the line. A line marked as hard to undo is only typed; Enter again runs it. Otherwise Enter goes to the shell. |
| **Esc** | Closes the menu until the input changes. |

The **grey hint** (inline autosuggestion) is the most-used history line that
extends what's typed, or else the only completion that does. It shows as
you type.

The **list** shows once typing pauses for 80 ms, so it doesn't flicker
while you type quickly; once showing, it follows each keystroke at once.
Until it shows, keys other than → and End go to the shell. With
Settings → Terminal → **Menu only when asked**, it stays closed until ⌘I
(or Ctrl+Space), then stays open while you type, until Esc, Enter or an
item is taken.

Accepting a prefix match types the rest. A fuzzy match, or a value that
needs different quoting, first erases the word with DEL (`0x7f`, one per
character; Bash's and Zsh's line editors treat it as backspace), then types
the whole word. Completed words get a trailing space, folders a `/`.

## Quoting

`shell.rs` splits the line as Bash and Zsh do: blanks; `\` escapes;
`'…'` is literal; `"…"` keeps `\` before `"`, `\`, `$` and `` ` ``; `$'…'`;
`|`, `;`, `&`, `(`, `)` start a new command; `<`, `>` and `2>&1` redirect.
Values are escaped for the quote the word is open in, so `cat "my f` →
`cat "my file.txt" ` and `cat my` → `cat my\ file.txt `. Zsh also escapes
`^` and a leading `=`. A leading `~/` is left to expand. Words reused from
history are typed back exactly as written, so `$VAR` stays a variable.

Fish (`Dialect::Fish`) differs: inside `'…'`, `\'` and `\\` are escapes;
inside `"…"` the backtick isn't special; there's no `$'…'`. Outside quotes
it escapes Fish's own list (`~`, `%`, `^` and the rest of `$*?#(){}[]<>&|;"'`
and space, but not `!` or the backtick), and writes a newline as `\n`.

Fish draws its own grey autosuggestion after the cursor. Text after the
cursor that is drawn unlike the character before it is taken to be that
suggestion, not typed text, and Termon's own hint is off in Fish. When the
suggestion starts with a space this can't be told apart from typed text,
so completion then acts as in mid-line (no trailing space, no history
lines).

## Where the shell is

Paths, git and compose need the shell's folder. Server data of any kind
needs Termon to know the prompt belongs to the shell it connected, not one
started from it (`ssh db-01`, `sudo -i`, `docker exec -it`).

- **With shell integration** (Settings → Terminal → **Shell integration**,
  off by default): when a tab connects, Termon asks the server for the login
  shell's name (a fixed command on its own channel). For Bash, Zsh or Fish
  it types a one-line hook at the first empty prompt (Fish: a
  `--on-event fish_prompt` function, defined once). The hook starts with a
  space, so shells set to ignore such lines leave it out of history. Before
  each prompt the hook prints OSC 133;D (last status), OSC 7 (folder) and
  OSC 133;A with `termon-shell=bash|zsh|fish`. It adds itself ahead of the
  user's own prompt hooks and only once. When the first marked prompt
  arrives, the hook's echo is erased from the screen locally. A prompt
  without the mark (a nested shell, another machine) gets no server data.
- **Without it**: a login shell starts in the home folder, so that's the
  folder until a `cd`, `pushd` or `popd` runs. After that, relative paths
  and git aren't completed. Server data stops after a command that starts a
  nested shell (`ssh` without a remote command, `su`, `sudo -i`/`-s`,
  `sudo bash`, `bash` with no script, `docker`/`kubectl exec -it`, `tmux`,
  `screen`…), and resumes after a matching `exit`, `logout` or Ctrl-D at an
  empty prompt (`track.rs`). This is a cautious guess: it can switch server
  data off when it wasn't needed, but it is meant never to leave it on for
  the wrong machine.

## Fetching

The engine never waits. `Engine::complete` answers at once with what it has
and lists the `Source`s it would also use. The view fetches those in the
background; results go into a per-tab `Cache` and the menu is recomputed.

- **Folders**: an SFTP session opened for completion on the tab's own
  connection (its home folder is read at the same time). At most 5000
  entries per folder.
- **Queries** (`remote.rs`, `RemoteQuery`): 16 fixed command lines, each run
  as `LC_ALL=C sh -c '<script>' 2>/dev/null` on a channel of its own, at most
  256 KiB of output and 3 s. The folder they run in is the only part that
  varies, and it is single-quoted. Nothing typed at the prompt ever goes into
  a command line. Failures (no git here) count as empty answers.
- **Cache**: each answer stays fresh from 5 s (processes) to 10 minutes
  (commands, users). Stale data is shown while it's fetched again. A
  request is never in flight twice, and a lost one is retried after 10 s. At
  most 64 sources are kept. Files, branches, containers and other volatile
  data are dropped after each command runs. Answers for an earlier
  connection are discarded.
- Values with control characters, or longer than 256 bytes, are never
  offered, so a file name can't drive the terminal when typed.

The engine takes about 1 ms per keystroke against 5000 files or commands
(release build; `cargo test -p termon-suggest --release -- --ignored
latency --nocapture`), so it runs on the UI thread.

## Specs

A spec declares what a command accepts. Built-ins are JSON files in
`crates/termon-suggest/specs/` (git, docker and compose, systemctl,
journalctl, ssh/scp/rsync, cargo, npm, apt, dnf, ufw, kubectl, tmux,
kill/pkill, sudo and other wrappers, and about 60 file and network tools).

Your own specs go in the data folder's `completions/` folder as `*.json`
files. That's `~/Library/Application Support/dev.termon.Termon/completions/`
on macOS, or `$TERMON_DATA_DIR/completions/`. They're read at startup, in
name order, and a spec replaces a built-in of the same name. A file that
doesn't parse is skipped and logged. Specs are data only: they can name
fixed suggestions, `files`/`folders`, and the built-in generators below, and
nothing in them is ever run.

```json
{
  "name": ["deploy", "dpl"],
  "description": "Ship a release",
  "options": [
    { "name": ["-e", "--env"], "description": "Target", "args": { "suggestions": ["staging", "production"] } },
    { "name": "--dry-run", "description": "Only show the plan" },
    { "name": "-C", "args": { "template": "folders" }, "persistent": true }
  ],
  "subcommands": [
    { "name": "rollback", "description": "Go back", "args": { "generators": ["git-tags"] } },
    { "name": "logs", "args": [{ "generators": ["docker-containers"] }, { "name": "command", "command": true, "optional": true }] }
  ],
  "args": { "template": "files", "variadic": true }
}
```

| Field | Meaning |
| --- | --- |
| `name` | A name or a list of aliases (letters, digits, `.`, `_`, `-`, `+`). |
| `description` | Shown in the menu. |
| `subcommands`, `options` | Nested specs; options as below. |
| `args` | One argument or a list. Absent: anything, completed as paths. `[]`: none. |
| option `args` | The option's value, as the next word or after `=`. |
| option `persistent` | Also valid after subcommands. |
| option `repeatable` | Offered again after use. |
| option `exclusiveOn` | Options it can't be used with (`"exclusiveOn": ["--bzip2"]`). Once either is on the line, the other isn't offered; listing it on one side is enough. Built-ins use it for `tar`'s compressors, `git reset --soft/--mixed/--hard` and `git merge`/`pull` fast-forward modes. |
| arg `suggestions` | Fixed values, as strings or `{ "name", "description" }`. |
| arg `template` | `files` or `folders`. |
| arg `generators` | Any of `commands`, `git-branches`, `git-tags`, `git-remotes`, `git-changed`, `docker-containers`, `docker-images`, `docker-networks`, `docker-volumes`, `compose-services`, `systemd-units`, `ssh-hosts`, `users`, `groups`, `pids`, `process-names`. |
| arg `variadic`, `optional` | Takes every remaining word; may be left out. |
| arg `command` | The remaining words are a command of their own (`sudo`, `watch`, `docker exec`). |

Unknown fields and generators are errors, so a typo doesn't silently do
nothing.

## Extending

- **A provider**: implement `termon_suggest::Provider` (read the `Scope`, call
  `Collector::offer` / `need`) and add it with `Engine::with_provider`.
- **Another shell**: add a `Dialect` variant with its splitting and
  escaping rules (as Fish did), an integration hook, and its name in
  `Dialect::from_name`. Specs, providers, matching and the UI don't change.
- **A generator**: add a `RemoteQuery` variant with a fixed script, a parser
  and a freshness. Keep it read-only and free of input; the tests check
  every script for writes.

## Tests

- `termon-suggest` (56, one ignored for latency): tokenizer and
  escaping round trips, matcher, context resolution (subcommands,
  options, values, wrappers, redirections), every built-in spec loading,
  custom specs, query command lines (the folder is one quoted word under
  `sh -c`) and parsers, the cache, nesting guesses, and the engine end to end
  (paths with spaces and quotes, Zsh escaping, server data arriving, history
  words typed literally, ghost text, custom providers, limits, learned
  ranking, mid-line completion, matched letters, hard-to-undo commands
  and look-alikes that aren't, Fish quoting round trips in every quote,
  options that can't be combined, `--opt=` offered as used).
- `sessions/prompt/tests.rs` (23): menu and hint keys, fuzzy erase bytes,
  scrolling, fetching and filling, server data stopping after `ssh` and
  resuming after `exit`, integration marks and the hook echo being erased,
  text after the cursor and a right-hand prompt, commands wrapping onto
  more rows (also while the screen scrolls), a continuation prompt, Enter
  on a risky line, the highlight when data arrives, Fish's autosuggestion,
  the list waiting for a pause, on-demand mode, ⌘I/Ctrl+Space after Esc.
- `sessions/view.rs` (4): matched-letter ranges, `N× · 2h ago` details,
  a risky line's reason, when a row gets the preview line.
- `the_completion_menu_completes_with_tab_and_learns_commands` (UI, real SSH
  test server).
- `termon-core` `load_specs`: user files extend and override; bad files
  are reported.
- Checked against Ubuntu 24.04 (its bash), read-only, on 2026-12-12:
  - the hook was typed and erased, and `$PROMPT_COMMAND` held `__termon_mark`;
  - after `cd /etc`, `cat hos` listed `/etc` over SFTP;
  - `systemctl status ss` listed units with descriptions;
  - `git ch` showed subcommands with descriptions;
  - `echo $P` showed history and the grey hint, and Tab typed
    `$PROMPT_COMMAND` unescaped;
  - `/etc/hostn` + Tab gave `/etc/hostname `.

  Later the same day, the menu: `git chpk` showed `cherry-pick`; after
  `systemctl status ssh --no-pager | head -3`, `systemctl status s` listed
  that line (`2× · 2m ago`), then `ssh.service` and `ssh.socket` (`· 2×`),
  ahead of other units; `ca` listed `cargo` and `cat` before
  `cache_check`; with the cursor inside a word there was no menu, and
  before ` /etc/hostname` Tab typed a command without a space.
  Then: a 200-character `echo … && systemctl status ss` wrapped onto a
  second row and listed units there; a `git reset --hard origin/main`
  history line (added to the local test database, never run) showed the
  warning, and Enter only typed it (the line was then cleared).
  Then: the list appeared after the pause; Esc closed it and ⌘I brought it
  back; with **Menu only when asked** on, `systemctl status s` showed only
  the grey hint until ⌘I, and the list stayed open while typing.
  Ctrl+Space didn't reach Termon on that Mac (the input-source shortcut was
  on), which is why ⌘I exists.

  **Fish is checked by unit tests only.** Fish wasn't installed on the
  test server or locally, so the hook and the autosuggestion handling
  haven't run against a real Fish.

  Both hooks were also run in local bash 3.2 and zsh 5.9 ptys: folder,
  `cd` and exit status were reported.

## Not yet

A real-Fish check; completing a word the cursor is inside;
npm scripts and make targets (they'd need file parsing or running code);
learning from picks that weren't run (only commands run count).
