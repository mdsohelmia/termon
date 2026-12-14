//! Claude's model and effort menus: the user's last choice, carried to
//! each new session, and shown before a session has said what it offers.

use termon_agent::{OptionKind, SessionOption};

/// The user's last model and effort choice (adapter values), from Settings.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Preferred<'a> {
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
}

impl Preferred<'_> {
    fn of(&self, kind: OptionKind) -> Option<&str> {
        match kind {
            OptionKind::Model => self.model,
            OptionKind::Effort => self.effort,
        }
    }
}

/// The change to ask for next so the session matches `preferred`, as
/// `(option id, value)`. The model goes first: its efforts can differ, so
/// the effort waits for the options that follow. Each kind is looked at
/// once per session (`done`), so a refused or later-changed value isn't
/// asked again; a value the session doesn't offer is skipped.
pub(crate) fn next_change(
    options: &[SessionOption],
    preferred: Preferred<'_>,
    done: &mut Vec<OptionKind>,
) -> Option<(String, String)> {
    for kind in [OptionKind::Model, OptionKind::Effort] {
        if done.contains(&kind) {
            continue;
        }
        let (Some(want), Some(option)) =
            (preferred.of(kind), options.iter().find(|o| o.kind == kind))
        else {
            continue;
        };
        done.push(kind);
        if option.current != want && option.choices.iter().any(|c| c.value == want) {
            return Some((option.id.clone(), want.to_owned()));
        }
    }
    None
}

/// What the toolbar shows: the session's own options, or, before it has
/// any, the last ones seen (`known`) with the user's choice as current.
pub(crate) fn shown(
    session: &[SessionOption],
    known: &[SessionOption],
    preferred: Preferred<'_>,
) -> Vec<SessionOption> {
    if !session.is_empty() {
        return session.to_vec();
    }
    known
        .iter()
        .cloned()
        .map(|mut option| {
            if let Some(want) = preferred.of(option.kind)
                && option.choices.iter().any(|c| c.value == want)
            {
                want.clone_into(&mut option.current);
            }
            option
        })
        .collect()
}

/// The toolbar button's text for `option`: the current choice's short
/// name, with what "Default" stands for.
pub(crate) fn button_label(option: &SessionOption) -> String {
    let Some(choice) = option.choices.iter().find(|c| c.value == option.current) else {
        return option.current.clone();
    };
    let name = short_label(&choice.name);
    if !name.eq_ignore_ascii_case("default") {
        return name;
    }
    let stands_for = choice
        .description
        .as_deref()
        .and_then(|about| about.split(" · ").next())
        .map(str::trim)
        .filter(|first| !first.is_empty() && !first.eq_ignore_ascii_case(&name));
    match (stands_for, option.kind) {
        (Some(first), _) => format!("{name} ({first})"),
        (None, OptionKind::Effort) => format!("{name} effort"),
        (None, OptionKind::Model) => format!("{name} model"),
    }
}

/// "Default (recommended)" → "Default".
pub(crate) fn short_label(name: &str) -> String {
    match name.split_once(" (") {
        Some((short, _)) if !short.is_empty() => short.to_owned(),
        _ => name.to_owned(),
    }
}

/// At most this many choices per menu are kept in Settings.
const MAX_KEPT_CHOICES: usize = 64;

/// `options` as Settings keeps them, to show at the next start.
pub(crate) fn to_saved(options: &[SessionOption]) -> termon_settings::LastOptions {
    let keep = |kind: OptionKind| {
        options
            .iter()
            .find(|o| o.kind == kind)
            .map(|o| termon_settings::LastOption {
                id: o.id.clone(),
                name: o.name.clone(),
                current: o.current.clone(),
                choices: o
                    .choices
                    .iter()
                    .take(MAX_KEPT_CHOICES)
                    .map(|c| termon_settings::LastChoice {
                        value: c.value.clone(),
                        name: c.name.clone(),
                        description: c.description.clone(),
                    })
                    .collect(),
            })
    };
    termon_settings::LastOptions {
        model: keep(OptionKind::Model),
        effort: keep(OptionKind::Effort),
    }
}

/// The options Settings kept, as the toolbar shows them.
pub(crate) fn from_saved(saved: &termon_settings::LastOptions) -> Vec<SessionOption> {
    [
        (OptionKind::Model, &saved.model),
        (OptionKind::Effort, &saved.effort),
    ]
    .into_iter()
    .filter_map(|(kind, kept)| {
        let kept = kept.as_ref().filter(|k| !k.choices.is_empty())?;
        Some(SessionOption {
            id: kept.id.clone(),
            name: kept.name.clone(),
            kind,
            current: kept.current.clone(),
            choices: kept
                .choices
                .iter()
                .map(|c| termon_agent::Choice {
                    value: c.value.clone(),
                    name: c.name.clone(),
                    description: c.description.clone(),
                })
                .collect(),
        })
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use termon_agent::Choice;

    fn described(kind: OptionKind, choices: &[(&str, &str, Option<&str>)]) -> SessionOption {
        SessionOption {
            id: "x".into(),
            name: "x".into(),
            kind,
            current: choices[0].0.into(),
            choices: choices
                .iter()
                .map(|(value, name, about)| Choice {
                    value: (*value).into(),
                    name: (*name).into(),
                    description: about.map(Into::into),
                })
                .collect(),
        }
    }

    #[test]
    fn a_default_says_what_it_stands_for() {
        let model = described(
            OptionKind::Model,
            &[("default", "Default (recommended)", Some("Opus"))],
        );
        assert_eq!(button_label(&model), "Default (Opus)");
        let named = described(
            OptionKind::Model,
            &[(
                "opus",
                "Opus 5.5",
                Some("Opus 5.5 · Best for everyday · $4/$20"),
            )],
        );
        assert_eq!(button_label(&named), "Opus 5.5");
        let effort = described(OptionKind::Effort, &[("default", "Default", None)]);
        assert_eq!(button_label(&effort), "Default effort");
        let high = described(OptionKind::Effort, &[("high", "High", None)]);
        assert_eq!(button_label(&high), "High");
        let mut gone = high.clone();
        gone.current = "turbo".into();
        assert_eq!(button_label(&gone), "turbo");
    }

    #[test]
    fn options_kept_in_settings_come_back_the_same() {
        let options = vec![
            described(
                OptionKind::Model,
                &[
                    ("default", "Default", Some("Opus")),
                    ("sonnet", "Sonnet", None),
                ],
            ),
            described(OptionKind::Effort, &[("high", "High", None)]),
        ];
        let saved = to_saved(&options);
        assert!(saved.model.is_some() && saved.effort.is_some());
        assert_eq!(from_saved(&saved), options);
        assert!(from_saved(&termon_settings::LastOptions::default()).is_empty());
    }

    fn option(kind: OptionKind, current: &str, values: &[&str]) -> SessionOption {
        let id = match kind {
            OptionKind::Model => "model",
            OptionKind::Effort => "effort",
        };
        SessionOption {
            id: id.into(),
            name: id.into(),
            kind,
            current: current.into(),
            choices: values
                .iter()
                .map(|v| Choice {
                    value: (*v).into(),
                    name: v.to_uppercase(),
                    description: None,
                })
                .collect(),
        }
    }

    fn session(model: &str, effort: &str) -> Vec<SessionOption> {
        vec![
            option(OptionKind::Model, model, &["opus", "sonnet"]),
            option(OptionKind::Effort, effort, &["low", "high"]),
        ]
    }

    fn change(id: &str, value: &str) -> Option<(String, String)> {
        Some((id.into(), value.into()))
    }

    #[test]
    fn the_model_goes_first_then_the_effort() {
        let preferred = Preferred {
            model: Some("sonnet"),
            effort: Some("low"),
        };
        let mut done = Vec::new();
        assert_eq!(
            next_change(&session("opus", "high"), preferred, &mut done),
            change("model", "sonnet")
        );
        // The effort waits for the options the model change sends back.
        assert_eq!(
            next_change(&session("sonnet", "high"), preferred, &mut done),
            change("effort", "low")
        );
        assert_eq!(
            next_change(&session("sonnet", "low"), preferred, &mut done),
            None
        );
    }

    #[test]
    fn each_kind_is_asked_once_per_session() {
        let preferred = Preferred {
            model: Some("sonnet"),
            effort: None,
        };
        let mut done = Vec::new();
        assert!(next_change(&session("opus", "high"), preferred, &mut done).is_some());
        // Refused, or changed back by the user: not asked again.
        assert_eq!(
            next_change(&session("opus", "high"), preferred, &mut done),
            None
        );
    }

    #[test]
    fn nothing_changes_without_a_choice_or_when_it_matches_or_isnt_offered() {
        let mut done = Vec::new();
        assert_eq!(
            next_change(&session("opus", "high"), Preferred::default(), &mut done),
            None
        );
        let mut done = Vec::new();
        let matching = Preferred {
            model: Some("opus"),
            effort: Some("high"),
        };
        assert_eq!(
            next_change(&session("opus", "high"), matching, &mut done),
            None
        );
        let mut done = Vec::new();
        let gone = Preferred {
            model: Some("haiku-9"),
            effort: Some("low"),
        };
        // An unknown model is skipped; the effort still applies.
        assert_eq!(
            next_change(&session("opus", "high"), gone, &mut done),
            change("effort", "low")
        );
    }

    #[test]
    fn a_kind_the_user_picked_this_session_is_left_alone() {
        let preferred = Preferred {
            model: Some("sonnet"),
            effort: None,
        };
        let mut done = vec![OptionKind::Model];
        assert_eq!(
            next_change(&session("opus", "high"), preferred, &mut done),
            None
        );
    }

    #[test]
    fn before_a_session_the_last_known_options_show_the_choice() {
        let known = session("opus", "high");
        let preferred = Preferred {
            model: Some("sonnet"),
            effort: Some("gone"),
        };
        let shown = shown(&[], &known, preferred);
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[0].current, "sonnet");
        // A choice no longer offered shows what was last current.
        assert_eq!(shown[1].current, "high");
        // A session's own options win.
        let own = session("opus", "low");
        assert_eq!(shown_currents(&own, &known, preferred), ["opus", "low"]);
        assert!(super::shown(&[], &[], preferred).is_empty());
    }

    fn shown_currents(
        session: &[SessionOption],
        known: &[SessionOption],
        preferred: Preferred<'_>,
    ) -> Vec<String> {
        shown(session, known, preferred)
            .into_iter()
            .map(|o| o.current)
            .collect()
    }
}
