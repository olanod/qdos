//! What the log says of the microphone: a line as it opens, and one as it closes, each with why. Never what is heard,
//! nor what field it is for.
//!
//! For the log it opens as the process that hears is asked to open it, and closes once that says so, or is let go of:
//! it may be open for less long than the log says, but not for longer. If that closes it by itself, the line comes only
//! with the reason, after the last text: when it closed is told by how long it was open. As the shell ends the line may
//! be missing: the system's line that it ended stands for it.

use std::time::Instant;

use speech::Language;

use crate::voice::tag;

#[derive(Default)]
pub(crate) struct MicLog {
    /// Of each dictation whose microphone the log has not said to be closed.
    open: Vec<Open>,
    #[cfg(test)]
    pub said: Vec<String>,
}

struct Open {
    id: u32,
    since: Instant,
    /// Why the shell has it close, if it does.
    why: Option<&'static str>,
    /// When it closed by itself: why is still to come.
    closed: Option<Instant>,
}

impl MicLog {
    /// That of the dictation `id` opens at `now`, for a field on this `panel`.
    pub fn opens(&mut self, id: u32, panel: Option<usize>, language: Language, why: &str, now: Instant) {
        self.open.push(Open { id, since: now, why: None, closed: None });
        let panel = panel.map_or(String::new(), |panel| format!(" for panel {}", panel + 1));
        self.say(format!("Microphone: opens{panel}, in {}: {why}", tag(language)));
    }

    /// The shell has it close. The first `why` holds.
    pub fn is_to_close(&mut self, id: u32, why: &'static str) {
        let Some(open) = self.open.iter_mut().find(|open| open.id == id) else { return };
        open.why.get_or_insert(why);
        // The shell may not hear any more why it did so by itself.
        if let Some(at) = open.closed {
            self.closed(id, why, at);
        }
    }

    /// It is closed by `now`. If the shell didn't have it close, why is to come.
    pub fn is_closed(&mut self, id: u32, now: Instant) {
        match self.open.iter_mut().find(|open| open.id == id) {
            Some(open @ Open { why: None, .. }) => _ = open.closed.get_or_insert(now),
            Some(&mut Open { why: Some(why), .. }) => self.closed(id, why, now),
            None => {}
        }
    }

    /// The dictation `id` is over by `now`: as the shell had it, or else `why`.
    pub fn is_over(&mut self, id: u32, why: &str, now: Instant) {
        let asked = self.open.iter().find(|open| open.id == id).and_then(|open| open.why);
        self.closed(id, asked.unwrap_or(why), now);
    }

    /// The process that hears is let go of by `now`, and why, whatever the shell had it close for: this is what did.
    pub fn is_let_go(&mut self, why: &str, now: Instant) {
        while let Some(&Open { id, .. }) = self.open.first() {
            self.closed(id, why, now);
        }
    }

    /// The same, as it hangs or does what it is not to. One that it said to be closed may have been open until now.
    pub fn hangs(&mut self, now: Instant) {
        if self.open.is_empty() {
            self.say("Microphone: may have been open unasked: what hears is ended".into());
        }
        self.open.iter_mut().for_each(|open| open.closed = None);
        self.is_let_go("what hears hangs, and is ended", now);
    }

    fn closed(&mut self, id: u32, why: &str, now: Instant) {
        let Some(at) = self.open.iter().position(|open| open.id == id) else { return };
        let Open { since, closed, .. } = self.open.remove(at);
        let open = closed.unwrap_or(now).saturating_duration_since(since).as_secs_f64();
        self.say(format!("Microphone: closed after {open:.1} s: {why}"));
    }

    fn say(&mut self, line: String) {
        eprintln!("{line}");
        #[cfg(test)]
        self.said.push(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Each has one line as it opens and one as it closes, and is taken to be open until what hears says that it isn't,
    /// also as the next opens meanwhile. How long is up to when it closed, though why comes later, or never; but what
    /// one says that then hangs doesn't count.
    #[test]
    fn each_microphone_opens_and_closes_in_the_log_once() {
        let (mut log, start) = (MicLog::default(), Instant::now());
        let at = |s: f32| start + Duration::from_secs_f32(s);
        log.opens(1, Some(0), Language::ENGLISH, "a field is picked", at(0.0));
        log.is_to_close(1, "it is muted");
        log.is_to_close(1, "the field is left");
        log.opens(2, None, Language::SPANISH, "it is unmuted", at(1.0));
        log.is_closed(1, at(1.5));
        log.is_over(1, "", at(2.0));
        log.is_closed(2, at(3.0));
        log.is_over(2, "No microphone", at(9.0));
        log.opens(3, None, Language::ENGLISH, "a field is picked", at(10.0));
        log.is_closed(3, at(11.0));
        log.is_to_close(3, "the field is left");
        log.opens(4, None, Language::ENGLISH, "a field is picked", at(12.0));
        log.hangs(at(14.0));
        log.hangs(at(15.0));
        log.opens(5, None, Language::ENGLISH, "a field is picked", at(16.0));
        log.is_closed(5, at(17.0));
        log.hangs(at(19.0));
        let said = [
            "opens for panel 1, in EN: a field is picked",
            "opens, in ES: it is unmuted",
            "closed after 1.5 s: it is muted",
            "closed after 2.0 s: No microphone",
            "opens, in EN: a field is picked",
            "closed after 1.0 s: the field is left",
            "opens, in EN: a field is picked",
            "closed after 2.0 s: what hears hangs, and is ended",
            "may have been open unasked: what hears is ended",
            "opens, in EN: a field is picked",
            "closed after 3.0 s: what hears hangs, and is ended",
        ];
        assert_eq!(log.said, said.map(|line| format!("Microphone: {line}")));
    }
}
