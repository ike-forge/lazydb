//! A plan being analyzed: the estimate stays on screen while the statement
//! runs, with how long it has run and what it waits on.

use crate::clock::Stamp;
use crate::model::DbError;
use crate::plan::Wait;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    started: Stamp,
    wait: Option<Wait>,
    /// When the last question went out; once a second is plenty.
    asked: Option<Stamp>,
    answering: bool,
    /// The first failed question ends them: the next would fail alike.
    blind: bool,
}

impl Running {
    pub(super) const fn new(started: Stamp) -> Self {
        Self {
            started,
            wait: None,
            asked: None,
            answering: false,
            blind: false,
        }
    }

    #[must_use]
    pub const fn seconds(&self, now: Stamp) -> u64 {
        now.unix().saturating_sub(self.started.unix())
    }

    #[must_use]
    pub const fn wait(&self) -> Option<&Wait> {
        self.wait.as_ref()
    }

    /// Whether to ask now; asking marks it asked.
    pub(super) fn ask(&mut self, now: Stamp) -> bool {
        let due = !self.answering && !self.blind && self.asked.is_none_or(|asked| asked < now);
        if due {
            self.asked = Some(now);
            self.answering = true;
        }
        due
    }

    pub(super) fn answered(&mut self, wait: Result<Option<Wait>, DbError>) {
        self.answering = false;
        self.blind = wait.is_err();
        self.wait = wait.ok().flatten();
    }
}

/// `12s`, `3m 05s`, `1h 02m`.
#[must_use]
pub fn elapsed(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        3600.. => format!("{}h {:02}m", seconds / 3600, seconds % 3600 / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_once_a_second_and_never_twice_at_once() {
        let mut running = Running::new(Stamp::from_unix(10));

        assert!(running.ask(Stamp::from_unix(10)));
        assert!(!running.ask(Stamp::from_unix(11)), "still answering");
        running.answered(Ok(None));
        assert!(!running.ask(Stamp::from_unix(10)), "asked this second");
        assert!(running.ask(Stamp::from_unix(11)));
    }

    #[test]
    fn a_failed_question_ends_the_questions() {
        let mut running = Running::new(Stamp::from_unix(10));
        running.ask(Stamp::from_unix(10));

        running.answered(Err(DbError::Timeout));

        assert!(!running.ask(Stamp::from_unix(20)));
    }

    #[test]
    fn elapsed_reads_in_the_largest_two_units() {
        assert_eq!(elapsed(12), "12s");
        assert_eq!(elapsed(185), "3m 05s");
        assert_eq!(elapsed(3720), "1h 02m");
    }
}
