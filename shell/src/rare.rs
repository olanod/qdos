//! A line of the log that an app can cause as often as it likes: the newest, at most every few seconds.
//! The system reads the shell's log slowly, so many lines would fill the pipe to it, and whoever writes the
//! next would have to wait: the thread of the frames too.

use std::{
    sync::mpsc::{Receiver, RecvError, RecvTimeoutError},
    time::{Duration, Instant},
};

/// How long after a line the next is written at the earliest.
const APART: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Rare {
    next: Option<String>,
    last: Option<String>,
    at: Option<Instant>,
}

impl Rare {
    /// This `line` is to be written in place of one that still waits, unless it was the last one written.
    /// With none, nothing waits, and the last one counts as new if it comes again.
    pub fn says(&mut self, line: Option<String>) {
        if line.is_none() {
            self.last = None;
        }
        self.next = line.filter(|line| self.last.as_ref() != Some(line));
    }

    /// The same with what happened rather than stays: it is written also if it was the last one, and what stays
    /// counts as new after it.
    pub fn happened(&mut self, line: String) {
        (self.next, self.last) = (Some(line), None);
    }

    /// How long after `now` there is a line to write, if one waits.
    pub fn after(&self, now: Instant) -> Option<Duration> {
        self.next.as_ref().map(|_| self.at.map_or(Duration::ZERO, |at| (at + APART).saturating_duration_since(now)))
    }

    /// The line to write `now`, if it is time.
    pub fn due(&mut self, now: Instant) -> Option<String> {
        self.after(now).filter(Duration::is_zero)?;
        (self.at, self.last) = (Some(now), self.next.take());
        self.last.clone()
    }
}

/// What a thread that writes such lines is `asked` next, or none if nothing came until one is to be written,
/// `after` so long. Fails once nothing can ask it.
pub fn next<T>(asked: &Receiver<T>, after: Option<Duration>) -> Result<Option<T>, RecvError> {
    let Some(after) = after else { return asked.recv().map(Some) };
    match asked.recv_timeout(after) {
        Ok(one) => Ok(Some(one)),
        Err(RecvTimeoutError::Timeout) => Ok(None),
        Err(RecvTimeoutError::Disconnected) => Err(RecvError),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is written in so many seconds, in which `says` has a line, or none, 20 times a second.
    fn written(rare: &mut Rare, seconds: u32, says: impl Fn(u32) -> Option<String>) -> Vec<String> {
        let begun = Instant::now();
        let at = (0..20 * seconds).map(|nth| (nth, begun + nth * Duration::from_millis(50)));
        at.filter_map(|(nth, now)| {
            rare.says(says(nth));
            rare.due(now)
        })
        .collect()
    }

    /// However often the line changes, few are written.
    #[test]
    fn few_lines_are_written() {
        for says in [
            |nth: u32| Some(format!("{nth}")),
            |nth| Some(format!("{}", nth % 2)),
            |nth| (nth % 2 == 0).then(String::new),
        ] {
            assert!((11..=12).contains(&written(&mut Rare::default(), 60, says).len()));
        }
    }

    /// One that stays is written once, and the newest is, though it has to wait.
    #[test]
    fn the_newest_is_written_once() {
        let mut rare = Rare::default();
        let lines = written(&mut rare, 60, |nth| Some(if nth < 30 { format!("{nth}") } else { "stays".into() }));
        assert_eq!(lines, ["0", "stays"]);
        assert!(rare.after(Instant::now()).is_none());
        rare.happened("stays".into());
        assert_eq!(rare.due(Instant::now() + Duration::from_secs(90)).unwrap(), "stays");
        // What happened between is not hidden, though it was too soon to be written.
        let now = Instant::now() + Duration::from_secs(91);
        rare.happened("happened".into());
        assert_eq!(rare.due(now), None);
        rare.says(Some("stays".into()));
        assert_eq!(rare.due(now + APART).unwrap(), "stays");
        rare.says(Some("stays".into()));
        assert_eq!(rare.due(now + 2 * APART), None);
        // It is news again once it was gone.
        rare.says(None);
        rare.says(Some("stays".into()));
        assert_eq!(rare.due(Instant::now() + Duration::from_secs(110)).unwrap(), "stays");
    }
}
