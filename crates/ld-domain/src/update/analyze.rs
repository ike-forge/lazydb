use crate::contents::{ContentsState, Subject};
use crate::log::Outcome;
use crate::model::Key;
use crate::overlay::{Analyze, Overlay};
use crate::panel::Panel;
use crate::plan::{Analysis, explaining};
use crate::state::State;

use super::run::submit_into_contents;
use super::{Effect, logged, refuse_read_only, statement_subject};

/// The posture answers before the modal: a read-only connection is never asked
/// whether to run a write.
pub(super) fn open_analyze(state: &mut State) {
    if state.focus() != Panel::Contents {
        return;
    }
    let ContentsState::Loaded {
        subject: Subject::Plan(sql, _),
        ..
    } = state.contents.state()
    else {
        return;
    };
    ask(state, sql.clone());
}

/// `a` on a plan, and `r` on an analyzed one.
pub(super) fn ask(state: &mut State, sql: String) {
    let Some(stmt) = explaining(state.engine(), &sql, Analysis::Analyzed) else {
        return;
    };

    if stmt.mutates() && !state.posture().permits_mutation() {
        logged(
            state,
            statement_subject(&stmt),
            Outcome::Rejected {
                reason: "the connection is read-only".to_owned(),
            },
        );
        refuse_read_only(state, "analyzing a statement that changes anything");
        return;
    }

    state.overlay = Some(Overlay::Analyze(Analyze {
        sql,
        writes: stmt.mutates(),
    }));
    state.mark_dirty();
}

/// `q` included: the question must be answered, not pressed past.
pub(super) fn analyze_key(state: &mut State, key: Key) -> Vec<Effect> {
    state.mark_dirty();

    match key {
        Key::Char('y') => {
            let Some(Overlay::Analyze(Analyze { sql, .. })) = state.overlay.take() else {
                return Vec::new();
            };
            let Some(stmt) = explaining(state.engine(), &sql, Analysis::Analyzed) else {
                return Vec::new();
            };
            submit_into_contents(state, Subject::Plan(sql, Analysis::Analyzed), stmt)
        }
        Key::Char('n') | Key::Escape => {
            state.overlay = None;
            Vec::new()
        }
        _ => Vec::new(),
    }
}
