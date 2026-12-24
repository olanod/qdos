//! What the shell asks, and what it is answered.

use std::{
    io, mem,
    os::fd::{AsFd, BorrowedFd},
    path::PathBuf,
    time::{Duration, Instant},
};

use conduits::{Error, TrySend};
use speech::{FromVoice, Heard, LEVEL_EVERY, LISTEN_MAX, Language, Line, NoText, ToVoice, VoiceEnd, WORDS_EVERY};

use crate::{PIECE, engine::Engine, pause::Pause, samples};

/// How many asks are done in a row, at most, so that the sound never waits for long.
const ASKS: usize = 8;

/// Before the limit no words are begun for so long, so that it is kept by the clock too: on
/// the board those of 20 s take 1.5 s.
const LAST: Duration = Duration::from_secs(2);

pub struct Conversation {
    shell: VoiceEnd,
    /// Remembers sound only while there is a `listen`.
    engine: Engine,
    listen: Option<Listen>,
    /// An ask found while the model was at work.
    next: Option<ToVoice>,
}

/// The `Listen` that runs.
struct Listen {
    id: u32,
    language: Language,
    pause: Pause,
    /// Samples so far, and how many there have to be for the next words.
    samples: usize,
    words_at: usize,
    /// The power of the samples since the last level, and how many they are.
    level: (f32, usize),
    /// The sound that the model still has to hear, as it loads.
    waiting: Vec<f32>,
    /// The shell wants no more than what was said until now.
    finish: bool,
    /// It has heard its end, and only its text is still to come.
    over: bool,
}

impl Conversation {
    /// With the models in `folder`, each in one named after it.
    pub fn new(shell: VoiceEnd, folder: PathBuf) -> Self {
        Self { shell, engine: Engine::new(folder), listen: None, next: None }
    }

    /// Frees the model's memory if nothing was listened to for two minutes; else gives how
    /// long that still takes, and `None` with no model in memory.
    pub fn rest(&mut self) -> Option<Duration> {
        self.engine.rest()
    }

    /// The id of the `Listen` that hears: while there is one the microphone is to be open.
    pub fn listens(&self) -> Option<u32> {
        self.listen.as_ref().filter(|listen| !listen.over).map(|listen| listen.id)
    }

    /// Does what the shell asked since the last call, and begins to load the model that it
    /// takes. An error is the end of the conversation, as it is from the
    /// calls below: [`Error::Closed`] as the shell went. Nothing is listened to after one.
    pub fn asked(&mut self) -> Result<(), Error> {
        let done = self.answer();
        self.unless_failed(done)
    }

    /// There is no microphone, or it is gone.
    pub fn no_microphone(&mut self) -> Result<(), Error> {
        self.end(Err(NoText::NoMicrophone))
    }

    /// Takes the next `sound` from the microphone, 16 000 samples a second from −1 to 1,
    /// and answers what there is to answer. A `sound` shorter than [`PIECE`] is all there was
    /// up to now, and a longer one is not to be.
    pub fn heard(&mut self, sound: &[f32]) -> Result<(), Error> {
        let done = self.hear(sound);
        self.unless_failed(done)
    }

    /// Writes the text of a `Listen` that heard its end, if there is one, which can take
    /// seconds, more if the model still loads. The microphone is to be closed before, as the
    /// shell is told first that it is.
    pub fn written(&mut self) -> Result<(), Error> {
        let done = self.write();
        self.unless_failed(done)
    }

    fn answer(&mut self) -> Result<(), Error> {
        for _ in 0..ASKS {
            let ask = match self.next.take() {
                Some(ask) => Some(ask),
                None => received(&self.shell)?,
            };
            match ask {
                Some(ToVoice::Listen { id, language }) => {
                    self.end(Err(NoText::Cancelled))?;
                    self.listen = Some(Listen::new(id, language));
                }
                Some(ToVoice::Finish { id }) => {
                    if let Some(listen) = self.listen.as_mut().filter(|listen| listen.id == id) {
                        listen.finish = true;
                    }
                }
                Some(ToVoice::Cancel { id }) if self.listen.as_ref().is_some_and(|listen| listen.id == id) => {
                    self.end(Err(NoText::Cancelled))?;
                }
                // It ended already.
                Some(ToVoice::Cancel { .. }) => {}
                None => break,
            }
        }
        if let Some(listen) = &self.listen
            && listen.samples == 0
            && let Err(error) = self.engine.load(listen.language)
        {
            return self.no_model(&error);
        }
        Ok(())
    }

    fn hear(&mut self, sound: &[f32]) -> Result<(), Error> {
        let Some(listen) = self.listen.as_mut().filter(|listen| !listen.over) else { return Ok(()) };
        let left = samples(LISTEN_MAX) - listen.samples;
        let sound = sound.get(..left).unwrap_or(sound);
        listen.samples += sound.len();
        listen.pause.heard(sound);
        listen.waiting.extend(sound);
        if let Some(level) = listen.level(sound) {
            send(&self.shell, listen.id, Heard::Level(level))?;
        }
        let finished = listen.finish && sound.len() < PIECE;
        listen.over = finished || listen.samples == samples(LISTEN_MAX) || listen.pause.over();
        let model = match self.engine.model(false) {
            Ok(Some(model)) => model,
            Ok(None) => return Ok(()),
            Err(error) => return self.no_model(&error),
        };
        model.push(&mem::take(&mut listen.waiting));
        // Only while someone speaks: words begun in the quiet could still be written as the pause
        // is over, and would hold up the text.
        let last = listen.finish || listen.samples > samples(LISTEN_MAX) - samples(LAST);
        if listen.pause.speaks() && listen.samples >= listen.words_at && !last {
            let from = Instant::now();
            let words = model.words(stops(&self.shell, listen, &mut self.next));
            // At most half of the time goes into them, so that the sound never falls behind.
            listen.words_at = listen.samples + samples(WORDS_EVERY.max(2 * from.elapsed()));
            if let Some(words) = words.as_deref().and_then(Line::new) {
                send(&self.shell, listen.id, Heard::Words(words))?;
            }
            return self.answer();
        }
        Ok(())
    }

    fn write(&mut self) -> Result<(), Error> {
        let Some(listen) = self.listen.as_mut().filter(|listen| listen.over) else { return Ok(()) };
        if !listen.pause.spoke() {
            return self.end(Err(NoText::NothingHeard));
        }
        send(&self.shell, listen.id, Heard::Closed)?;
        let model = match self.engine.model(true) {
            Ok(Some(model)) => model,
            Ok(None) => return self.end(Err(NoText::NoModel)),
            Err(error) => return self.no_model(&error),
        };
        model.push(&mem::take(&mut listen.waiting));
        let Some(text) = model.text(stops(&self.shell, listen, &mut self.next)) else { return self.answer() };
        // The limit may have cut the last word, which is better left out than wrong.
        let text = match text.trim_end().rsplit_once(' ') {
            Some((whole, _)) if listen.samples == samples(LISTEN_MAX) && listen.pause.speaks() => whole,
            _ => &text,
        };
        self.end(Line::new(text).ok_or(NoText::NothingHeard))
    }

    fn no_model(&mut self, error: &io::Error) -> Result<(), Error> {
        eprintln!("voice: {error}");
        self.end(Err(NoText::NoModel))
    }

    /// Ends the `Listen` that runs, if any, with its last answer.
    fn end(&mut self, text: Result<Line, NoText>) -> Result<(), Error> {
        self.stop().map_or(Ok(()), |listen| send(&self.shell, listen.id, Heard::Ended(text)))
    }

    /// Forgets the `Listen` that runs, and what was heard for it. That the text and the load of
    /// a model forget too is a second line.
    fn stop(&mut self) -> Option<Listen> {
        self.engine.forget();
        self.listen.take()
    }

    /// So that no caller keeps the microphone open by an error that it overlooked.
    fn unless_failed(&mut self, done: Result<(), Error>) -> Result<(), Error> {
        if done.is_err() {
            self.stop();
        }
        done
    }
}

impl AsFd for Conversation {
    /// The conduit to the shell, which is readable once it asks.
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.shell.as_fd()
    }
}

impl Listen {
    fn new(id: u32, language: Language) -> Self {
        let (pause, level, waiting) = (Pause::new(), (0.0, 0), Vec::new());
        Self { id, language, pause, samples: 0, words_at: 0, level, waiting, finish: false, over: false }
    }

    /// How loud it was since the last level, if that is due: 0 is −60 dB or less, and 255
    /// the loudest there can be.
    fn level(&mut self, sound: &[f32]) -> Option<u8> {
        self.level.0 += sound.iter().map(|sample| sample * sample).sum::<f32>();
        self.level.1 += sound.len();
        if self.level.1 < samples(LEVEL_EVERY) {
            return None;
        }
        let (power, heard) = mem::take(&mut self.level);
        // The cast keeps to 0..=255.
        Some((((power / heard as f32).log10() * 10.0 + 60.0) / 60.0 * 255.0) as u8)
    }
}

/// Whether the shell asks for something that ends `listen`, or what is written of it so far: that
/// is `next` then.
fn stops(shell: &VoiceEnd, listen: &Listen, next: &mut Option<ToVoice>) -> impl FnMut() -> bool {
    let (id, over) = (listen.id, listen.over);
    move || match received(shell) {
        Ok(Some(ToVoice::Cancel { id: other })) if other != id => false,
        Ok(Some(ToVoice::Finish { id: other })) if other != id || over => false,
        Ok(ask) => {
            *next = ask;
            next.is_some()
        }
        // `answer` meets it again.
        Err(_) => true,
    }
}

/// The shell's next ask, if there is one. What is none is passed over: the call after this
/// one finds the next.
fn received(shell: &VoiceEnd) -> Result<Option<ToVoice>, Error> {
    match shell.try_recv() {
        Err(error @ (Error::Closed | Error::Io(_))) => Err(error),
        Err(error) => {
            eprintln!("voice: from the shell: {error}");
            Ok(None)
        }
        ask => ask,
    }
}

/// The socket has room for the answers to a `Listen`: with it full, the shell has long
/// stopped reading.
fn send(shell: &VoiceEnd, id: u32, heard: Heard) -> Result<(), Error> {
    match shell.try_send(&FromVoice { id, heard })? {
        TrySend::Sent => Ok(()),
        TrySend::Full => Err(Error::Io(io::ErrorKind::WouldBlock.into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RATE, fake};
    use speech::ShellEnd;
    use std::{fs, path::Path};
    use tempfile::TempDir;

    /// A conversation, the shell's end of it, and where its model is.
    struct Test {
        conversation: Conversation,
        shell: ShellEnd,
        folder: TempDir,
    }

    impl Test {
        /// The model says `pieces`, over and over if `endless`.
        fn new(pieces: &[&str], endless: bool) -> Self {
            let (shell, voice) = ShellEnd::pair().unwrap();
            let folder = tempfile::tempdir().unwrap();
            let engine = Engine::with(folder.path(), fake::model(folder.path(), pieces, endless));
            let conversation = Conversation { shell: voice, engine, listen: None, next: None };
            Self { conversation, shell, folder }
        }

        fn ask(&mut self, id: u32) {
            self.shell.send(&ToVoice::Listen { id, language: Language::ENGLISH }).unwrap();
            self.conversation.asked().unwrap();
        }

        /// Asks, and has the model there before the first sound.
        fn listen(&mut self, id: u32) {
            self.ask(id);
            self.conversation.engine.model(true).unwrap();
        }

        /// Hears `sound` in pieces of 50 ms, for as long as it listens, and writes the text.
        fn hear(&mut self, sound: &[f32]) {
            for piece in sound.chunks(RATE / 20) {
                self.conversation.heard(piece).unwrap();
                self.conversation.written().unwrap();
            }
        }

        /// What came to the shell since the last call, without the levels and the microphone's end.
        fn answers(&self) -> Vec<(u32, Heard)> {
            let all = std::iter::from_fn(|| self.shell.try_recv().unwrap()).map(|answer| (answer.id, answer.heard));
            all.filter(|(_, heard)| !matches!(heard, Heard::Level(_) | Heard::Closed)).collect()
        }
    }

    fn line(text: &str) -> Line {
        Line::new(text).unwrap()
    }

    #[test]
    fn a_sentence_comes_as_words_and_after_the_pause_as_text() {
        let mut test = Test::new(&["▁hello", "▁world"], false);
        assert_eq!(test.conversation.listens(), None);
        test.listen(7);
        assert_eq!(test.conversation.listens(), Some(7));
        test.hear(&[fake::clip("en"), fake::silence(5.0)].concat());
        assert_eq!(test.conversation.listens(), None);
        let mut all: Vec<_> = std::iter::from_fn(|| test.shell.try_recv().unwrap()).collect();
        assert!(all.iter().all(|answer| answer.id == 7));
        assert_eq!(all.pop().unwrap().heard, Heard::Ended(Ok(line("hello world"))));
        assert_eq!(all.pop().unwrap().heard, Heard::Closed);
        let mut levels = Vec::new();
        for FromVoice { heard, .. } in all {
            match heard {
                Heard::Level(level) => levels.push(level),
                heard => assert_eq!(heard, Heard::Words(line("hello world"))),
            }
        }
        // Ten a second, for the 2.7 s of the clip and the pause.
        assert!((30..=40).contains(&levels.len()), "{} levels", levels.len());
        assert!(levels[10] > 100 && *levels.last().unwrap() == 0);
    }

    #[test]
    fn words_come_while_someone_speaks() {
        let mut test = Test::new(&["▁hello"], false);
        test.listen(1);
        test.hear(&fake::clip("en"));
        let words = test.answers();
        assert!((1..=3).contains(&words.len()) && words.iter().all(|word| *word == (1, Heard::Words(line("hello")))));
        assert!(test.conversation.listens().is_some());
    }

    /// None come in the quiet before the pause is over.
    #[test]
    fn words_are_begun_only_while_someone_speaks() {
        let mut test = Test::new(&["▁hello"], false);
        test.listen(1);
        test.hear(&fake::clip("en"));
        assert!(!test.answers().is_empty());
        test.hear(&fake::silence(0.5));
        assert!(test.answers().is_empty() && test.conversation.listens().is_some());
    }

    #[test]
    fn silence_ends_with_nothing_heard() {
        let mut test = Test::new(&["▁hello"], false);
        test.listen(1);
        test.hear(&fake::silence(4.9));
        assert!(test.answers().is_empty() && test.conversation.listens().is_some());
        test.hear(&fake::silence(0.2));
        assert_eq!(test.answers(), [(1, Heard::Ended(Err(NoText::NothingHeard)))]);
        assert_eq!(test.conversation.listens(), None);
    }

    /// Until now is also what the driver still held, up to a second or two after words.
    #[test]
    fn the_shell_can_finish_it() {
        let mut test = Test::new(&["▁hello"], false);
        test.listen(1);
        test.hear(&fake::clip("en"));
        test.answers();
        for id in [9, 1] {
            test.shell.send(&ToVoice::Finish { id }).unwrap();
            test.conversation.asked().unwrap();
            test.conversation.heard(&fake::silence(0.5)).unwrap();
            assert_eq!(test.conversation.listens(), Some(1));
        }
        test.conversation.heard(&fake::silence(0.1)).unwrap();
        assert_eq!(test.conversation.listens(), None);
        // Once more, as the text is being written.
        test.shell.send(&ToVoice::Finish { id: 1 }).unwrap();
        test.conversation.written().unwrap();
        assert_eq!(test.answers(), [(1, Heard::Ended(Ok(line("hello"))))]);
        // It stops words that are being written, and nobody spoke yet in the next.
        let mut test = Test::new(&["▁on"], true);
        test.listen(2);
        test.shell.send(&ToVoice::Finish { id: 2 }).unwrap();
        test.conversation.heard(&fake::clip("en")[..RATE * 2]).unwrap();
        assert!(test.conversation.listen.as_ref().unwrap().finish);
        test.listen(3);
        test.shell.send(&ToVoice::Finish { id: 3 }).unwrap();
        test.conversation.asked().unwrap();
        test.hear(&fake::silence(0.1));
        assert_eq!(test.answers().pop(), Some((3, Heard::Ended(Err(NoText::NothingHeard)))));
    }

    /// They would hold up the end, which is to come after 20 s by the clock.
    #[test]
    fn no_words_are_begun_shortly_before_the_limit() {
        let mut test = Test::new(&["▁hello"], false);
        test.listen(1);
        let speech = fake::clip("en")[RATE * 3 / 10..RATE * 5 / 2].repeat(10);
        test.hear(&speech[..RATE * 18]);
        assert!(test.answers().len() > 10);
        test.hear(&speech[RATE * 18..RATE * 199 / 10]);
        assert!(test.answers().is_empty() && test.conversation.listens().is_some());
    }

    /// Someone speaks up to the limit: the text comes without its last word, which may be
    /// cut.
    #[test]
    fn the_limit_leaves_no_half_word() {
        let mut test = Test::new(&["▁one", "▁two", "▁th"], false);
        test.listen(1);
        // From the clip's first voice to its last.
        test.hear(&fake::clip("en")[RATE * 3 / 10..RATE * 5 / 2].repeat(10));
        assert_eq!(test.answers().pop(), Some((1, Heard::Ended(Ok(line("one two"))))));
    }

    #[test]
    fn a_model_that_makes_out_no_word_heard_nothing() {
        let mut test = Test::new(&["<sign>"], false);
        test.listen(1);
        test.hear(&[fake::clip("en"), fake::silence(2.0)].concat());
        assert_eq!(test.answers(), [(1, Heard::Ended(Err(NoText::NothingHeard)))]);
    }

    #[test]
    fn the_shell_cancels_what_runs_and_a_newer_one_wins() {
        let cancelled = |id| (id, Heard::Ended(Err(NoText::Cancelled)));
        let mut test = Test::new(&["▁hello"], false);
        test.shell.send(&ToVoice::Cancel { id: 1 }).unwrap();
        test.listen(1);
        assert!(test.conversation.listens().is_some(), "a cancel that came before");
        test.listen(2);
        assert_eq!(test.answers(), [cancelled(1)]);
        // Of one that ended.
        test.shell.send(&ToVoice::Cancel { id: 1 }).unwrap();
        test.conversation.asked().unwrap();
        assert!(test.answers().is_empty() && test.conversation.listens().is_some());
        test.shell.send(&ToVoice::Cancel { id: 2 }).unwrap();
        test.conversation.asked().unwrap();
        assert_eq!(test.answers(), [cancelled(2)]);
        assert_eq!(test.conversation.listens(), None);
        // What was heard for the older is not in the newer.
        test.listen(3);
        test.hear(&fake::clip("en"));
        test.listen(4);
        test.answers();
        test.hear(&fake::silence(3.0));
        assert!(test.answers().is_empty() && test.conversation.listens().is_some());
    }

    /// An ask that comes while the model is at work is done between two tokens, and one
    /// about another `Listen` does not stop it.
    #[test]
    fn the_model_stops_for_the_shell() {
        let sentence = [fake::clip("en"), fake::silence(2.0)].concat();
        for (ask, runs) in [
            (ToVoice::Cancel { id: 1 }, false),
            (ToVoice::Listen { id: 2, language: Language::ENGLISH }, true),
        ] {
            let mut test = Test::new(&["▁on"], true);
            test.listen(1);
            test.shell.send(&ToVoice::Cancel { id: 9 }).unwrap();
            test.shell.send(&ask).unwrap();
            test.hear(&sentence);
            let (older, newer): (Vec<_>, Vec<_>) = test.answers().into_iter().partition(|(id, _)| *id == 1);
            assert_eq!(older, [(1, Heard::Ended(Err(NoText::Cancelled)))]);
            assert_eq!(!newer.is_empty(), runs);
        }
    }

    #[test]
    fn what_is_missing_is_said() {
        let mut test = Test::new(&["▁hello"], false);
        test.shell.send(&ToVoice::Listen { id: 1, language: Language::SPANISH }).unwrap();
        test.conversation.asked().unwrap();
        assert_eq!(test.answers(), [(1, Heard::Ended(Err(NoText::NoModel)))]);
        test.listen(2);
        test.conversation.no_microphone().unwrap();
        assert_eq!(test.answers(), [(2, Heard::Ended(Err(NoText::NoMicrophone)))]);
        test.conversation.no_microphone().unwrap();
        assert!(test.answers().is_empty() && test.conversation.listens().is_none());
        // Of the right length, but another file, which shows only once it was read.
        let mut test = Test::new(&["▁hello"], false);
        let path = test.folder.path().join("fake/model.safetensors");
        let mut other = fs::read(&path).unwrap();
        *other.last_mut().unwrap() ^= 1;
        fs::write(&path, other).unwrap();
        test.ask(1);
        assert_eq!(test.conversation.listens(), Some(1));
        test.hear(&[fake::clip("en"), fake::silence(2.0)].concat());
        assert_eq!(test.answers(), [(1, Heard::Ended(Err(NoText::NoModel)))]);
    }

    /// The microphone does not wait for the model: what is said while that loads is heard, as is
    /// all of it if it ends before.
    #[test]
    fn what_is_said_before_the_model_is_there_is_heard() {
        // As the model has no end, its text is the longer the more it heard.
        let mut test = Test::new(&["▁on"], true);
        let sentence = [fake::clip("en"), fake::silence(2.0)].concat();
        let mut texts = Vec::new();
        for (id, by) in [(1, 0), (2, 0), (3, 500)] {
            if by > 0 {
                test.conversation.engine.slow(Duration::from_millis(by));
            }
            test.ask(id);
            test.hear(&sentence);
            texts.push(test.answers().pop().unwrap().1);
        }
        assert!(matches!(&texts[0], Heard::Ended(Ok(text)) if text.as_str().len() > 40));
        assert!(texts.iter().all(|text| *text == texts[0]), "{texts:?}");
    }

    /// The first word begins within 200 ms of the ask, and the model is there only after all
    /// was said.
    #[test]
    #[ignore = "it needs the models: `just hears`"]
    fn the_first_words_are_in_the_text() {
        let (shell, voice) = ShellEnd::pair().unwrap();
        let mut engine = Engine::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/models"));
        engine.slow(Duration::from_secs(4));
        let conversation = Conversation { shell: voice, engine, listen: None, next: None };
        let mut test = Test { conversation, shell, folder: tempfile::tempdir().unwrap() };
        test.ask(1);
        // Its first voice is at 0.3 s.
        test.hear(&[&fake::clip("en")[RATE / 5..], &fake::silence(2.0)].concat());
        let text = line("He clasped his hands on the desk and said.");
        assert_eq!(test.answers(), [(1, Heard::Ended(Ok(text)))]);
    }

    /// However it ends, the model has forgotten the sound, up to the last sample.
    #[test]
    fn nothing_heard_is_kept() {
        let mut test = Test::new(&["▁hello"], false);
        let kept = |test: &mut Test| !test.conversation.engine.model(true).unwrap().unwrap().is_fresh();
        // Not a whole number of the pieces that the model works on.
        let some = &fake::clip("en")[..RATE * 5 / 4];
        test.listen(1);
        test.hear(some);
        assert!(kept(&mut test));
        test.shell.send(&ToVoice::Cancel { id: 1 }).unwrap();
        test.conversation.asked().unwrap();
        assert!(!kept(&mut test), "after a cancel");
        test.listen(2);
        test.hear(some);
        test.conversation.no_microphone().unwrap();
        assert!(!kept(&mut test), "with the microphone gone");
        test.listen(3);
        test.hear(&[fake::clip("en"), fake::silence(2.0)].concat());
        assert!(test.conversation.listens().is_none() && !kept(&mut test), "after the text");
        test.listen(4);
        test.hear(some);
        test.shell = ShellEnd::pair().unwrap().0;
        assert!(test.conversation.asked().is_err());
        assert!(!kept(&mut test), "with the shell gone");
    }

    /// The shell reads nothing during a whole `Listen` of quick speech.
    #[test]
    fn the_answers_to_a_listen_find_room() {
        let mut test = Test::new(&["▁quick"; 80], false);
        test.listen(1);
        test.hear(&fake::clip("en")[RATE * 3 / 10..RATE * 5 / 2].repeat(10));
        let answers: Vec<_> = std::iter::from_fn(|| test.shell.try_recv().unwrap()).collect();
        assert!(answers.len() > 200, "{} answers", answers.len());
        assert!(matches!(answers.last().unwrap().heard, Heard::Ended(Ok(_))));
    }

    #[test]
    fn the_shell_going_ends_the_conversation() {
        for asked in [true, false] {
            let mut test = Test::new(&["▁hello"], false);
            test.listen(1);
            test.shell = ShellEnd::pair().unwrap().0;
            let conversation = &mut test.conversation;
            assert!(if asked { conversation.asked() } else { conversation.heard(&fake::silence(1.0)) }.is_err());
            assert_eq!(conversation.listens(), None);
        }
    }
}
