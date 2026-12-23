//! What the shell asks, and what it is answered.

use std::time::{Duration, Instant};

use conduits::{Error, TrySend};
use speech::{FromVoice, Heard, LISTEN_MAX, Language, Line, ToVoice, VoiceEnd, Why};

use crate::{Engine, pause::Pause, samples};

/// How often a level goes out, and how often the words so far, at most.
const LEVEL: Duration = Duration::from_millis(100);
const WORDS: Duration = Duration::from_secs(1);

pub struct Conversation {
    shell: VoiceEnd,
    listen: Option<Listen>,
    /// An ask found while the model was at work.
    next: Option<ToVoice>,
}

/// The `Listen` that runs.
struct Listen {
    id: u32,
    language: Language,
    /// Whether the model has forgotten what it heard before.
    fresh: bool,
    pause: Pause,
    /// Samples so far, and how many there have to be for the next words.
    heard: usize,
    words_at: usize,
    /// The samples since the last level.
    level: Vec<f32>,
}

impl Conversation {
    pub fn new(shell: VoiceEnd) -> Self {
        Self { shell, listen: None, next: None }
    }

    /// The conduit to the shell, to wait for its next ask.
    pub fn shell(&self) -> &VoiceEnd {
        &self.shell
    }

    /// Whether the microphone is to be open.
    pub fn listens(&self) -> bool {
        self.listen.is_some()
    }

    /// Does what the shell asked since the last call. An error is the end of the
    /// conversation, as it is from the calls below: [`Error::Closed`] as the shell went.
    pub fn asked(&mut self) -> Result<(), Error> {
        loop {
            let ask = match self.next.take() {
                Some(ask) => Some(ask),
                None => received(&self.shell)?,
            };
            match ask {
                Some(ToVoice::Listen { id, language }) => {
                    self.end(Heard::Ended(Why::Cancelled))?;
                    self.listen = Some(Listen::new(id, language));
                }
                Some(ToVoice::Cancel { id }) if self.listen.as_ref().is_some_and(|listen| listen.id == id) => {
                    self.end(Heard::Ended(Why::Cancelled))?;
                }
                // It ended already.
                Some(ToVoice::Cancel { .. }) => {}
                None => return Ok(()),
            }
        }
    }

    /// There is no microphone, or it is gone.
    pub fn no_microphone(&mut self) -> Result<(), Error> {
        self.end(Heard::Ended(Why::NoMicrophone))
    }

    /// Takes the next `sound` from the microphone, 16 000 samples a second from −1 to 1,
    /// and answers what there is to answer. The first sound of a `Listen` may wait half a
    /// second for the model to load.
    pub fn heard(&mut self, sound: &[f32], engine: &mut Engine) -> Result<(), Error> {
        let Some(listen) = &mut self.listen else { return Ok(()) };
        let id = listen.id;
        let model = match engine.hears(listen.language) {
            Ok(model) => model,
            Err(error) => {
                eprintln!("voice: {error}");
                return self.end(Heard::Ended(Why::NoModel));
            }
        };
        if listen.fresh {
            model.reset();
            listen.fresh = false;
        }
        let left = samples(LISTEN_MAX) - listen.heard;
        let sound = sound.get(..left).unwrap_or(sound);
        listen.heard += sound.len();
        listen.pause.heard(sound);
        model.push(sound);
        if let Some(level) = listen.level(sound) {
            send(&self.shell, id, Heard::Level(level))?;
        }

        // Whether the shell asks for something that ends this one.
        let (shell, next) = (&self.shell, &mut self.next);
        let mut asked = || match received(shell) {
            Ok(Some(ToVoice::Cancel { id: other })) if other != id => false,
            Ok(ask) => {
                *next = ask;
                next.is_some()
            }
            // `asked` meets it again.
            Err(_) => true,
        };
        let full = listen.heard == samples(LISTEN_MAX);
        if full || listen.pause.over() {
            if !listen.pause.spoke() {
                return self.end(Heard::Ended(Why::NothingHeard));
            }
            let Some(text) = model.text_of_all(&mut asked) else { return self.asked() };
            // The limit may have cut the last word, which is better left out than wrong.
            let cut = full && listen.pause.speaks();
            let text = text.trim_end().rsplit_once(' ').filter(|_| cut).map_or(text.as_str(), |(whole, _)| whole);
            let heard = Line::new(text).map_or(Heard::Ended(Why::NothingHeard), Heard::Text);
            return self.end(heard);
        }
        if listen.pause.spoke() && listen.heard >= listen.words_at {
            let from = Instant::now();
            let words = model.words(|| asked() || from.elapsed() > WORDS);
            // At most a third of the time goes into them.
            listen.words_at = listen.heard + samples(WORDS.max(2 * from.elapsed()));
            if let Some(words) = words.as_deref().and_then(Line::new) {
                send(&self.shell, id, Heard::Words(words))?;
            }
            return self.asked();
        }
        Ok(())
    }

    /// Ends the `Listen` that runs, if any, with its last answer.
    fn end(&mut self, heard: Heard) -> Result<(), Error> {
        self.listen.take().map_or(Ok(()), |listen| send(&self.shell, listen.id, heard))
    }
}

impl Listen {
    fn new(id: u32, language: Language) -> Self {
        Self { id, language, fresh: true, pause: Pause::new(), heard: 0, words_at: 0, level: Vec::new() }
    }

    /// How loud it was since the last level, if that is due: 0 is −60 dB or less, and 255
    /// the loudest there can be.
    fn level(&mut self, sound: &[f32]) -> Option<u8> {
        self.level.extend(sound);
        if self.level.len() < samples(LEVEL) {
            return None;
        }
        let power = self.level.iter().map(|sample| sample * sample).sum::<f32>() / self.level.len() as f32;
        self.level.clear();
        // The cast keeps to 0..=255.
        Some(((power.log10() * 10.0 + 60.0) / 60.0 * 255.0) as u8)
    }
}

/// The shell's next ask, if there is one. What is none is passed over.
fn received(shell: &VoiceEnd) -> Result<Option<ToVoice>, Error> {
    loop {
        match shell.try_recv() {
            Err(error @ (Error::Closed | Error::Io(_))) => return Err(error),
            Err(error) => eprintln!("voice: from the shell: {error}"),
            ask => return ask,
        }
    }
}

/// The socket holds more than all the answers to a `Listen`: with it full, the shell has
/// long stopped reading.
fn send(shell: &VoiceEnd, id: u32, heard: Heard) -> Result<(), Error> {
    match shell.try_send(&FromVoice { id, heard })? {
        TrySend::Sent => Ok(()),
        TrySend::Full => Err(Error::Io(std::io::ErrorKind::WouldBlock.into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Model, RATE, fake};
    use speech::ShellEnd;
    use tempfile::TempDir;

    /// A conversation, the shell's end of it, and where its model is.
    struct Test {
        conversation: Conversation,
        shell: ShellEnd,
        model: Vec<Model>,
        folder: TempDir,
    }

    impl Test {
        /// The model says `pieces`, over and over if `endless`.
        fn new(pieces: &[&str], endless: bool) -> Self {
            let (shell, voice) = ShellEnd::pair().unwrap();
            let folder = tempfile::tempdir().unwrap();
            let model = vec![fake::model(folder.path(), pieces, endless)];
            Self { conversation: Conversation::new(voice), shell, model, folder }
        }

        fn listen(&mut self, id: u32) {
            self.shell.send(&ToVoice::Listen { id, language: Language::ENGLISH }).unwrap();
            self.conversation.asked().unwrap();
        }

        /// Hears `sound` in pieces of 50 ms, for as long as it listens.
        fn hear(&mut self, sound: &[f32]) {
            let mut engine = Engine::new(self.folder.path().into(), &self.model);
            for piece in sound.chunks(RATE / 20) {
                if self.conversation.listens() {
                    self.conversation.heard(piece, &mut engine).unwrap();
                }
            }
        }

        /// What came to the shell since the last call, without the levels.
        fn answers(&self) -> Vec<(u32, Heard)> {
            let all = std::iter::from_fn(|| self.shell.try_recv().unwrap()).map(|answer| (answer.id, answer.heard));
            all.filter(|(_, heard)| !matches!(heard, Heard::Level(_))).collect()
        }
    }

    fn line(text: &str) -> Line {
        Line::new(text).unwrap()
    }

    #[test]
    fn a_sentence_comes_as_words_and_after_the_pause_as_text() {
        let mut test = Test::new(&["▁hello", "▁world"], false);
        assert!(!test.conversation.listens());
        test.listen(7);
        assert!(test.conversation.listens());
        test.hear(&[fake::clip("en"), fake::silence(5.0)].concat());
        assert!(!test.conversation.listens());
        let mut all: Vec<_> = std::iter::from_fn(|| test.shell.try_recv().unwrap()).collect();
        assert!(all.iter().all(|answer| answer.id == 7));
        assert_eq!(all.pop().unwrap().heard, Heard::Text(line("hello world")));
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
        assert!(test.conversation.listens());
    }

    #[test]
    fn silence_ends_at_the_limit_with_nothing_heard() {
        let mut test = Test::new(&["▁hello"], false);
        test.listen(1);
        test.hear(&fake::silence(19.9));
        assert!(test.answers().is_empty() && test.conversation.listens());
        test.hear(&fake::silence(0.2));
        assert_eq!(test.answers(), [(1, Heard::Ended(Why::NothingHeard))]);
        assert!(!test.conversation.listens());
    }

    /// Someone speaks up to the limit: the text comes without its last word, which may be
    /// cut.
    #[test]
    fn the_limit_leaves_no_half_word() {
        let mut test = Test::new(&["▁one", "▁two", "▁th"], false);
        test.listen(1);
        // From the clip's first voice to its last.
        test.hear(&fake::clip("en")[RATE * 3 / 10..RATE * 5 / 2].repeat(10));
        assert_eq!(test.answers().pop(), Some((1, Heard::Text(line("one two")))));
    }

    #[test]
    fn a_model_that_makes_out_no_word_heard_nothing() {
        let mut test = Test::new(&["<sign>"], false);
        test.listen(1);
        test.hear(&[fake::clip("en"), fake::silence(2.0)].concat());
        assert_eq!(test.answers(), [(1, Heard::Ended(Why::NothingHeard))]);
    }

    #[test]
    fn the_shell_cancels_what_runs_and_a_newer_one_wins() {
        let cancelled = |id| (id, Heard::Ended(Why::Cancelled));
        let mut test = Test::new(&["▁hello"], false);
        test.shell.send(&ToVoice::Cancel { id: 1 }).unwrap();
        test.listen(1);
        assert!(test.conversation.listens(), "a cancel that came before");
        test.listen(2);
        assert_eq!(test.answers(), [cancelled(1)]);
        // Of one that ended.
        test.shell.send(&ToVoice::Cancel { id: 1 }).unwrap();
        test.conversation.asked().unwrap();
        assert!(test.answers().is_empty() && test.conversation.listens());
        test.shell.send(&ToVoice::Cancel { id: 2 }).unwrap();
        test.conversation.asked().unwrap();
        assert_eq!(test.answers(), [cancelled(2)]);
        assert!(!test.conversation.listens());
        // What was heard for the older is not in the newer.
        test.listen(3);
        test.hear(&fake::clip("en"));
        test.listen(4);
        test.answers();
        test.hear(&fake::silence(3.0));
        assert!(test.answers().is_empty() && test.conversation.listens());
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
            assert_eq!(older, [(1, Heard::Ended(Why::Cancelled))]);
            assert_eq!(!newer.is_empty(), runs);
        }
    }

    #[test]
    fn what_is_missing_is_said() {
        let mut test = Test::new(&["▁hello"], false);
        test.shell.send(&ToVoice::Listen { id: 1, language: Language::SPANISH }).unwrap();
        test.conversation.asked().unwrap();
        test.hear(&fake::silence(0.1));
        assert_eq!(test.answers(), [(1, Heard::Ended(Why::NoModel))]);
        test.listen(2);
        test.conversation.no_microphone().unwrap();
        assert_eq!(test.answers(), [(2, Heard::Ended(Why::NoMicrophone))]);
        test.conversation.no_microphone().unwrap();
        assert!(test.answers().is_empty() && !test.conversation.listens());
    }

    #[test]
    fn the_shell_going_ends_the_conversation() {
        let Test { mut conversation, shell, model, folder } = Test::new(&["▁hello"], false);
        shell.send(&ToVoice::Listen { id: 1, language: Language::ENGLISH }).unwrap();
        drop(shell);
        // What was asked before it went is still read.
        assert!(matches!(conversation.asked(), Err(Error::Closed)));
        let mut engine = Engine::new(folder.path().into(), &model);
        assert!(conversation.heard(&fake::silence(1.0), &mut engine).is_err());
    }
}
