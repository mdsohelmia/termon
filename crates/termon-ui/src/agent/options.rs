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

#[cfg(test)]
mod tests {
    use super::*;
    use termon_agent::Choice;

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
