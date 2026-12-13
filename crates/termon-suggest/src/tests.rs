//! The engine end to end: requests in, items, ghost text and needs out.

use std::collections::HashMap;

use super::*;

/// Server data for tests.
#[derive(Default)]
struct Fake(HashMap<Source, Vec<Entry>>);

impl Data for Fake {
    fn get(&self, source: &Source) -> Option<&[Entry]> {
        self.0.get(source).map(Vec::as_slice)
    }
}

impl Fake {
    fn folder(mut self, path: &str, names: &[&str]) -> Self {
        let entries = names
            .iter()
            .map(|name| match name.strip_suffix('/') {
                Some(dir) => Entry {
                    value: dir.into(),
                    description: None,
                    kind: EntryKind::Folder,
                },
                None => Entry {
                    value: (*name).into(),
                    description: None,
                    kind: EntryKind::File,
                },
            })
            .collect();
        self.0.insert(Source::Folder(path.into()), entries);
        self
    }

    fn query(mut self, query: RemoteQuery, cwd: Option<&str>, values: &[&str]) -> Self {
        self.0.insert(
            Source::Query {
                query,
                cwd: cwd.map(str::to_owned),
            },
            values.iter().map(|v| Entry::plain(*v)).collect(),
        );
        self
    }
}

struct Setup {
    engine: Engine,
    data: Fake,
    history: Vec<HistoryEntry>,
    dialect: Dialect,
    screen: String,
}

fn setup() -> Setup {
    Setup {
        engine: Engine::default(),
        data: Fake::default(),
        history: Vec::new(),
        dialect: Dialect::Bash,
        screen: String::new(),
    }
}

impl Setup {
    fn complete(&self, input: &str) -> Completion {
        self.engine.complete(&Request {
            input,
            after: "",
            dialect: self.dialect,
            cwd: Some("/srv/app"),
            home: Some("/home/me"),
            history: &self.history,
            screen: &self.screen,
            data: &self.data,
        })
    }

    fn labels(&self, input: &str) -> Vec<String> {
        self.complete(input)
            .items
            .into_iter()
            .map(|i| i.label)
            .collect()
    }
}

fn entry(command: &str, uses: u32) -> HistoryEntry {
    HistoryEntry {
        command: command.into(),
        uses,
        last_used: 0,
        this_host: true,
    }
}

fn typed(text: &str) -> Edit {
    Edit {
        erase: 0,
        text: text.into(),
    }
}

#[test]
fn subcommands_by_prefix_then_fuzzy_with_descriptions() {
    let s = setup();
    let got = s.complete("git che");
    assert_eq!(got.items[0].label, "checkout");
    assert_eq!(got.items[0].edit, typed("ckout "));
    assert_eq!(got.items[0].kind, Kind::Subcommand);
    assert_eq!(
        got.items[0].description.as_deref(),
        Some("Switch branches or restore files")
    );
    assert_eq!(got.items[1].label, "cherry-pick");
    // Fuzzy: `chpk` erases what's typed and types the whole word.
    let got = s.complete("git chpk");
    assert_eq!(got.items[0].label, "cherry-pick");
    assert!(!got.items[0].prefix);
    assert_eq!(
        got.items[0].edit,
        Edit {
            erase: 4,
            text: "cherry-pick ".into()
        }
    );
    // After a space, every subcommand.
    assert!(s.labels("git ").len() > 20);
}

#[test]
fn branches_come_from_the_server_once_fetched() {
    let mut s = setup();
    let got = s.complete("git checkout fe");
    let branches = Source::Query {
        query: RemoteQuery::GitBranches,
        cwd: Some("/srv/app".into()),
    };
    assert!(got.needs.contains(&branches));
    assert!(got.needs.contains(&Source::Folder("/srv/app/".into())));

    s.data = Fake::default()
        .query(
            RemoteQuery::GitBranches,
            Some("/srv/app"),
            &["main", "feature/login"],
        )
        .folder("/srv/app/", &["src/", "README.md"]);
    let got = s.complete("git checkout fe");
    assert_eq!(got.items[0].label, "feature/login");
    assert_eq!(got.items[0].edit, typed("ature/login "));
    assert!(!got.needs.contains(&branches));
}

#[test]
fn paths_complete_from_listings_escaped_for_the_shell() {
    let mut s = setup();
    s.data = Fake::default()
        .folder(
            "/srv/app/",
            &["my files/", "notes (old).txt", ".env", "main.rs"],
        )
        .folder("/home/me/", &["Documents/"])
        .folder("/srv/app/my files/", &["a.txt"]);
    let got = s.complete("cat my");
    assert_eq!(got.items[0].label, "my files/");
    // A folder: no space after, so the next part can follow.
    assert_eq!(got.items[0].edit, typed(" files/").with_escape("\\"));
    assert_eq!(
        s.complete("cat no").items[0].edit,
        typed("tes\\ \\(old\\).txt ")
    );
    // Hidden files only when asked for.
    assert!(!s.labels("cat m").contains(&".env".to_owned()));
    assert!(s.labels("cat .").contains(&".env".to_owned()));
    // Home, and the next level down.
    assert_eq!(s.complete("cd ~/Doc").items[0].edit, typed("uments/"));
    assert_eq!(s.complete("cat my\\ files/").items[0].edit, typed("a.txt "));
    // Inside a quote: escaped for it, closed after a file.
    assert_eq!(
        s.complete("cat \"no").items[0].edit,
        typed("tes (old).txt\" ")
    );
    // cd only offers folders.
    assert_eq!(s.labels("cd m"), ["my files/"]);
    // Nothing is listed until something is typed.
    assert!(s.complete("cat ").items.is_empty());
    assert!(s.complete("cat ").needs.is_empty());
}

trait WithEscape {
    fn with_escape(self, escape: &str) -> Self;
}

impl WithEscape for Edit {
    /// ` files/` → `\ files/`.
    fn with_escape(mut self, escape: &str) -> Self {
        self.text = format!("{escape}{}", self.text);
        self
    }
}

#[test]
fn zsh_escapes_its_own_specials() {
    let mut s = setup();
    s.dialect = Dialect::Zsh;
    s.data = Fake::default().folder("/srv/app/", &["a^b.txt"]);
    assert_eq!(s.complete("cat a").items[0].edit, typed("\\^b.txt "));
}

#[test]
fn options_and_option_values() {
    let s = setup();
    let labels = s.labels("git commit --am");
    assert_eq!(labels[0], "--amend");
    assert_eq!(s.complete("grep --color=al").items[0].edit, typed("ways "));
    assert_eq!(s.labels("journalctl -p e"), ["emerg", "err"]);
    assert!(s.labels("journalctl -p er").contains(&"err".to_owned()));
}

#[test]
fn wrappers_and_pipelines_complete_the_inner_command() {
    let mut s = setup();
    s.data = Fake::default().query(
        RemoteQuery::SystemdUnits,
        None,
        &["nginx.service", "ssh.service"],
    );
    assert_eq!(s.labels("sudo systemctl restart ng"), ["nginx.service"]);
    assert_eq!(
        s.labels("ls | sudo systemctl st"),
        ["start", "status", "stop"]
    );
}

#[test]
fn commands_from_specs_the_catalog_and_the_server() {
    let mut s = setup();
    let got = s.complete("dock");
    assert!(
        got.items
            .iter()
            .any(|i| i.label == "docker" && i.kind == Kind::Command)
    );
    let commands = Source::Query {
        query: RemoteQuery::Commands,
        cwd: None,
    };
    assert!(got.needs.contains(&commands));
    s.data = Fake::default().query(RemoteQuery::Commands, None, &["dockerd-rootless"]);
    assert!(s.labels("dock").contains(&"dockerd-rootless".to_owned()));
    // Known commands come before ones only found on the server.
    s.data = Fake::default().query(RemoteQuery::Commands, None, &["cache_check", "cat"]);
    let labels = s.labels("ca");
    let at = |name: &str| labels.iter().position(|l| l == name).unwrap();
    assert!(at("cat") < at("cache_check"), "{labels:?}");
}

#[test]
fn history_lines_first_and_as_ghost_text() {
    let mut s = setup();
    s.history = vec![entry("git status --short", 5), entry("git stash pop", 1)];
    let got = s.complete("git st");
    assert_eq!(got.items[0].label, "git status --short");
    assert_eq!(got.items[0].kind, Kind::History);
    assert_eq!(got.ghost.as_deref(), Some("atus --short"));
}

#[test]
fn words_used_before_in_the_same_place() {
    let mut s = setup();
    s.history = vec![entry("ssh deploy@web-01", 3), entry("ssh -p 2222 db", 1)];
    let got = s.complete("ssh d");
    // The whole line first, then the word.
    assert_eq!(got.items[0].label, "ssh deploy@web-01");
    let word = got
        .items
        .iter()
        .find(|i| i.label == "deploy@web-01")
        .unwrap();
    assert_eq!(word.description.as_deref(), Some("used before"));
    assert_eq!(word.edit, typed("eploy@web-01 "));
    // Typed back as written: a variable stays a variable.
    s.history = vec![
        entry("echo $PROMPT_COMMAND", 1),
        entry("cat 'my notes.txt'", 1),
    ];
    let got = s.complete("echo $P");
    let word = got
        .items
        .iter()
        .find(|i| i.label == "$PROMPT_COMMAND")
        .unwrap();
    assert_eq!(word.edit, typed("ROMPT_COMMAND "));
    let got = s.complete("cat my");
    let word = got
        .items
        .iter()
        .find(|i| i.label == "my notes.txt")
        .unwrap();
    assert_eq!(
        word.edit,
        Edit {
            erase: 2,
            text: "'my notes.txt' ".into()
        }
    );
    // Options aren't values: `-p` isn't offered after `ssh `.
    assert!(!s.labels("ssh ").contains(&"-p".to_owned()));
}

#[test]
fn ghost_text_for_the_only_completion() {
    let s = setup();
    assert_eq!(s.complete("git chec").ghost.as_deref(), Some("kout "));
    // Several possible: no guess.
    assert_eq!(s.complete("git st").ghost, None);
}

#[test]
fn screen_words_fill_in_arguments() {
    let mut s = setup();
    s.screen = "$ docker ps\nCONTAINER ID   NAMES\n3f2a9c1e   web_frontend\n".into();
    let got = s.complete("frobnicate web_f");
    assert_eq!(got.items[0].label, "web_frontend");
    assert_eq!(got.items[0].kind, Kind::Screen);
    assert_eq!(got.items[0].edit, typed("rontend"));
}

#[test]
fn custom_specs_extend_the_engine() {
    let mut specs = Specs::built_in();
    specs
        .add_json(r#"{"name": "deploy", "subcommands": [{"name": "rollback", "description": "Go back"}], "args": {"suggestions": ["staging", "production"]}}"#)
        .unwrap();
    let mut s = setup();
    s.engine = Engine::new(specs);
    assert_eq!(s.labels("deploy pro"), ["production"]);
    assert_eq!(s.labels("deploy ro"), ["rollback"]);
}

#[test]
fn a_custom_provider_is_asked_too() {
    struct Hosts;
    impl Provider for Hosts {
        fn provide(&self, scope: &Scope<'_>, out: &mut Collector<'_>) {
            if scope.line.words.first().map(String::as_str) == Some("ping") {
                out.offer(
                    &scope.context.typed,
                    Candidate {
                        label: "gateway".into(),
                        value: "gateway".into(),
                        description: None,
                        kind: Kind::Value,
                        ends_word: true,
                    },
                    true,
                );
            }
        }
    }
    let mut s = setup();
    s.engine = Engine::default().with_provider(Hosts);
    assert!(s.labels("ping ga").contains(&"gateway".to_owned()));
}

#[test]
fn nothing_for_blank_huge_or_multiline_input_and_a_bounded_list() {
    let s = setup();
    assert_eq!(s.complete(""), Completion::default());
    assert!(s.complete("   ").items.is_empty());
    assert_eq!(
        s.complete(&"x".repeat(MAX_INPUT + 1)),
        Completion::default()
    );
    assert_eq!(s.complete("a\nb"), Completion::default());
    let mut s = setup();
    let names: Vec<String> = (0..500).map(|i| format!("f{i}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    s.data = Fake::default().folder("/srv/app/", &refs);
    assert_eq!(s.complete("cat f").items.len(), MAX_ITEMS);
}

#[test]
fn values_that_could_drive_the_terminal_are_never_offered() {
    let mut s = setup();
    s.data = Fake::default().folder("/srv/app/", &["ok.txt", "bad\x1b[2J.txt"]);
    assert_eq!(s.labels("cat o"), ["ok.txt"]);
    assert!(s.labels("cat b").is_empty());
}

/// Prints how long completion takes against big listings. Run with
/// `cargo test -p termon-suggest --release -- --ignored latency --nocapture`.
#[test]
#[ignore]
fn latency() {
    let names: Vec<String> = (0..5000).map(|i| format!("file-{i:04}.log")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let commands: Vec<String> = (0..5000).map(|i| format!("tool{i}")).collect();
    let command_refs: Vec<&str> = commands.iter().map(String::as_str).collect();
    let mut s = setup();
    s.data = Fake::default().folder("/srv/app/", &refs).query(
        RemoteQuery::Commands,
        None,
        &command_refs,
    );
    s.history = (0..500)
        .map(|i| entry(&format!("git commit -m 'change {i}'"), 1))
        .collect();
    s.screen = "word ".repeat(2000);
    for input in ["to", "cat fi", "cat f12", "git commit -m ", "git ch"] {
        let start = std::time::Instant::now();
        let runs = 50;
        for _ in 0..runs {
            std::hint::black_box(s.complete(input));
        }
        println!("{input:>16}: {:?} per completion", start.elapsed() / runs);
    }
}

#[test]
fn what_was_used_here_ranks_first_and_says_so() {
    let mut s = setup();
    // By name, `checkout` comes first; after using `commit` a lot, it leads.
    assert_eq!(s.labels("git c")[0], "checkout");
    s.history = vec![
        entry("git commit -m wip", 4),
        entry("git commit --amend", 2),
    ];
    let got = s.complete("git c");
    // Whole lines first, then words.
    assert_eq!(got.items[0].label, "git commit -m wip");
    let word = got.items.iter().find(|i| !i.label.contains(' ')).unwrap();
    assert_eq!(word.label, "commit");
    assert_eq!(word.kind, Kind::Subcommand, "keeps its own kind");
    assert_eq!(word.used.map(|u| u.uses), Some(6));
    // Options too, and values by their stem (`nginx` → `nginx.service`).
    let words: Vec<String> = s
        .labels("git commit -")
        .into_iter()
        .filter(|l| !l.contains(' '))
        .collect();
    assert_eq!(words[0], "-m");
    s.history = vec![entry("systemctl restart nginx", 3)];
    s.data = Fake::default().query(
        RemoteQuery::SystemdUnits,
        None,
        &["apache2.service", "nginx.service"],
    );
    let got = s.complete("systemctl restart ");
    let word = got.items.iter().find(|i| !i.label.contains(' ')).unwrap();
    assert_eq!(word.label, "nginx.service");
}

#[test]
fn completes_before_other_words_without_a_hint_or_extra_space() {
    let s = setup();
    let complete = |input, after| {
        s.engine.complete(&Request {
            input,
            after,
            dialect: Dialect::Bash,
            cwd: None,
            home: None,
            history: &[entry("git checkout main", 1)],
            screen: "",
            data: &NoData,
        })
    };
    // `git che| main`: the word is completed, the blank after it reused.
    let got = complete("git che", " main");
    assert_eq!(got.items[0].label, "checkout");
    assert_eq!(got.items[0].edit, typed("ckout"));
    assert_eq!(got.ghost, None);
    assert!(
        got.items.iter().all(|i| i.label != "git checkout main"),
        "no whole lines"
    );
    // Inside a word: nothing.
    assert_eq!(complete("git ch", "e main"), Completion::default());
}

#[test]
fn items_say_which_letters_matched() {
    let mut s = setup();
    assert_eq!(s.complete("git chpk").items[0].matched, [0, 1, 7, 10]);
    s.history = vec![entry("git status", 1)];
    let line = &s.complete("git st").items[0];
    assert_eq!(line.label, "git status");
    assert_eq!(line.matched, (0..6).collect::<Vec<_>>());
    assert_eq!(line.used.map(|u| u.uses), Some(1));
}

#[test]
fn a_value_used_before_leads_while_typing_it() {
    let mut s = setup();
    s.history = vec![entry("systemctl status ssh --no-pager | head -3", 1)];
    s.data = Fake::default().query(
        RemoteQuery::SystemdUnits,
        None,
        &[
            "screen-cleanup.service",
            "secureboot-db.service",
            "ssh.service",
        ],
    );
    let words: Vec<String> = s
        .labels("systemctl status s")
        .into_iter()
        .filter(|l| !l.contains(' '))
        .collect();
    assert_eq!(words[0], "ssh.service", "{words:?}");
}

#[test]
fn history_lines_that_are_hard_to_undo_say_why() {
    let mut s = setup();
    s.history = vec![entry("rm -rf build", 2), entry("rm notes.txt", 1)];
    let got = s.complete("rm ");
    let line = |label: &str| got.items.iter().find(|i| i.label == label).unwrap();
    assert_eq!(line("rm -rf build").risk, Some("deletes recursively"));
    assert_eq!(line("rm notes.txt").risk, None);
}

#[test]
fn options_that_cant_be_combined_leave_the_list() {
    let mut specs = Specs::built_in();
    specs
        .add_json(
            r#"{"name": "pack", "options": [
                {"name": ["-z", "--gzip"], "exclusiveOn": ["-j", "--bzip2"]},
                {"name": ["-j", "--bzip2"]},
                {"name": "--verbose"}
            ]}"#,
        )
        .unwrap();
    let mut s = setup();
    s.engine = Engine::new(specs);
    assert_eq!(s.labels("pack --"), ["--bzip2", "--gzip", "--verbose"]);
    // Either way round: the spec says it once.
    assert_eq!(s.labels("pack --gzip --"), ["--verbose"]);
    assert_eq!(s.labels("pack -j --"), ["--verbose"]);
}

#[test]
fn an_option_used_with_equals_is_offered_that_way() {
    let mut s = setup();
    assert_eq!(s.labels("grep --col"), ["--color"]);
    s.history = vec![entry("grep --color=always x", 2)];
    let got = s.complete("grep --col");
    let option = got.items.iter().find(|i| i.kind == Kind::Option).unwrap();
    assert_eq!(option.label, "--color=");
    assert_eq!(option.edit.text, "or=", "no space: the value comes next");
}
