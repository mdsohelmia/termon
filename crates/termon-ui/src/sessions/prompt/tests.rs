use super::*;
use termon_suggest::{EntryKind, RemoteQuery};
use termon_terminal::{GridSize, Palette};

/// A shell at its prompt: bracketed paste on, `$ ` drawn.
fn shell() -> Terminal {
    let mut terminal = Terminal::new(GridSize::new(40, 10), 100, Palette::default());
    terminal.advance(b"\x1b[?2004h$ ");
    terminal
}

/// Types `text` at the prompt as the shell would echo it.
fn type_text(prompt: &mut Prompt, terminal: &mut Terminal, text: &str) {
    for c in text.chars() {
        prompt.key(terminal, true, &c.to_string(), false);
        prompt.output(terminal, c.to_string().as_bytes());
    }
}

/// Runs `command` at the prompt and draws the next one.
fn run(prompt: &mut Prompt, terminal: &mut Terminal, command: &str) {
    type_text(prompt, terminal, command);
    prompt.key(terminal, true, "enter", false);
    prompt.output(terminal, b"\r\n$ ");
}

fn entry(command: &str) -> HistoryEntry {
    HistoryEntry {
        command: command.into(),
        uses: 3,
        last_used: 0,
        this_host: true,
    }
}

/// The menu after a pause in typing: computed, then revealed.
fn show(prompt: &mut Prompt, terminal: &Terminal) {
    prompt.refresh(terminal, true, &engine());
    if let Some(input) = prompt.menu().map(|m| m.input.clone()) {
        prompt.reveal(&input);
    }
}

fn engine() -> Engine {
    Engine::default()
}

fn folder(path: &str) -> Source {
    Source::Folder(path.into())
}

fn file(name: &str) -> Entry {
    Entry {
        value: name.into(),
        description: None,
        kind: EntryKind::File,
    }
}

#[test]
fn a_command_is_read_back_once_the_shell_echoed_it() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    type_text(&mut prompt, &mut terminal, "ls -la");
    prompt.key(&terminal, true, "enter", false);
    // The echo of Return and the output arrive together.
    let out = prompt.output(&mut terminal, b"\r\ntotal 0\r\n$ ");
    assert_eq!(out.command.as_deref(), Some("ls -la"));
    // The next command starts at the new prompt, not where typing was.
    type_text(&mut prompt, &mut terminal, "pwd");
    prompt.key(&terminal, true, "enter", false);
    let out = prompt.output(&mut terminal, b"\r\n/root\r\n$ ");
    assert_eq!(out.command.as_deref(), Some("pwd"));
}

#[test]
fn nothing_is_tracked_away_from_a_prompt() {
    let mut terminal = shell();
    terminal.advance(b"\x1b[?2004l");
    let mut prompt = Prompt::default();
    type_text(&mut prompt, &mut terminal, "vim");
    prompt.key(&terminal, true, "enter", false);
    let out = prompt.output(&mut terminal, b"\r\n");
    assert_eq!(out.command, None);
}

#[test]
fn output_keeps_the_terminal_effects_in_order() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    let out = prompt.output(&mut terminal, b"\x1b]0;one\x07\x07");
    assert!(matches!(
        out.effects.as_slice(),
        [Effect::Title(Some(t)), Effect::Bell] if t == "one"
    ));
}

#[test]
fn the_menu_offers_history_and_tab_types_the_rest() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    prompt.set_history(vec![entry("git status")]);
    type_text(&mut prompt, &mut terminal, "git st");
    show(&mut prompt, &terminal);
    let menu = prompt.menu().expect("menu");
    assert_eq!(menu.input, "git st");
    assert_eq!((menu.col, menu.row), (2, 0));
    assert_eq!(menu.items[0].label, "git status");
    assert_eq!(prompt.ghost(), Some("atus"));
    assert_eq!(prompt.menu_key("tab"), MenuKey::Type(b"atus".to_vec()));
    assert!(prompt.menu().is_none());
    // With suggestions off there's no menu.
    type_text(&mut prompt, &mut terminal, " ");
    prompt.refresh(&terminal, false, &engine());
    assert!(prompt.menu().is_none());
}

#[test]
fn right_takes_the_hint_and_a_fuzzy_match_erases_first() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    type_text(&mut prompt, &mut terminal, "git chec");
    show(&mut prompt, &terminal);
    // The menu sits under the word.
    assert_eq!(prompt.menu().unwrap().col, 6);
    assert_eq!(prompt.menu_key("right"), MenuKey::Type(b"kout ".to_vec()));

    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    type_text(&mut prompt, &mut terminal, "git chpk");
    show(&mut prompt, &terminal);
    assert_eq!(prompt.ghost(), None, "a fuzzy match isn't a hint");
    assert_eq!(prompt.menu_key("right"), MenuKey::Pass);
    let MenuKey::Type(bytes) = prompt.menu_key("tab") else {
        panic!("typed");
    };
    assert_eq!(bytes, b"\x7f\x7f\x7f\x7fcherry-pick ");
}

#[test]
fn a_chosen_item_runs_on_enter_and_escape_dismisses_until_typing() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    prompt.set_history(vec![entry("make test"), entry("make build")]);
    type_text(&mut prompt, &mut terminal, "make");
    show(&mut prompt, &terminal);
    assert_eq!(prompt.menu_key("enter"), MenuKey::Pass, "nothing chosen");
    assert_eq!(prompt.menu_key("escape"), MenuKey::Changed);
    show(&mut prompt, &terminal);
    assert!(prompt.menu().is_none(), "dismissed at this input");
    type_text(&mut prompt, &mut terminal, " ");
    show(&mut prompt, &terminal);
    assert!(prompt.menu().is_some(), "back once the input changes");
    assert_eq!(prompt.menu_key("down"), MenuKey::Changed);
    let MenuKey::Type(bytes) = prompt.menu_key("enter") else {
        panic!("an item is typed");
    };
    assert_eq!(bytes.last(), Some(&b'\r'));
    assert!(prompt.menu().is_none());
}

#[test]
fn a_long_menu_scrolls_with_the_highlight() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    type_text(&mut prompt, &mut terminal, "git ");
    show(&mut prompt, &terminal);
    let count = prompt.menu().unwrap().items.len();
    assert!(count > VISIBLE);
    assert_eq!(prompt.menu().unwrap().shown().count(), VISIBLE);
    for _ in 0..VISIBLE {
        prompt.menu_key("down");
    }
    let menu = prompt.menu().unwrap();
    assert_eq!((menu.selected, menu.first), (VISIBLE, 1));
    prompt.menu_key("up");
    prompt.menu_key("pageup");
    assert_eq!(prompt.menu().unwrap().first, 0);
}

#[test]
fn files_are_asked_for_then_offered_once_they_arrive() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    prompt.set_home("/root".into());
    type_text(&mut prompt, &mut terminal, "cat no");
    let fetch = prompt.refresh(&terminal, true, &engine());
    assert_eq!(fetch, [folder("/root/")], "a login shell starts at home");
    // Asked again before it arrives: not fetched twice.
    assert!(prompt.refresh(&terminal, true, &engine()).is_empty());
    prompt.fill(folder("/root/"), vec![file("notes.txt")]);
    show(&mut prompt, &terminal);
    assert_eq!(prompt.menu().unwrap().items[0].label, "notes.txt");
}

#[test]
fn server_data_stops_after_ssh_until_exit() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    prompt.set_home("/root".into());
    run(&mut prompt, &mut terminal, "ssh db-01");
    type_text(&mut prompt, &mut terminal, "cat no");
    assert!(
        prompt.refresh(&terminal, true, &engine()).is_empty(),
        "this prompt is another machine's"
    );
    prompt.key(&terminal, true, "enter", false);
    prompt.output(&mut terminal, b"\r\n$ ");
    run(&mut prompt, &mut terminal, "exit");
    type_text(&mut prompt, &mut terminal, "cat no");
    assert_eq!(
        prompt.refresh(&terminal, true, &engine()),
        [folder("/root/")]
    );
    // After a `cd` the folder isn't known without integration.
    run(&mut prompt, &mut terminal, "cd /etc");
    type_text(&mut prompt, &mut terminal, "cat ho");
    assert!(prompt.refresh(&terminal, true, &engine()).is_empty());
}

#[test]
fn integration_reports_the_folder_and_marks_its_own_prompts() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    let marked =
        b"\r\n\x1b]133;D;0\x07\x1b]7;file://web/srv/app\x07\x1b]133;A;termon-shell=zsh\x07$ ";
    prompt.output(&mut terminal, marked);
    type_text(&mut prompt, &mut terminal, "git checkout ma");
    let fetch = prompt.refresh(&terminal, true, &engine());
    assert!(fetch.contains(&Source::Query {
        query: RemoteQuery::GitBranches,
        cwd: Some("/srv/app".into()),
    }));
    // `ssh` elsewhere: that prompt isn't marked, so no server data.
    prompt.key(&terminal, true, "enter", false);
    prompt.output(&mut terminal, b"\r\nother$ ");
    type_text(&mut prompt, &mut terminal, "cat x");
    assert!(prompt.refresh(&terminal, true, &engine()).is_empty());
}

#[test]
fn the_hook_echo_is_erased_when_the_shell_answers() {
    let mut terminal = Terminal::new(GridSize::new(20, 6), 100, Palette::default());
    terminal.advance(b"\x1b[?2004hmotd\r\n$ ");
    let mut prompt = Prompt::default();
    assert!(prompt.ready_for_hook(&terminal));
    let hook = " hook-text-that-wraps-over-two-rows\r";
    prompt.hook_typed(&terminal, hook.len());
    assert!(!prompt.ready_for_hook(&terminal));
    // The shell echoes it, runs it and draws a marked prompt.
    prompt.output(&mut terminal, hook.trim_end().as_bytes());
    prompt.output(&mut terminal, b"\r\n\x1b]133;A;termon-shell=bash\x07$ ");
    assert_eq!(terminal.visible_text().trim_end(), "motd\n$");
    assert_eq!(terminal.cursor_position(), (2, 1));
}

#[test]
fn remembering_counts_repeats_and_skips_what_isnt_worth_it() {
    let mut prompt = Prompt::default();
    assert!(prompt.remember("cargo build", 10));
    assert!(prompt.remember("cargo build", 20));
    assert!(!prompt.remember(" secret", 30));
    assert_eq!(prompt.history.len(), 1);
    assert_eq!(
        (prompt.history[0].uses, prompt.history[0].last_used),
        (2, 20)
    );
}

#[test]
fn completes_before_words_after_the_cursor_but_not_inside_one() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    type_text(&mut prompt, &mut terminal, "git che main");
    // ← five times: the shell moves the cursor back.
    prompt.key(&terminal, true, "left", false);
    prompt.output(&mut terminal, b"\x1b[5D");
    show(&mut prompt, &terminal);
    let menu = prompt.menu().expect("menu before ` main`");
    assert_eq!(menu.items[0].label, "checkout");
    assert_eq!(
        prompt.ghost(),
        None,
        "no hint over the text after the cursor"
    );
    // The blank before `main` is already there: no extra space.
    assert_eq!(prompt.menu_key("tab"), MenuKey::Type(b"ckout".to_vec()));
    // Inside `che`: no menu.
    prompt.output(&mut terminal, b"\x1b[D");
    show(&mut prompt, &terminal);
    assert!(prompt.menu().is_none());
}

#[test]
fn a_right_hand_prompt_is_not_input() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    // zsh draws RPROMPT at the right edge, then puts the cursor back.
    terminal.advance(b"\x1b[30G12:04\x1b[3G");
    type_text(&mut prompt, &mut terminal, "git chec");
    show(&mut prompt, &terminal);
    assert_eq!(prompt.ghost(), Some("kout "), "at the end of the input");
}

/// A command longer than the 40-column row.
const LONG: &str = "docker run --rm -it --name web -p 8080:80 -v /srv:/srv ngi";

#[test]
fn a_command_that_wraps_onto_more_rows_is_still_input() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    type_text(&mut prompt, &mut terminal, LONG);
    assert_eq!(terminal.cursor_position().1, 1, "wrapped");
    assert_eq!(
        prompt.input(&terminal),
        Some((LONG.to_owned(), String::new()))
    );

    // At the bottom row the screen scrolls as it wraps; input follows.
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    run(&mut prompt, &mut terminal, "ls");
    prompt.output(&mut terminal, b"\r\n\r\n\r\n\r\n\r\n\r\n\r\n\r\n\r\n$ ");
    type_text(&mut prompt, &mut terminal, LONG);
    assert_eq!(
        prompt.input(&terminal),
        Some((LONG.to_owned(), String::new()))
    );

    // Read back whole once run.
    prompt.key(&terminal, true, "enter", false);
    let out = prompt.output(&mut terminal, b"\r\n$ ");
    assert_eq!(out.command.as_deref(), Some(LONG));
}

#[test]
fn text_after_the_cursor_on_the_next_row_counts() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    type_text(&mut prompt, &mut terminal, LONG);
    // The line editor moves the cursor back up to just after `-it`
    // (`$ ` and 19 characters in).
    prompt.output(&mut terminal, b"\x1b[1;22H");
    let (before, after) = prompt.input(&terminal).unwrap();
    assert_eq!(before, "docker run --rm -it");
    assert_eq!(after, " --name web -p 8080:80 -v /srv:/srv ngi");
}

#[test]
fn a_continuation_prompt_is_not_input() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    type_text(&mut prompt, &mut terminal, "for i in 1 2");
    // The line editor moved on to a `> ` row of its own (zsh multi-line
    // editing), without a Return key Termon saw.
    prompt.output(&mut terminal, b"\r\n> ");
    assert_eq!(prompt.input(&terminal), None);
}

#[test]
fn enter_types_a_risky_line_without_running_it() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    prompt.set_history(vec![entry("git reset --hard origin/main")]);
    type_text(&mut prompt, &mut terminal, "git re");
    show(&mut prompt, &terminal);
    let menu = prompt.menu().unwrap();
    assert_eq!(menu.items[0].risk, Some("discards changes"));
    // Choose it (down, then back up to it).
    prompt.menu_key("down");
    prompt.menu_key("up");
    let MenuKey::Type(bytes) = prompt.menu_key("enter") else {
        panic!("the line is typed");
    };
    assert_eq!(bytes, b"set --hard origin/main");
    // Nothing ran: the same prompt goes on.
    prompt.output(&mut terminal, &bytes);
    assert_eq!(
        prompt.input(&terminal),
        Some(("git reset --hard origin/main".into(), String::new()))
    );
}

#[test]
fn arriving_data_moves_the_highlight_only_if_you_did_not() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    prompt.set_home("/root".into());
    // A word on screen is all there is until the files arrive.
    terminal.advance(b"nz\r\n$ ");
    type_text(&mut prompt, &mut terminal, "cat n");
    show(&mut prompt, &terminal);
    let selected = |prompt: &Prompt| {
        let menu = prompt.menu().unwrap();
        menu.items[menu.selected].label.clone()
    };
    assert_eq!(selected(&prompt), "nz");
    // Files arrive: the top item is highlighted, whatever it is now.
    prompt.fill(folder("/root/"), vec![file("na"), file("nb")]);
    show(&mut prompt, &terminal);
    assert_eq!(prompt.menu().unwrap().selected, 0);
    // After moving the highlight, it stays on that item.
    prompt.menu_key("down");
    let chosen = selected(&prompt);
    prompt.fill(folder("/root/"), vec![file("na"), file("nb"), file("n0")]);
    show(&mut prompt, &terminal);
    assert_eq!(selected(&prompt), chosen);
}

#[test]
fn fish_draws_its_own_suggestion_after_the_cursor() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    prompt.set_dialect(Dialect::Fish);
    type_text(&mut prompt, &mut terminal, "git ch");
    // Fish's autosuggestion: grey text after the cursor, cursor left before it.
    prompt.output(&mut terminal, b"\x1b[90meckout main\x1b[0m\x1b[11D");
    assert_eq!(
        prompt.input(&terminal),
        Some(("git ch".into(), String::new()))
    );
    show(&mut prompt, &terminal);
    let menu = prompt.menu().unwrap();
    assert_eq!(menu.items[0].label, "checkout");
    assert_eq!(prompt.ghost(), None, "fish shows its own");

    // Text drawn like the typed text is real: the cursor is inside a word.
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    prompt.set_dialect(Dialect::Fish);
    type_text(&mut prompt, &mut terminal, "git ch");
    prompt.output(&mut terminal, b"eckout\x1b[6D");
    assert_eq!(prompt.input(&terminal), None);

    // Bash has no such thing: grey text after the cursor is text.
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    type_text(&mut prompt, &mut terminal, "git ch");
    prompt.output(&mut terminal, b"\x1b[90meckout\x1b[0m\x1b[6D");
    assert_eq!(prompt.input(&terminal), None);
}

#[test]
fn a_new_menu_waits_to_be_revealed_then_follows_typing() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    prompt.set_history(vec![entry("make test")]);
    type_text(&mut prompt, &mut terminal, "ma");
    prompt.refresh(&terminal, true, &engine());
    let menu = prompt.menu().unwrap();
    assert!(!menu.open, "held back while typing");
    assert!(prompt.ghost().is_some(), "the hint shows at once");
    // Hidden, the list takes no keys but the hint's.
    assert_eq!(prompt.menu_key("tab"), MenuKey::Pass);
    assert_eq!(prompt.menu_key("down"), MenuKey::Pass);
    // A pause for an older input reveals nothing.
    prompt.reveal("m");
    assert!(!prompt.menu().unwrap().open);
    prompt.reveal("ma");
    assert!(prompt.menu().unwrap().open);
    // Once open, it stays open as the input changes.
    type_text(&mut prompt, &mut terminal, "k");
    prompt.refresh(&terminal, true, &engine());
    assert!(prompt.menu().unwrap().open);
}

#[test]
fn on_demand_the_menu_opens_with_ctrl_space_only() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    prompt.set_on_demand(true);
    prompt.set_history(vec![entry("make test")]);
    type_text(&mut prompt, &mut terminal, "ma");
    prompt.refresh(&terminal, true, &engine());
    prompt.reveal("ma");
    assert!(!prompt.menu().unwrap().open, "a pause doesn't open it");
    assert!(prompt.request(&terminal));
    prompt.refresh(&terminal, true, &engine());
    assert!(prompt.menu().unwrap().open);
    type_text(&mut prompt, &mut terminal, "k");
    prompt.refresh(&terminal, true, &engine());
    assert!(prompt.menu().unwrap().open, "stays open while typing");
    // Esc closes it; typing doesn't bring it back.
    prompt.menu_key("escape");
    type_text(&mut prompt, &mut terminal, "e");
    prompt.refresh(&terminal, true, &engine());
    prompt.reveal("make");
    assert!(prompt.menu().is_none_or(|m| !m.open));
}

#[test]
fn ctrl_space_brings_back_a_dismissed_menu() {
    let (mut prompt, mut terminal) = (Prompt::default(), shell());
    prompt.set_history(vec![entry("make test")]);
    type_text(&mut prompt, &mut terminal, "ma");
    show(&mut prompt, &terminal);
    assert_eq!(prompt.menu_key("escape"), MenuKey::Changed);
    prompt.refresh(&terminal, true, &engine());
    assert!(prompt.menu().is_none());
    assert!(prompt.request(&terminal));
    prompt.refresh(&terminal, true, &engine());
    assert!(prompt.menu().unwrap().open, "open at once when asked for");
    // Away from a prompt there's nothing to ask for.
    terminal.advance(b"\x1b[?2004l");
    assert!(!prompt.request(&terminal));
}
