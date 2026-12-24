//! What the shell asks, and what it is answered.

use std::{
    io, mem,
    os::fd::{AsFd, BorrowedFd},
    path::PathBuf,
    time::{Duration, Instant},
};

use conduits::{Error, TrySend};
use speech::{FromVoice, Heard, LEVEL_EVERY, LISTEN_MAX, Language, Line, NoText, ToVoice, VoiceEnd, WORDS_EVERY};

use crate::{
    AT_ONCE, RATE,
    engine::Engine,
    microphone::Microphone,
    pause::{PAUSE, Pause},
    samples,
};

/// How many asks are done in a row, at most, so that the sound never waits for long.
const ASKS: usize = 8;

/// So much of the sound before the finder is sure of speech goes to a model that doesn't stand all
/// of it: the 0.19 s that it is sure by, and a soft beginning.
const BEFORE: Duration = Duration::from_millis(400);

/// How far the sound may fall behind the clock: a microphone that gives nothing says nothing of it.
pub const LATE: Duration = Duration::from_secs(2);

pub struct Conversation {
    /// The first field, so that its microphone is closed before the shell hears that it is over.
    listen: Option<Listen>,
    shell: VoiceEnd,
    /// Remembers sound only while there is a `listen`.
    engine: Engine,
    /// What the shell asked while the model was at work, or how its conduit failed then.
    next: Result<Option<ToVoice>, Error>,
}

/// The `Listen` that runs.
struct Listen {
    id: u32,
    language: Language,
    /// None before it is opened, and again as the text is written.
    microphone: Option<Box<dyn Microphone>>,
    opened: Instant,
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
        Self { listen: None, shell, engine: Engine::new(folder), next: Ok(None) }
    }

    #[cfg(test)]
    pub fn with(shell: VoiceEnd, engine: Engine) -> Self {
        Self { listen: None, shell, engine, next: Ok(None) }
    }

    /// Frees the model's memory if nothing was listened to for two minutes; else gives how
    /// long that still takes, and `None` with no model in memory.
    pub fn rest(&mut self) -> Option<Duration> {
        self.engine.rest()
    }

    /// The microphone, which is open just while the shell wants to hear.
    pub fn microphone(&self) -> Option<&dyn Microphone> {
        self.listen.as_ref()?.microphone.as_deref()
    }

    /// Does all there is to do: what the shell asked and what was said since the last call,
    /// with a microphone that `open` gives. It can take seconds, while the text is written. An
    /// error is the end of the conversation, [`Error::Closed`] as the shell went; it is then to be
    /// dropped, with its microphone.
    pub fn go_on(&mut self, open: impl Fn() -> Option<Box<dyn Microphone>>) -> Result<(), Error> {
        loop {
            self.asked()?;
            let Some(listen) = &mut self.listen else { return Ok(()) };
            if listen.microphone.is_none() {
                if let Err(error) = self.engine.load(listen.language) {
                    self.no_model(&error)?;
                    continue;
                }
                (listen.microphone, listen.opened) = (open(), Instant::now());
            }
            match listen.sound() {
                Ok(sound) => self.heard(&sound)?,
                Err(error) => {
                    eprintln!("the microphone: {error}");
                    // What was said until then has a text.
                    listen.over = listen.pause.spoke();
                    if !listen.over {
                        self.end(Err(NoText::NoMicrophone))?;
                    }
                }
            }
            if self.listen.as_ref().is_some_and(|listen| listen.over) {
                self.write()?;
            }
            // Else the shell asked for another one meanwhile.
            if self.listen.as_ref().is_none_or(|listen| listen.microphone.is_some()) {
                return Ok(());
            }
        }
    }

    /// Does what the shell asked.
    fn asked(&mut self) -> Result<(), Error> {
        for _ in 0..ASKS {
            let ask = match mem::replace(&mut self.next, Ok(None))? {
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
        Ok(())
    }

    /// Takes the next `sound` from the microphone, and answers what there is to answer.
    fn heard(&mut self, sound: &[f32]) -> Result<(), Error> {
        let Some(listen) = &mut self.listen else { return Ok(()) };
        let left = samples(LISTEN_MAX) - listen.samples;
        let sound = sound.get(..left).unwrap_or(sound);
        listen.samples += sound.len();
        let spoke = listen.pause.spoke();
        listen.pause.heard(sound);
        if !spoke && listen.pause.spoke() {
            let most = self.engine.entry(listen.language).and_then(|model| model.quiet_max);
            if most.is_some_and(|most| listen.waiting.len() > samples(most)) {
                let early = listen.waiting.len().saturating_sub(samples(BEFORE));
                listen.waiting.drain(..early);
            }
        }
        listen.waiting.extend(sound);
        if let Some(level) = listen.level(sound) {
            send(&self.shell, listen.id, Heard::Level(level))?;
        }
        // A shorter `sound` is all there was up to now.
        let finished = listen.finish && sound.len() < AT_ONCE;
        listen.over = finished || listen.samples == samples(LISTEN_MAX) || listen.pause.over();
        if listen.over {
            return Ok(());
        }
        let model = match self.engine.model(false) {
            Ok(Some(model)) => model,
            Ok(None) => return Ok(()),
            Err(error) => return self.no_model(&error),
        };
        // As the model comes it may have much to hear, and no time for words beside that. The board
        // needs 0.15 s to hear a second.
        let much = listen.waiting.len() > RATE;
        if listen.pause.spoke() {
            model.push(&mem::take(&mut listen.waiting));
        }
        // The words so far may take so long, as what comes meanwhile has to find room in the driver,
        // and a quarter of that is left for hearing the sound before them. For the glasses' it is
        // 1.5 s, which on the board does for some 13 s of speech.
        let longest = listen.microphone.as_ref().map_or(Duration::ZERO, |microphone| microphone.holds() * 3 / 4);
        // Only while someone speaks: words begun in the quiet could still be written as the pause
        // is over, and would hold up the text, as those begun shortly before the limit would.
        let last = listen.finish || listen.samples > samples(LISTEN_MAX) - samples(longest);
        if listen.pause.speaks() && listen.samples >= listen.words_at && !much && !last {
            let from = Instant::now();
            let mut stops = stops(&self.shell, listen, &mut self.next);
            let words = model.words(move || from.elapsed() > longest || stops());
            let took = from.elapsed();
            // Later ones would take longer still. And at most half of the time goes into them, so
            // that the sound never falls behind.
            let next = if took > longest { LISTEN_MAX } else { WORDS_EVERY.max(2 * took) };
            listen.words_at = listen.samples + samples(next);
            if let Some(words) = words.as_deref().and_then(Line::new) {
                send(&self.shell, listen.id, Heard::Words(words))?;
            }
            return self.asked();
        }
        Ok(())
    }

    /// Closes the microphone, tells the shell so, and writes the text.
    fn write(&mut self) -> Result<(), Error> {
        let Some(listen) = &mut self.listen else { return Ok(()) };
        listen.microphone = None;
        if !listen.pause.spoke() {
            return self.end(Err(NoText::NothingHeard));
        }
        send(&self.shell, listen.id, Heard::Closed)?;
        // To the model a sentence without some quiet at its end goes on, and it makes up how.
        if !listen.pause.over() {
            listen.waiting.resize(listen.waiting.len() + samples(PAUSE), 0.0);
        }
        let model = match self.engine.model(true) {
            Ok(Some(model)) => model,
            Ok(None) => return self.end(Err(NoText::NoModel)),
            Err(error) => return self.no_model(&error),
        };
        model.push(&mem::take(&mut listen.waiting));
        let Some(text) = model.text(stops(&self.shell, listen, &mut self.next)) else { return self.asked() };
        // What the shell did not end may be cut within the last word, which is better left out
        // than wrong.
        let text = match text.trim_end().rsplit_once(' ') {
            Some((whole, _)) if !listen.finish && listen.pause.speaks() => whole,
            _ => &text,
        };
        self.end(Line::new(text).ok_or(NoText::NothingHeard))
    }

    fn no_model(&mut self, error: &io::Error) -> Result<(), Error> {
        eprintln!("voice: {error}");
        self.end(Err(if self.engine.has_any() { NoText::NoModel } else { NoText::NotSetUp }))
    }

    /// Ends the `Listen` that runs, if any, with its last answer, and forgets what was heard.
    fn end(&mut self, text: Result<Line, NoText>) -> Result<(), Error> {
        self.engine.forget();
        let Some(Listen { id, microphone, .. }) = self.listen.take() else { return Ok(()) };
        // Closed first, as the shell shows that it is open until it hears this.
        drop(microphone);
        send(&self.shell, id, Heard::Ended(text))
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
        let (samples, words_at, finish, over) = (0, 0, false, false);
        let (microphone, opened) = (None, Instant::now());
        Self { id, language, microphone, opened, pause, samples, words_at, level, waiting, finish, over }
    }

    /// What the microphone heard since the last call. Fails too if it has no more to give, and gave
    /// less than there was time for.
    fn sound(&mut self) -> io::Result<Vec<f32>> {
        let sound = self.microphone.as_mut().ok_or(io::ErrorKind::NotFound)?.read()?;
        let heard = Duration::from_secs_f64((self.samples + sound.len()) as f64 / RATE as f64);
        if sound.len() < AT_ONCE && self.opened.elapsed() > heard + LATE {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(sound)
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

/// Whether the shell asks for something that ends `listen`, or what is written of it so far, or
/// its conduit failed: that is `next` then.
fn stops(shell: &VoiceEnd, listen: &Listen, next: &mut Result<Option<ToVoice>, Error>) -> impl FnMut() -> bool {
    let (id, over) = (listen.id, listen.over);
    move || match received(shell) {
        Ok(Some(ToVoice::Cancel { id: other })) if other != id => false,
        Ok(Some(ToVoice::Finish { id: other })) if other != id || over => false,
        ask => {
            *next = ask;
            !matches!(next, Ok(None))
        }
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
    use crate::{
        engine::{MODELS, Model},
        fake,
    };
    use speech::ShellEnd;
    use std::{cell::RefCell, collections::VecDeque, fs, fs::File, path::Path, rc::Rc, thread};
    use tempfile::TempDir;

    /// A conversation, what is around it, and where its model is.
    struct Test {
        conversation: Conversation,
        room: Rc<RefCell<Room>>,
        folder: TempDir,
    }

    /// The shell's end, the sound that comes next, and all that happened.
    struct Room {
        shell: ShellEnd,
        sound: VecDeque<io::Result<Vec<f32>>>,
        /// What the microphone holds.
        holds: Duration,
        did: Vec<Did>,
    }

    #[derive(Clone, Debug, PartialEq)]
    enum Did {
        /// The microphone.
        Opens,
        Closes,
        /// The shell hears this, or that the conversation is gone.
        Hears(u32, Heard),
        Gone,
    }

    impl Room {
        fn did(&mut self, what: Option<Did>) {
            loop {
                match self.shell.try_recv() {
                    Ok(Some(FromVoice { id, heard })) => self.did.push(Did::Hears(id, heard)),
                    Ok(None) => break,
                    Err(_) => break self.did.push(Did::Gone),
                }
            }
            self.did.extend(what);
        }
    }

    /// A microphone in that room.
    struct Stand(Rc<RefCell<Room>>, File);

    impl Microphone for Stand {
        fn read(&mut self) -> io::Result<Vec<f32>> {
            self.0.borrow_mut().sound.pop_front().unwrap_or_else(|| Ok(Vec::new()))
        }

        fn holds(&self) -> Duration {
            self.0.borrow().holds
        }
    }

    impl AsFd for Stand {
        fn as_fd(&self) -> BorrowedFd<'_> {
            self.1.as_fd()
        }
    }

    impl Drop for Stand {
        fn drop(&mut self) {
            self.0.borrow_mut().did(Some(Did::Closes));
        }
    }

    impl Test {
        /// The model says `pieces`, over and over if `endless`.
        fn new(pieces: &[&str], endless: bool) -> Self {
            let (shell, voice) = ShellEnd::pair().unwrap();
            let folder = tempfile::tempdir().unwrap();
            let engine = Engine::with(folder.path(), fake::model(folder.path(), pieces, endless));
            Self::of(shell, Conversation::with(voice, engine), folder)
        }

        fn of(shell: ShellEnd, conversation: Conversation, folder: TempDir) -> Self {
            let room = Room { shell, sound: VecDeque::new(), holds: Duration::from_secs(2), did: Vec::new() };
            Self { conversation, room: Rc::new(RefCell::new(room)), folder }
        }

        /// The shell asks these at once, and the conversation goes on.
        fn asks(&mut self, asks: &[ToVoice]) {
            asks.iter().for_each(|ask| self.room.borrow().shell.send(ask).unwrap());
            self.goes_on().unwrap();
        }

        fn goes_on(&mut self) -> Result<(), Error> {
            self.conversation.go_on(|| {
                let mut room = self.room.borrow_mut();
                room.did(Some(Did::Opens));
                // What came before is of the time before.
                room.sound.clear();
                Some(Box::new(Stand(self.room.clone(), File::open("/dev/null").unwrap())))
            })
        }

        fn ask(&mut self, id: u32) {
            self.asks(&[listen(id)]);
        }

        fn listens(&self) -> bool {
            self.conversation.microphone().is_some()
        }

        /// Asks, and has the model there before the first sound.
        fn listen(&mut self, id: u32) {
            self.ask(id);
            self.conversation.engine.model(true).unwrap();
        }

        /// Hears `sound` in pieces of 50 ms, for as long as it listens, and writes the text.
        fn hear(&mut self, sound: &[f32]) {
            for piece in sound.chunks(RATE / 20) {
                self.hears(Ok(piece.to_vec()));
            }
        }

        /// The microphone gives this next.
        fn hears(&mut self, sound: io::Result<Vec<f32>>) {
            self.room.borrow_mut().sound.push_back(sound);
            self.goes_on().unwrap();
        }

        /// What happened since the last call, without the levels.
        fn did(&self) -> Vec<Did> {
            let mut room = self.room.borrow_mut();
            room.did(None);
            room.did.drain(..).filter(|did| !matches!(did, Did::Hears(_, Heard::Level(_)))).collect()
        }

        /// What came to the shell since the last call, without the levels and the microphone's end.
        fn answers(&self) -> Vec<(u32, Heard)> {
            let told = |did| if let Did::Hears(id, heard) = did { Some((id, heard)) } else { None };
            self.did().into_iter().filter_map(told).filter(|(_, heard)| *heard != Heard::Closed).collect()
        }
    }

    fn listen(id: u32) -> ToVoice {
        ToVoice::Listen { id, language: Language::ENGLISH }
    }

    fn ended(id: u32, why: NoText) -> Did {
        Did::Hears(id, Heard::Ended(Err(why)))
    }

    fn line(text: &str) -> Line {
        Line::new(text).unwrap()
    }

    #[test]
    fn a_sentence_comes_as_words_and_after_the_pause_as_text() {
        let mut test = Test::new(&["▁hello", "▁world"], false);
        assert!(!test.listens());
        test.listen(7);
        assert!(test.listens());
        test.hear(&[fake::clip("en"), fake::silence(5.0)].concat());
        assert!(!test.listens());
        let mut room = test.room.borrow_mut();
        room.did(None);
        let (first, rest) = room.did.split_first().unwrap();
        let (told, end) = rest.split_at(rest.len() - 3);
        assert_eq!(*first, Did::Opens);
        let text = Heard::Ended(Ok(line("hello world")));
        assert_eq!(end, [Did::Closes, Did::Hears(7, Heard::Closed), Did::Hears(7, text)]);
        let mut levels = Vec::new();
        for did in told {
            match did {
                Did::Hears(7, Heard::Level(level)) => levels.push(*level),
                did => assert_eq!(*did, Did::Hears(7, Heard::Words(line("hello world")))),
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
        assert!(test.listens());
    }

    /// Nor any that take longer than the microphone holds the sound, which the text may.
    #[test]
    fn a_microphone_that_holds_little_has_only_the_text() {
        let mut test = Test::new(&["▁hello"], false);
        test.room.borrow_mut().holds = Duration::ZERO;
        test.listen(1);
        test.hear(&[fake::clip("en"), fake::silence(2.0)].concat());
        assert_eq!(test.answers(), [(1, Heard::Ended(Ok(line("hello"))))]);
    }

    /// None come in the quiet before the pause is over.
    #[test]
    fn words_are_begun_only_while_someone_speaks() {
        let mut test = Test::new(&["▁hello"], false);
        test.listen(1);
        test.hear(&fake::clip("en"));
        assert!(!test.answers().is_empty());
        test.hear(&fake::silence(0.5));
        assert!(test.answers().is_empty() && test.listens());
    }

    #[test]
    fn silence_ends_with_nothing_heard() {
        let mut test = Test::new(&["▁hello"], false);
        test.listen(1);
        test.hear(&fake::silence(4.9));
        assert!(test.answers().is_empty() && test.listens());
        test.hear(&fake::silence(0.2));
        assert_eq!(test.did(), [Did::Closes, ended(1, NoText::NothingHeard)]);
    }

    /// Until now is also what the driver still held, up to a second or two after words.
    #[test]
    fn the_shell_can_finish_it() {
        let mut test = Test::new(&["▁hello"], false);
        test.listen(1);
        test.hear(&fake::clip("en"));
        test.answers();
        for ids in [&[0, 2][..], &[1, 1]] {
            test.room.borrow_mut().sound.push_back(Ok(fake::silence(0.5)));
            test.asks(&ids.iter().map(|id| ToVoice::Finish { id: *id }).collect::<Vec<_>>());
            assert!(test.did().is_empty() && test.listens());
        }
        test.hears(Ok(fake::silence(0.1)));
        let text = |text| Did::Hears(1, Heard::Ended(Ok(line(text))));
        let done = [Did::Closes, Did::Hears(1, Heard::Closed), text("hello")];
        assert_eq!(test.did(), done);
        // With the pause, and once it is over.
        test.listen(1);
        test.hear(&fake::clip("en"));
        test.hears(Ok(fake::silence(0.4)));
        test.hears(Ok(fake::silence(0.4)));
        test.did();
        test.room.borrow_mut().sound.push_back(Ok(fake::silence(0.4)));
        test.asks(&[ToVoice::Finish { id: 1 }]);
        assert_eq!(test.did(), done);
        test.asks(&[ToVoice::Finish { id: 1 }]);
        assert_eq!(test.did(), []);
        // It stops words that are being written, and not the text.
        let mut test = Test::new(&["▁on"], true);
        test.listen(1);
        test.did();
        test.room.borrow().shell.send(&ToVoice::Finish { id: 1 }).unwrap();
        // More than a second of sound would begin no words.
        test.conversation.heard(&fake::clip("en")[..RATE]).unwrap();
        assert!(test.did().is_empty() && test.conversation.listen.as_ref().unwrap().finish);
        test.conversation.listen.as_mut().unwrap().over = true;
        test.room.borrow().shell.send(&ToVoice::Finish { id: 1 }).unwrap();
        test.conversation.write().unwrap();
        let did = test.did();
        assert!(matches!(&did[..], [Did::Closes, _, Did::Hears(1, Heard::Ended(Ok(_)))]), "{did:?}");
        // Nobody spoke yet; the model may still load.
        test.asks(&[listen(2), ToVoice::Finish { id: 2 }]);
        assert_eq!(test.did(), [Did::Opens, Did::Closes, ended(2, NoText::NothingHeard)]);
    }

    /// They would hold up the end, which is to come after 20 s by the clock.
    #[test]
    fn no_words_are_begun_shortly_before_the_limit() {
        let mut test = Test::new(&["▁hello"], false);
        test.listen(1);
        let speech = fake::clip("en")[RATE * 3 / 10..RATE * 5 / 2].repeat(10);
        test.hear(&speech[..RATE * 18]);
        assert!(test.answers().len() > 10);
        // They are held to three quarters of the 2 s that this microphone holds.
        test.conversation.listen.as_mut().unwrap().words_at = 0;
        test.hear(&speech[RATE * 18..RATE * 37 / 2]);
        assert!(!test.answers().is_empty());
        test.hear(&speech[RATE * 37 / 2..RATE * 199 / 10]);
        assert!(test.answers().is_empty() && test.listens());
    }

    /// Someone speaks up to the limit, or until the microphone fails: the text comes without its
    /// last word, which may be cut, and of the same sound as after a `Finish`, with quiet after it.
    #[test]
    fn a_text_ends_with_no_half_word() {
        let mut test = Test::new(&["▁one", "▁two", "▁th"], false);
        // From the clip's first voice to its last.
        let speech = &fake::clip("en")[RATE * 3 / 10..RATE * 5 / 2];
        test.listen(1);
        test.hear(&speech.repeat(10));
        assert_eq!(test.answers().pop(), Some((1, Heard::Ended(Ok(line("one two"))))));
        test.listen(2);
        test.hear(speech);
        test.did();
        test.hears(Err(io::ErrorKind::TimedOut.into()));
        let text = Did::Hears(2, Heard::Ended(Ok(line("one two"))));
        assert_eq!(test.did(), [Did::Closes, Did::Hears(2, Heard::Closed), text]);
        // As this model has no end, its text is the longer the more it heard.
        let mut test = Test::new(&["▁on"], true);
        let [finished, failed] = [true, false].map(|finishes| {
            test.listen(3);
            test.hear(speech);
            test.answers();
            if finishes {
                test.asks(&[ToVoice::Finish { id: 3 }]);
            } else {
                test.hears(Err(io::ErrorKind::TimedOut.into()));
            }
            let Some((3, Heard::Ended(Ok(text)))) = test.answers().pop() else { panic!("no text") };
            text.as_str().split(' ').count()
        });
        assert_eq!(failed, finished - 1);
    }

    #[test]
    fn a_model_that_makes_out_no_word_heard_nothing() {
        let mut test = Test::new(&["<sign>"], false);
        test.listen(1);
        test.hear(&[fake::clip("en"), fake::silence(2.0)].concat());
        assert_eq!(test.answers(), [(1, Heard::Ended(Err(NoText::NothingHeard)))]);
    }

    /// However the shell ends it, the microphone is closed before that is said, and each `Listen`
    /// gets it opened anew.
    #[test]
    fn the_shell_cancels_what_runs_and_a_newer_one_wins() {
        let cancelled = |id| ended(id, NoText::Cancelled);
        let mut test = Test::new(&["▁hello"], false);
        test.asks(&[ToVoice::Cancel { id: 1 }, listen(1)]);
        assert_eq!(test.did(), [Did::Opens], "a cancel that came before");
        test.ask(2);
        assert_eq!(test.did(), [Did::Closes, cancelled(1), Did::Opens]);
        test.asks(&[ToVoice::Cancel { id: 1 }]);
        assert_eq!(test.did(), [], "of one that ended");
        test.asks(&[ToVoice::Cancel { id: 2 }, listen(3)]);
        assert_eq!(test.did(), [Did::Closes, cancelled(2), Did::Opens]);
        test.ask(3);
        assert_eq!(test.did(), [Did::Closes, cancelled(3), Did::Opens], "the same id");
        test.asks(&[listen(4), listen(5), ToVoice::Cancel { id: 5 }]);
        assert_eq!(test.did(), [Did::Closes, cancelled(3), cancelled(4), cancelled(5)]);
        // While the model loads.
        test.conversation.engine.slow(Duration::from_secs(1));
        test.ask(6);
        test.hear(&fake::clip("en")[..RATE / 2]);
        test.asks(&[ToVoice::Cancel { id: 6 }]);
        assert_eq!(test.did(), [Did::Opens, Did::Closes, cancelled(6)]);
        // What was heard for the older is not in the newer.
        test.listen(7);
        test.hear(&fake::clip("en"));
        test.listen(8);
        test.answers();
        test.hear(&fake::silence(3.0));
        assert!(test.answers().is_empty() && test.listens());
    }

    /// An ask that comes while the model is at work is done between two tokens, and one
    /// about another `Listen` does not stop it.
    #[test]
    fn the_model_stops_for_the_shell() {
        let sentence = [fake::clip("en"), fake::silence(2.0)].concat();
        for (ask, runs) in [(ToVoice::Cancel { id: 1 }, false), (listen(2), true)] {
            for writes in [false, true] {
                let mut test = Test::new(&["▁on"], true);
                test.listen(1);
                test.did();
                test.room.borrow().shell.send(&ToVoice::Cancel { id: 9 }).unwrap();
                test.room.borrow().shell.send(&ask).unwrap();
                // Up to the first words, or to the text.
                test.conversation.listen.as_mut().unwrap().words_at = if writes { usize::MAX } else { 0 };
                let (mut sound, mut closed) = (sentence.chunks(RATE / 20), vec![Did::Closes]);
                while test.conversation.listen.as_ref().is_some_and(|listen| listen.id == 1 && !listen.over) {
                    test.conversation.heard(sound.next().unwrap()).unwrap();
                }
                if writes {
                    test.conversation.write().unwrap();
                    closed.push(Did::Hears(1, Heard::Closed));
                }
                closed.push(ended(1, NoText::Cancelled));
                assert_eq!(test.did(), closed);
                assert_eq!(test.conversation.listen.is_some(), runs);
                test.goes_on().unwrap();
                assert_eq!(test.did(), vec![Did::Opens; runs.into()]);
            }
        }
    }

    #[test]
    fn what_is_missing_is_said() {
        let mut test = Test::new(&["▁hello"], false);
        test.ask(1);
        test.asks(&[ToVoice::Listen { id: 2, language: Language::SPANISH }]);
        // Without a model the microphone stays closed.
        let ends = [Did::Opens, Did::Closes, ended(1, NoText::Cancelled), ended(2, NoText::NoModel)];
        assert_eq!(test.did(), ends);
        test.ask(3);
        test.hears(Err(io::ErrorKind::TimedOut.into()));
        assert_eq!(test.did(), [Did::Opens, Did::Closes, ended(3, NoText::NoMicrophone)]);
        // One that gives what there was time for, but late, as the model was at work.
        test.ask(3);
        let back = |test: &mut Test, by| test.conversation.listen.as_mut().unwrap().opened -= by;
        back(&mut test, 2 * LATE);
        for _ in 0..8 {
            test.hears(Ok(fake::silence(0.5)));
        }
        test.goes_on().unwrap();
        assert_eq!(test.did(), [Did::Opens]);
        // And no more.
        back(&mut test, LATE);
        test.goes_on().unwrap();
        assert_eq!(test.did(), [Did::Closes, ended(3, NoText::NoMicrophone)]);
        test.room.borrow().shell.send(&listen(4)).unwrap();
        test.conversation.go_on(|| None).unwrap();
        assert_eq!(test.did(), [ended(4, NoText::NoMicrophone)]);
        // Of the right length, but another file, which shows only once it was read.
        let mut test = Test::new(&["▁hello"], false);
        let path = test.folder.path().join("fake/model.safetensors");
        let whole = fs::read(&path).unwrap();
        let mut other = whole.clone();
        *other.last_mut().unwrap() ^= 1;
        fs::write(&path, other).unwrap();
        test.ask(1);
        assert!(test.listens());
        while test.listens() {
            thread::sleep(Duration::from_millis(1));
            test.hears(Ok(fake::silence(0.01)));
        }
        assert_eq!(test.did(), [Did::Opens, Did::Closes, ended(1, NoText::NoModel)]);
        // One that fails after its `Listen` ended is begun again for the next.
        test.asks(&[listen(2), ToVoice::Cancel { id: 2 }]);
        test.conversation.engine.load(Language::ENGLISH).unwrap();
        thread::sleep(Duration::from_millis(300));
        fs::write(&path, whole).unwrap();
        test.listen(3);
        test.hear(&[fake::clip("en"), fake::silence(2.0)].concat());
        assert_eq!(test.answers().pop(), Some((3, Heard::Ended(Ok(line("hello"))))));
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

    /// After more quiet than the English model stands, with a click in it or not, only the last of it
    /// is heard with the first words; after less, or by the Spanish one, which stands any, all is.
    #[test]
    fn long_quiet_before_the_first_words_is_not_heard() {
        let click = [&fake::silence(0.8), &fake::clip("en")[RATE / 2..RATE * 6 / 10], &fake::silence(2.3)].concat();
        let (long, short) = (fake::silence(4.0), fake::silence(0.2));
        let (en, es) = (Language::ENGLISH, Language::SPANISH);
        for (language, before, whole) in
            [(en, &long, false), (en, &click, false), (en, &short, true), (es, &long, true), (es, &click, true)]
        {
            let (shell, voice) = ShellEnd::pair().unwrap();
            let folder = tempfile::tempdir().unwrap();
            // As the real ones are, but for their files.
            let models = MODELS.iter().map(|&Model { language, quiet_max, .. }| {
                Model { language, quiet_max, ..fake::model(folder.path(), &["▁on"], false) }
            });
            let engine = Engine::of(folder.path(), models.collect());
            let mut test = Test::of(shell, Conversation::with(voice, engine), folder);
            // While it loads, what it will hear waits.
            test.conversation.engine.slow(Duration::from_secs(60));
            test.asks(&[ToVoice::Listen { id: 1, language }]);
            let sound = [&before[..], &fake::clip("en")].concat();
            let mut pieces = sound.chunks(RATE / 20);
            let mut heard = 0;
            let waiting = loop {
                let piece = pieces.next().unwrap();
                heard += piece.len();
                test.hears(Ok(piece.to_vec()));
                let listen = test.conversation.listen.as_ref().unwrap();
                if listen.pause.spoke() {
                    break &listen.waiting;
                }
            };
            // The piece in which the finder became sure, and `BEFORE` of what waited.
            let from = if whole { 0 } else { heard - RATE / 20 - samples(BEFORE) };
            assert!(*waiting == sound[from..heard], "{} of {heard} samples", waiting.len());
        }
    }

    /// As after a load that took long. Words beside that would hold up the sound.
    #[test]
    fn a_model_with_much_to_hear_writes_no_words_yet() {
        let mut test = Test::new(&["▁hello"], false);
        test.listen(1);
        let clip = fake::clip("en");
        test.hears(Ok(clip[..RATE * 3 / 2].to_vec()));
        assert!(test.answers().is_empty());
        test.hears(Ok(clip[RATE * 3 / 2..RATE * 8 / 5].to_vec()));
        assert_eq!(test.answers(), [(1, Heard::Words(line("hello")))]);
    }

    /// The first word begins within 200 ms of the ask, and the model is there only after all
    /// was said.
    #[test]
    #[ignore = "it needs the models: `just hears`"]
    fn the_first_words_are_in_the_text() {
        let (shell, voice) = ShellEnd::pair().unwrap();
        let mut engine = Engine::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/models"));
        engine.slow(Duration::from_secs(4));
        let folder = tempfile::tempdir().unwrap();
        let mut test = Test::of(shell, Conversation::with(voice, engine), folder);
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
        test.asks(&[ToVoice::Cancel { id: 1 }]);
        assert!(!kept(&mut test), "after a cancel");
        test.listen(2);
        test.hear(some);
        test.hears(Err(io::ErrorKind::TimedOut.into()));
        assert!(!kept(&mut test), "with the microphone gone");
        test.listen(3);
        test.hear(&[fake::clip("en"), fake::silence(2.0)].concat());
        assert!(!test.listens() && !kept(&mut test), "after the text");
    }

    /// The shell reads nothing during a whole `Listen` of quick speech.
    #[test]
    fn the_answers_to_a_listen_find_room() {
        let mut test = Test::new(&["▁quick"; 80], false);
        test.listen(1);
        test.hear(&fake::clip("en")[RATE * 3 / 10..RATE * 5 / 2].repeat(10));
        // It read as the microphone opened, and as it closed.
        let mut room = test.room.borrow_mut();
        room.did(None);
        assert!(room.did.len() > 200, "{} answers", room.did.len());
        assert!(matches!(room.did.last().unwrap(), Did::Hears(1, Heard::Ended(Ok(_)))));
    }

    #[test]
    fn the_shell_going_ends_the_conversation() {
        for asked in [true, false] {
            let mut test = Test::new(&["▁hello"], false);
            test.listen(1);
            test.room.borrow_mut().shell = ShellEnd::pair().unwrap().0;
            let conversation = &mut test.conversation;
            let gone = if asked { conversation.asked() } else { conversation.heard(&fake::silence(1.0)) };
            assert!(matches!(gone, Err(Error::Closed)));
        }
    }

    /// As the system stops, or the shell's next conduit comes.
    #[test]
    fn the_microphone_goes_before_the_conduit() {
        let mut test = Test::new(&["▁hello"], false);
        test.ask(1);
        let Test { conversation, room, .. } = test;
        drop(conversation);
        room.borrow_mut().did(None);
        assert_eq!(room.borrow().did, [Did::Opens, Did::Closes, Did::Gone]);
    }
}
