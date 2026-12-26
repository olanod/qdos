//! What the shell asks, and what it is answered.
//!
//! One thread does it, with the model at work for most of the time. So at every chance, between two
//! tokens of a text too, [`Ear`] takes the microphone's sound and what the shell asks, and queues them
//! in their order. [`Conversation::go_on`] takes them from there, and [`Pause`] says where in the sound
//! a sentence ends. An ask that ends the `Listen` stops the model, and is done first.

use std::{
    collections::VecDeque,
    io, mem,
    os::fd::{AsFd, BorrowedFd},
    path::PathBuf,
    time::{Duration, Instant},
};

use conduits::{Error, TrySend};
use speech::{FromVoice, Heard, LEVEL_EVERY, Language, Line, Stopped, ToVoice, VoiceEnd, WORDS_EVERY};

use crate::{
    AT_ONCE, RATE,
    engine::{Engine, Moonshine},
    finder::FRAME,
    microphone::Microphone,
    pause::{BREATH, Pause, QUIET},
    samples,
};

/// So much of the sound before the finder is sure of speech goes to a model that doesn't stand all
/// of it: the 0.19 s that it is sure by, and a soft beginning.
const BEFORE: Duration = Duration::from_millis(400);

/// The words so far may take so long to write: for longer they would hold up the text. On the board
/// it does for some 13 s of speech.
const WORDS_MAX: Duration = Duration::from_millis(1500);

/// So long a microphone may give nothing: one that broke says nothing of it.
pub const LATE: Duration = Duration::from_secs(2);

/// So much sound may wait to be heard, as a model loads or the processor has no time.
const BEHIND: Duration = Duration::from_secs(30);

pub struct Conversation {
    /// The first field, so that its microphone is closed before the shell hears that it is over.
    listen: Option<Listen>,
    shell: VoiceEnd,
    /// Remembers sound only while there is a `listen`.
    engine: Engine,
    /// What ends the `listen`, which came while the model was at work, or how the conduit failed then.
    ended_by: Result<Option<ToVoice>, Error>,
}

/// The `Listen` that runs, and the sentence in it that has no text yet.
struct Listen {
    ear: Ear,
    language: Language,
    pause: Pause,
    /// The sentence's samples since someone spoke.
    samples: usize,
    /// How many there have to be for the next words.
    words_at: usize,
    /// All that was said, once it is written after a breath. It is the text, if no voice comes.
    all: Option<String>,
    /// The sound of it that the model still has to hear, as nobody spoke yet or it loads.
    waiting: Vec<f32>,
}

/// The microphone, and what came since the conversation got to it last. This goes on while the model is
/// at work, so that nothing is lost between two sentences.
struct Ear {
    id: u32,
    microphone: State,
    /// What came, in its order.
    came: VecDeque<Came>,
    /// When sound came last.
    last: Instant,
    /// The power of the samples since the last level, and how many they are.
    level: (f32, usize),
    /// The shell knows that it is closed.
    told: bool,
}

enum State {
    /// To be opened.
    Wanted,
    Open(Box<dyn Microphone>),
    /// As the shell had it finish, or why else.
    Closed(Result<(), Stopped>),
}

enum Came {
    Sound(Vec<f32>),
    /// The shell's [`ToVoice::Next`]: the sentence ends here.
    Next(Language),
}

impl Conversation {
    /// With the models in `folder`, each in one named after it.
    pub fn new(shell: VoiceEnd, folder: PathBuf) -> Self {
        Self { listen: None, shell, engine: Engine::new(folder), ended_by: Ok(None) }
    }

    #[cfg(test)]
    pub fn with(shell: VoiceEnd, engine: Engine) -> Self {
        Self { listen: None, shell, engine, ended_by: Ok(None) }
    }

    /// Frees the model's memory if nobody spoke for two minutes; else gives how long that still
    /// takes, and `None` with no model in memory.
    pub fn rest(&mut self) -> Option<Duration> {
        self.engine.rest()
    }

    /// The microphone, which is open just while the shell wants to hear.
    pub fn microphone(&self) -> Option<&dyn Microphone> {
        match &self.listen.as_ref()?.ear.microphone {
            State::Open(microphone) => Some(&**microphone),
            _ => None,
        }
    }

    /// Does all there is to do: what the shell asked and what was said since the last call,
    /// with a microphone that `open` gives. It can take seconds, while a text is written. An
    /// error is the end of the conversation, [`Error::Closed`] as the shell went; it is then to be
    /// dropped, with its microphone.
    pub fn go_on(&mut self, open: impl Fn() -> Option<Box<dyn Microphone>>) -> Result<(), Error> {
        loop {
            if let Some(ask) = self.asked()? {
                self.end(Err(Stopped::Cancelled))?;
                if let ToVoice::Listen { id, language } = ask {
                    self.listen = Some(Listen::new(id, language));
                }
                continue;
            }
            let Some(listen) = &mut self.listen else { return Ok(()) };
            if matches!(listen.ear.microphone, State::Wanted) {
                if let Err(error) = self.engine.load(listen.language) {
                    self.no_model(&error)?;
                    continue;
                }
                listen.ear.open(open());
            }
            // The sentence ends by itself, or as the shell or the microphone does.
            let ends = match listen.ear.came.front() {
                Some(Came::Sound(_)) => false,
                Some(Came::Next(_)) => true,
                None => listen.ear.closed().is_some(),
            };
            if listen.pause.over() || ends && listen.pause.spoke() {
                if self.write()? {
                    continue;
                }
                // The model still loads, and the microphone wakes this again.
                return Ok(());
            }
            match (listen.ear.came.pop_front(), listen.ear.closed()) {
                (Some(Came::Sound(sound)), _) => self.heard(sound)?,
                (Some(Came::Next(language)), _) => {
                    listen.language = language;
                    if let Err(error) = self.engine.load(language) {
                        self.no_model(&error)?;
                        continue;
                    }
                    send(&self.shell, listen.ear.id, Heard::Next)?;
                }
                (None, Some(why)) => self.end(why)?,
                (None, None) => return Ok(()),
            }
        }
    }

    /// What the shell asked that ends the `Listen` that runs, or begins one. All else is done with this.
    fn asked(&mut self) -> Result<Option<ToVoice>, Error> {
        match (mem::replace(&mut self.ended_by, Ok(None))?, &mut self.listen) {
            (Some(ask), _) => Ok(Some(ask)),
            (None, Some(listen)) => listen.ear.attend(&self.shell),
            (None, None) => received(&self.shell),
        }
    }

    /// Hears the next `sound`, up to where the sentence ends, and answers with the words so far.
    fn heard(&mut self, mut sound: Vec<f32>) -> Result<(), Error> {
        let Some(listen) = &mut self.listen else { return Ok(()) };
        let spoke = listen.pause.spoke();
        let end = sound.chunks(FRAME).position(|some| {
            listen.pause.heard(some);
            listen.pause.over()
        });
        if let Some(end) = end {
            let rest = sound.split_off(sound.len().min((end + 1) * FRAME));
            listen.ear.came.push_front(Came::Sound(rest));
        }
        if !spoke && listen.pause.spoke() {
            // It was freed if nobody had spoken for long.
            if let Err(error) = self.engine.load(listen.language) {
                return self.no_model(&error);
            }
            let most = self.engine.entry(listen.language).and_then(|model| model.quiet_max);
            if most.is_some_and(|most| listen.waiting.len() > samples(most)) {
                listen.keep(BEFORE);
            }
        }
        listen.waiting.extend(&sound);
        let model = match self.engine.model(false) {
            Ok(model) => model,
            Err(error) => return self.no_model(&error),
        };
        if !listen.pause.spoke() {
            listen.keep(QUIET);
            return Ok(());
        }
        listen.samples += sound.len();
        let Some(model) = model else { return Ok(()) };
        // As the model comes it may have much to hear, and no time for words beside that. The board
        // needs 0.15 s to hear a second.
        let much = listen.waiting.len() > RATE;
        let goes_on = listen.ear.feed(model, mem::take(&mut listen.waiting), &self.shell, &mut self.ended_by);
        if much || !goes_on { Ok(()) } else { listen.words(model, &self.shell, &mut self.ended_by) }
    }

    /// Writes the sentence, which is over, and listens to the next. Gives false if its model still
    /// loads.
    fn write(&mut self) -> Result<bool, Error> {
        let Some(listen) = &mut self.listen else { return Ok(true) };
        if let Some(text) = listen.all.take() {
            self.engine.forget();
            return self.wrote(&text).map(|()| true);
        }
        // A closed microphone wakes nobody.
        let closed = listen.ear.closed();
        let model = match self.engine.model(closed.is_some()) {
            Ok(Some(model)) => model,
            Ok(None) if closed.is_none() => return Ok(false),
            Ok(None) => return self.end(Err(Stopped::NoModel)).map(|()| true),
            Err(error) => return self.no_model(&error).map(|()| true),
        };
        // To the model a sentence without some quiet at its end goes on, and it makes up how.
        if !listen.pause.quiet_for(BREATH) {
            listen.waiting.resize(listen.waiting.len() + samples(BREATH), 0.0);
        }
        if !listen.ear.feed(model, mem::take(&mut listen.waiting), &self.shell, &mut self.ended_by) {
            return Ok(true);
        }
        let Some(text) = model.text(meanwhile(&mut listen.ear, &self.shell, &mut self.ended_by, |_| false)) else {
            return Ok(true);
        };
        // Where the microphone failed the last word may be cut, and is better left out than wrong.
        let cut = matches!(closed, Some(Err(_))) && listen.ear.came.is_empty() && listen.pause.speaks();
        let text = match text.trim_end().rsplit_once(' ') {
            Some((whole, _)) if cut => whole,
            _ => &text,
        };
        self.wrote(text).map(|()| true)
    }

    /// Gives the sentence's `text`, and begins the next.
    fn wrote(&mut self, text: &str) -> Result<(), Error> {
        let Some(listen) = &mut self.listen else { return Ok(()) };
        listen.pause.next();
        (listen.samples, listen.words_at) = (0, 0);
        send(&self.shell, listen.ear.id, Heard::Sentence(Line::new(text)))
    }

    fn no_model(&mut self, error: &io::Error) -> Result<(), Error> {
        eprintln!("voice: {error}");
        self.end(Err(if self.engine.has_any() { Stopped::NoModel } else { Stopped::NotSetUp }))
    }

    /// Ends the `Listen` that runs, if any, with its last answer, and forgets what was heard.
    fn end(&mut self, why: Result<(), Stopped>) -> Result<(), Error> {
        self.engine.forget();
        let Some(id) = self.listen.take().map(|listen| listen.ear.id) else { return Ok(()) };
        // Its microphone is closed first, as the shell shows that it is open until it hears this.
        send(&self.shell, id, Heard::Ended(why))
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
        let (microphone, came, last) = (State::Wanted, VecDeque::new(), Instant::now());
        let ear = Ear { id, microphone, came, last, level: (0.0, 0), told: false };
        Self { ear, language, pause: Pause::new(), samples: 0, words_at: 0, all: None, waiting: Vec::new() }
    }

    /// Writes the words so far if they are due, and no sound or ask waits.
    fn words(
        &mut self,
        model: &mut Moonshine,
        shell: &VoiceEnd,
        ended_by: &mut Result<Option<ToVoice>, Error>,
    ) -> Result<(), Error> {
        let (speaks, breath) = (self.pause.speaks(), self.pause.quiet_for(BREATH));
        if !breath {
            self.all = None;
        }
        let due = speaks && self.samples >= self.words_at || breath && self.all.is_none();
        if !due || !self.ear.came.is_empty() || self.ear.closed().is_some() {
            return Ok(());
        }
        let from = Instant::now();
        let ends = |ear: &Ear| ear.closed().is_some() || ear.came.iter().any(|came| matches!(came, Came::Next(_)));
        let enough = |ear: &Ear| speaks && from.elapsed() > WORDS_MAX || ends(ear);
        let words = model.words(meanwhile(&mut self.ear, shell, ended_by, enough));
        let took = from.elapsed();
        // Later ones would take longer still. And at most half of the time goes into them, so that the
        // sound never falls behind.
        self.words_at =
            if took > WORDS_MAX { usize::MAX } else { self.samples + samples(WORDS_EVERY.max(2 * took)) };
        if let Some(words) = words.as_deref().and_then(Line::new) {
            send(shell, self.ear.id, Heard::Words(words))?;
        }
        self.all = words.filter(|_| breath);
        Ok(())
    }

    /// Forgets all of what waits but the last `time`.
    fn keep(&mut self, time: Duration) {
        self.waiting.drain(..self.waiting.len().saturating_sub(samples(time)));
    }
}

impl Ear {
    /// Listens with the `microphone`, if there is one.
    fn open(&mut self, microphone: Option<Box<dyn Microphone>>) {
        self.microphone = microphone.map_or(State::Closed(Err(Stopped::NoMicrophone)), State::Open);
        self.last = Instant::now();
    }

    /// Why the microphone is closed, if it is.
    fn closed(&self) -> Option<Result<(), Stopped>> {
        if let State::Closed(why) = self.microphone { Some(why) } else { None }
    }

    /// Does all there is to do beside the model: takes the sound that came, and what the shell asks
    /// of this `Listen`. An ask that ends it is given back.
    fn attend(&mut self, shell: &VoiceEnd) -> Result<Option<ToVoice>, Error> {
        loop {
            let ask = received(shell)?;
            // What came before the ask was said before it.
            self.hear(shell)?;
            match ask {
                Some(ToVoice::Next { id, language }) if id == self.id && self.closed().is_none() => {
                    self.came.push_back(Came::Next(language));
                }
                Some(ToVoice::Finish { id }) if id == self.id && self.closed().is_none() => {
                    self.microphone = State::Closed(Ok(()));
                }
                Some(ToVoice::Next { .. } | ToVoice::Finish { .. }) => {}
                // Of one that ended already.
                Some(ToVoice::Cancel { id }) if id != self.id => {}
                // At once, though the model may be at work for long: the shell lets go of a process that hangs.
                ask => return self.tell_closed(shell).map(|()| ask),
            }
        }
    }

    /// Takes the sound that came, if the microphone is open, and tells how loud it was. It is closed
    /// if it fails.
    fn hear(&mut self, shell: &VoiceEnd) -> Result<(), Error> {
        while let State::Open(microphone) = &mut self.microphone {
            let sound = match microphone.read() {
                Ok(sound) => sound,
                Err(why) => {
                    self.microphone = State::Closed(Err(why));
                    break;
                }
            };
            if sound.is_empty() {
                if self.last.elapsed() > LATE {
                    eprintln!("the microphone gives nothing");
                    self.microphone = State::Closed(Err(Stopped::NoMicrophone));
                }
                break;
            }
            self.last = Instant::now();
            if let Some(level) = self.level(&sound) {
                send(shell, self.id, Heard::Level(level))?;
            }
            // A shorter one is all there was up to now.
            let more = sound.len() >= AT_ONCE;
            self.came.push_back(Came::Sound(sound));
            let waits = self.came.iter().map(|came| if let Came::Sound(sound) = came { sound.len() } else { 0 });
            if waits.sum::<usize>() > samples(BEHIND) {
                eprintln!("voice: too much sound waits for the model");
                self.microphone = State::Closed(Err(Stopped::Behind));
            }
            if !more {
                break;
            }
        }
        Ok(())
    }

    /// Has the `model` hear `sound`, which takes seconds after a slow load. False if that was stopped,
    /// as with [`meanwhile`].
    fn feed(
        &mut self,
        model: &mut Moonshine,
        sound: Vec<f32>,
        shell: &VoiceEnd,
        ended_by: &mut Result<Option<ToVoice>, Error>,
    ) -> bool {
        let mut stops = meanwhile(self, shell, ended_by, |_| false);
        sound.chunks(AT_ONCE).all(|some| {
            model.push(some);
            !stops()
        })
    }

    /// Tells the shell once that the microphone is closed, if it is.
    fn tell_closed(&mut self, shell: &VoiceEnd) -> Result<(), Error> {
        if self.closed().is_none() || mem::replace(&mut self.told, true) {
            return Ok(());
        }
        send(shell, self.id, Heard::Closed)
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

/// What the model does between two tokens, or two parts of the sound: it attends to all else, and stops
/// if the shell ended the `Listen` or the conduit failed, which it is `ended_by` then, or if it is `enough`.
fn meanwhile(
    ear: &mut Ear,
    shell: &VoiceEnd,
    ended_by: &mut Result<Option<ToVoice>, Error>,
    enough: impl Fn(&Ear) -> bool,
) -> impl FnMut() -> bool {
    move || match ear.attend(shell) {
        Ok(None) => enough(ear),
        ends => {
            *ended_by = ends;
            true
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

/// The socket has room for many answers: with it full, the shell has long stopped reading.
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
        pause::{LONGEST, PAUSE},
    };
    use speech::ShellEnd;
    use std::{cell::RefCell, fs, fs::File, path::Path, rc::Rc, thread};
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
        sound: VecDeque<Result<Vec<f32>, Stopped>>,
        /// What the shell does once so many pieces of the sound are left.
        later: Option<(usize, Later)>,
        did: Vec<Did>,
    }

    type Later = Box<dyn FnOnce(&mut ShellEnd)>;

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
        fn read(&mut self) -> Result<Vec<f32>, Stopped> {
            let mut room = self.0.borrow_mut();
            let sound = room.sound.pop_front().unwrap_or_else(|| Ok(Vec::new()));
            let left = room.sound.len();
            if let Some((_, does)) = room.later.take_if(|(at, _)| *at >= left) {
                does(&mut room.shell);
            }
            sound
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
        /// The model says `pieces`, over and over if `endless`: it then says 6.5 of them for each second
        /// it heard, and two more.
        fn new(pieces: &[&str], endless: bool) -> Self {
            let (shell, voice) = ShellEnd::pair().unwrap();
            let folder = tempfile::tempdir().unwrap();
            let engine = Engine::with(folder.path(), fake::model(folder.path(), pieces, endless));
            Self::of(shell, Conversation::with(voice, engine), folder)
        }

        fn of(shell: ShellEnd, conversation: Conversation, folder: TempDir) -> Self {
            let room = Room { shell, sound: VecDeque::new(), later: None, did: Vec::new() };
            Self { conversation, room: Rc::new(RefCell::new(room)), folder }
        }

        /// The shell asks these at once, and the conversation goes on.
        fn asks(&mut self, asks: &[ToVoice]) {
            self.on_time();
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

        fn listens(&self) -> bool {
            self.conversation.microphone().is_some()
        }

        /// Asks, and has the model there before the first sound.
        fn listen(&mut self, id: u32) {
            self.asks(&[listen(id)]);
            self.conversation.engine.model(true).unwrap();
        }

        /// The microphone isn't late, however slow the test is.
        fn on_time(&mut self) {
            if let Some(listen) = &mut self.conversation.listen {
                listen.ear.last = Instant::now();
            }
        }


        /// While someone speaks no words are written, which takes a test long.
        fn no_words(&mut self) {
            self.conversation.listen.as_mut().unwrap().words_at = usize::MAX;
        }

        /// Hears `sound` in pieces of 50 ms, and writes what there is to write.
        fn hear(&mut self, sound: &[f32]) {
            for piece in sound.chunks(RATE / 20) {
                self.on_time();
                self.give(Ok(piece.to_vec()));
                self.room.borrow_mut().did(None);
            }
        }

        /// The microphone gives this next.
        fn give(&mut self, sound: Result<Vec<f32>, Stopped>) {
            self.room.borrow_mut().sound.push_back(sound);
            self.goes_on().unwrap();
        }

        /// What happened since the last call, without the levels.
        fn did(&self) -> Vec<Did> {
            let mut room = self.room.borrow_mut();
            room.did(None);
            room.did.drain(..).filter(|did| !matches!(did, Did::Hears(_, Heard::Level(_)))).collect()
        }

        /// The same without the words so far.
        fn ends(&self) -> Vec<Did> {
            self.did().into_iter().filter(|did| !matches!(did, Did::Hears(_, Heard::Words(_)))).collect()
        }

        /// How many words each sentence has that was written since the last call.
        fn counts(&self) -> Vec<usize> {
            let count = |did| match did {
                Did::Hears(_, Heard::Sentence(Some(text))) => Some(text.as_str().split(' ').count()),
                _ => None,
            };
            self.did().into_iter().filter_map(count).collect()
        }
    }

    fn listen(id: u32) -> ToVoice {
        ToVoice::Listen { id, language: Language::ENGLISH }
    }

    fn next(id: u32) -> ToVoice {
        ToVoice::Next { id, language: Language::ENGLISH }
    }

    fn ended(id: u32, why: Stopped) -> Did {
        Did::Hears(id, Heard::Ended(Err(why)))
    }

    fn line(text: &str) -> Line {
        Line::new(text).unwrap()
    }

    fn sentence(text: &str) -> Did {
        Did::Hears(1, Heard::Sentence(Some(line(text))))
    }

    /// Speech from its first voice to its last, over and over.
    fn speech(seconds: usize) -> Vec<f32> {
        fake::clip("en")[RATE * 3 / 10..RATE * 5 / 2].iter().copied().cycle().take(seconds * RATE).collect()
    }

    /// The quiet that ends a sentence.
    fn pause() -> Vec<f32> {
        fake::silence(PAUSE.as_secs_f32() + 0.1)
    }

    const FINISHED: Did = Did::Hears(1, Heard::Ended(Ok(())));
    const CLOSED: Did = Did::Hears(1, Heard::Closed);
    const NEXT: Did = Did::Hears(1, Heard::Next);

    /// And so it goes on, with the microphone open, until the shell has it finish.
    #[test]
    fn a_sentence_comes_as_words_and_after_the_pause_as_text() {
        let mut test = Test::new(&["▁hello", "▁world"], false);
        assert!(!test.listens());
        test.listen(1);
        let said = [fake::clip("en"), fake::silence(5.0)].concat();
        for _ in 0..2 {
            test.hear(&said);
            assert!(test.listens());
        }
        test.asks(&[ToVoice::Finish { id: 1 }]);
        assert!(!test.listens());
        let mut room = test.room.borrow_mut();
        room.did(None);
        let level = |did: &Did| if let Did::Hears(1, Heard::Level(level)) = did { Some(*level) } else { None };
        let levels: Vec<_> = room.did.iter().filter_map(level).collect();
        // Ten a second, in the quiet too.
        let seconds = 2 * said.len() / RATE;
        assert!((9 * seconds..=10 * seconds + 10).contains(&levels.len()), "{} levels", levels.len());
        assert!(levels[10] > 100 && *levels.last().unwrap() == 0);
        room.did.retain(|did| !matches!(did, Did::Hears(1, Heard::Level(_))));
        // The words are the same each time here.
        room.did.dedup();
        let words = Did::Hears(1, Heard::Words(line("hello world")));
        let text = sentence("hello world");
        assert_eq!(room.did, [Did::Opens, words.clone(), text.clone(), words, text, Did::Closes, CLOSED, FINISHED]);
    }

    #[test]
    fn words_come_while_someone_speaks() {
        let mut test = Test::new(&["▁hello"], false);
        test.listen(1);
        test.did();
        test.hear(&fake::clip("en"));
        let words = test.did();
        assert!((1..=3).contains(&words.len()), "{words:?}");
        assert!(words.iter().all(|word| *word == Did::Hears(1, Heard::Words(line("hello")))));
        // All of them once more after a breath, and not again.
        test.hear(&fake::silence(0.5));
        assert_eq!(test.did(), []);
        test.hear(&fake::silence(2.0));
        assert_eq!(test.did(), words[..1]);
        // Where they would hold up the sound there are none, but in the next sentence there are again.
        test.no_words();
        test.hear(&speech(2));
        assert_eq!(test.did(), []);
        test.asks(&[next(1)]);
        test.did();
        test.hear(&speech(2));
        assert!(!test.did().is_empty());
    }

    /// What was written after a breath is the text, which the model isn't asked for again. If
    /// someone speaks on, it is not.
    #[test]
    fn the_text_is_there_after_a_breath() {
        let mut test = Test::new(&["▁on"], true);
        test.listen(1);
        let said = [speech(2), fake::silence(BREATH.as_secs_f32() + 0.2)].concat();
        let words = |test: &Test| match test.did().pop() {
            Some(Did::Hears(1, Heard::Words(words))) => words,
            did => panic!("{did:?}"),
        };
        test.hear(&said);
        let two = words(&test);
        test.hear(&said);
        let four = words(&test);
        assert!(four.as_str().len() > two.as_str().len() + 20, "{two:?}, {four:?}");
        // Beside a model that hears something else, it is seen which of the two is given.
        test.conversation.engine.model(true).unwrap().unwrap().push(&speech(5));
        test.asks(&[ToVoice::Finish { id: 1 }]);
        assert_eq!(test.did(), [Did::Closes, CLOSED, Did::Hears(1, Heard::Sentence(Some(four))), FINISHED]);
        // Nor is it once someone spoke on, though no more words were written.
        test.listen(1);
        test.hear(&said);
        test.no_words();
        test.hear(&speech(2));
        test.asks(&[ToVoice::Finish { id: 1 }]);
        assert!(test.counts()[0] > two.as_str().split(' ').count() + 6);
    }

    /// For as long as it takes, and of all that quiet little is kept.
    #[test]
    fn silence_ends_nothing() {
        let mut test = Test::new(&["▁hello"], false);
        test.listen(1);
        test.hear(&fake::silence(60.0));
        assert_eq!(test.did(), [Did::Opens]);
        assert_eq!(test.conversation.listen.as_ref().unwrap().waiting.len(), samples(QUIET));
        // The model's memory is free by then, and it is loaded again as someone speaks.
        test.conversation.engine.unused();
        assert_eq!(test.conversation.rest(), None);
        test.hear(&fake::silence(1.0));
        assert_eq!(test.conversation.rest(), None);
        test.hear(&fake::clip("en"));
        test.asks(&[ToVoice::Finish { id: 1 }]);
        assert_eq!(test.ends(), [Did::Closes, CLOSED, sentence("hello"), FINISHED]);
    }

    /// Until now is also what the driver still held.
    #[test]
    fn the_shell_can_finish_it() {
        let mut test = Test::new(&["▁on"], true);
        let ends = [Did::Opens, Did::Closes, CLOSED];
        // More words the more it heard.
        let mut counts = Vec::new();
        for left in [false, true] {
            test.listen(1);
            test.hear(&speech(1));
            // Of one that ended before.
            test.asks(&[ToVoice::Finish { id: 0 }]);
            assert!(test.listens());
            if left {
                let (some, more) = (speech(1)[..AT_ONCE].to_vec(), speech(1)[AT_ONCE..].to_vec());
                test.room.borrow_mut().sound.extend([Ok(some), Ok(more)]);
            }
            test.asks(&[ToVoice::Finish { id: 1 }, ToVoice::Finish { id: 1 }, next(1)]);
            let did = test.ends();
            assert!(did.starts_with(&ends) && did.ends_with(&[FINISHED]) && did.len() == 5, "{did:?}");
            let Did::Hears(1, Heard::Sentence(Some(text))) = &did[3] else { panic!("{did:?}") };
            counts.push(text.as_str().split(' ').count());
        }
        // Each second is 6.5.
        assert!((6..=7).contains(&(counts[1] - counts[0])), "{counts:?}");
        test.asks(&[ToVoice::Finish { id: 1 }]);
        assert_eq!(test.did(), []);
        // Nobody spoke yet, or it is not even open.
        test.listen(1);
        test.asks(&[ToVoice::Finish { id: 1 }]);
        assert_eq!(test.did(), [Did::Opens, Did::Closes, CLOSED, FINISHED]);
        test.asks(&[listen(1), ToVoice::Finish { id: 1 }]);
        assert_eq!(test.did(), [CLOSED, FINISHED]);
    }

    /// The answer comes after the text of what was said before it, also if that was asked while the
    /// text of the sentence before was written.
    #[test]
    fn the_shell_can_ask_for_the_next_sentence() {
        let mut test = Test::new(&["▁hello"], false);
        test.listen(1);
        test.asks(&[next(1), next(0)]);
        assert_eq!(test.did(), [Did::Opens, NEXT]);
        test.hear(&speech(1));
        test.asks(&[next(1), next(1)]);
        assert_eq!(test.ends(), [sentence("hello"), NEXT, NEXT]);
        assert!(test.listens());
        // Someone speaks on as the first text is written, and the shell asks in the middle of that.
        test.hear(&[speech(1), fake::silence(PAUSE.as_secs_f32() - 0.1)].concat());
        let said = [fake::silence(0.2), speech(2)].concat();
        test.room.borrow_mut().sound.extend(said.chunks(RATE / 20).map(|piece| Ok(piece.to_vec())));
        test.room.borrow_mut().later = Some((20, Box::new(|shell| shell.send(&next(1)).unwrap())));
        while !test.room.borrow().sound.is_empty() {
            test.goes_on().unwrap();
        }
        test.asks(&[ToVoice::Finish { id: 1 }]);
        let hello = sentence("hello");
        assert_eq!(test.ends(), [hello.clone(), hello.clone(), NEXT, Did::Closes, CLOSED, hello, FINISHED]);
    }

    /// Though the model is still at work, on a text that takes it long: the shell waits for that to say that the
    /// user isn't heard any more, and only so long.
    #[test]
    fn the_shell_is_told_at_once_that_the_microphone_is_closed() {
        let mut test = Test::new(&["▁on"], true);
        test.listen(1);
        test.no_words();
        test.hear(&speech(2));
        // Read between two tokens, as the sentence is written.
        test.room.borrow_mut().sound.extend([0.01; 6].map(|time| Ok(fake::silence(time))));
        test.room.borrow_mut().later = Some((2, Box::new(|shell| shell.send(&ToVoice::Finish { id: 1 }).unwrap())));
        test.asks(&[next(1)]);
        let did = test.did();
        assert!(did.starts_with(&[Did::Opens, Did::Closes, CLOSED]) && did.ends_with(&[FINISHED]), "{did:?}");
        assert!(matches!(did[3], Did::Hears(1, Heard::Sentence(_))));
    }

    /// What comes after it is in its language, and what came before in the one before.
    #[test]
    fn the_next_sentence_can_be_in_another_language() {
        let (shell, voice) = ShellEnd::pair().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let engine = Engine::of(folder.path(), models(folder.path()));
        let mut test = Test::of(shell, Conversation::with(voice, engine), folder);
        test.listen(1);
        test.hear(&speech(1));
        test.asks(&[ToVoice::Next { id: 1, language: Language::SPANISH }]);
        assert_eq!(test.conversation.listen.as_ref().unwrap().language, Language::SPANISH);
        test.hear(&[speech(1), pause()].concat());
        // For which there is no model.
        test.conversation.engine.model(true).unwrap();
        test.goes_on().unwrap();
        test.asks(&[ToVoice::Next { id: 1, language: Language::try_from(*b"xx").unwrap() }]);
        let (en, es) = (sentence("en"), sentence("es"));
        assert_eq!(test.ends(), [Did::Opens, en, NEXT, es, Did::Closes, ended(1, Stopped::NoModel)]);
    }

    /// Those of the real ones, each of which says its language.
    fn models(folder: &Path) -> Vec<Model> {
        let model = |&Model { language, quiet_max, folder: name, .. }: &Model| {
            let own = folder.join(name);
            fs::create_dir(&own).unwrap();
            let model = fake::model(&own, &[format!("▁{language:?}").as_str()], false);
            Model { language, quiet_max, folder: format!("{name}/{}", model.folder).leak(), ..model }
        };
        MODELS.iter().map(model).collect()
    }

    /// Someone speaks on and on: each sentence ends in time, and all of the sound is in one of them.
    #[test]
    fn a_sentence_without_a_pause_ends_with_no_sound_lost() {
        let mut test = Test::new(&["▁hello"], false);
        test.asks(&[listen(1)]);
        // As it loads, all that it will hear waits.
        let _loads = test.conversation.engine.slow();
        let said = speech(50);
        let (mut heard, mut long) = (Vec::new(), Vec::new());
        for pieces in said.chunks(2 * AT_ONCE) {
            test.room.borrow_mut().sound.extend(pieces.chunks(AT_ONCE).map(|piece| Ok(piece.to_vec())));
            test.goes_on().unwrap();
            test.room.borrow_mut().did(None);
            let listen = test.conversation.listen.as_mut().unwrap();
            if listen.pause.over() {
                long.push(listen.waiting.len());
                heard.append(&mut listen.waiting);
                listen.pause.next();
            }
        }
        let listen = test.conversation.listen.as_mut().unwrap();
        heard.append(&mut listen.waiting);
        for came in listen.ear.came.drain(..) {
            if let Came::Sound(sound) = came {
                heard.extend(sound);
            }
        }
        assert!(heard == said, "{} of {} samples", heard.len(), said.len());
        assert!(long.len() > 1 && long.iter().all(|long| *long <= samples(LONGEST + QUIET)), "{long:?}");
    }

    /// What is said while a text is written is in the next one.
    #[test]
    fn the_microphone_is_heard_while_the_model_is_at_work() {
        let mut test = Test::new(&["▁on"], true);
        test.listen(1);
        test.no_words();
        test.hear(&speech(2));
        // Pieces that are read between two tokens.
        test.room.borrow_mut().sound.extend(speech(2).chunks(RATE / 50).map(|piece| Ok(piece.to_vec())));
        test.asks(&[next(1)]);
        assert!(test.room.borrow().sound.is_empty());
        test.asks(&[ToVoice::Finish { id: 1 }]);
        let counts = test.counts();
        // The model hears some quiet at the end of each.
        let all = 6.5 * (4.0 + 2.0 * BREATH.as_secs_f32()) + 2.0 * 2.0;
        assert!(counts.len() == 2 && all - counts.iter().sum::<usize>() as f32 <= 2.0, "{counts:?}, not {all}");
    }

    /// The last word may be cut as the microphone fails, and is left out; the sentences before it
    /// have all of theirs.
    #[test]
    fn a_text_ends_with_no_half_word() {
        for why in [Stopped::NoMicrophone, Stopped::Behind] {
            let mut test = Test::new(&["▁one", "▁two", "▁th"], false);
            test.listen(1);
            test.hear(&[speech(1), pause(), speech(1)].concat());
            test.give(Err(why));
            let texts = ["one two th", "one two"].map(sentence);
            let [whole, cut] = texts;
            assert_eq!(test.ends(), [Did::Opens, whole, Did::Closes, CLOSED, cut, ended(1, why)]);
        }
        // Not if they had paused.
        let mut test = Test::new(&["▁one", "▁two"], false);
        test.listen(1);
        test.hear(&[speech(1), fake::silence(0.5)].concat());
        test.give(Err(Stopped::NoMicrophone));
        assert!(test.did().contains(&sentence("one two")));
    }

    #[test]
    fn a_model_that_makes_out_no_word_says_so() {
        let mut test = Test::new(&["<sign>"], false);
        test.listen(1);
        test.hear(&[fake::clip("en"), pause()].concat());
        assert_eq!(test.did(), [Did::Opens, Did::Hears(1, Heard::Sentence(None))]);
    }

    /// However the shell ends it, the microphone is closed before that is said, and each `Listen`
    /// gets it opened anew.
    #[test]
    fn the_shell_cancels_what_runs_and_a_newer_one_wins() {
        let cancelled = |id| ended(id, Stopped::Cancelled);
        let mut test = Test::new(&["▁hello"], false);
        test.asks(&[ToVoice::Cancel { id: 1 }, listen(1)]);
        assert_eq!(test.did(), [Did::Opens], "a cancel that came before");
        test.asks(&[listen(2)]);
        assert_eq!(test.did(), [Did::Closes, cancelled(1), Did::Opens]);
        test.asks(&[ToVoice::Cancel { id: 1 }]);
        assert_eq!(test.did(), [], "of one that ended");
        test.asks(&[ToVoice::Cancel { id: 2 }, listen(3)]);
        assert_eq!(test.did(), [Did::Closes, cancelled(2), Did::Opens]);
        test.asks(&[listen(3)]);
        assert_eq!(test.did(), [Did::Closes, cancelled(3), Did::Opens], "the same id");
        test.asks(&[listen(4), listen(5), ToVoice::Cancel { id: 5 }]);
        assert_eq!(test.did(), [Did::Closes, cancelled(3), cancelled(4), cancelled(5)]);
        // While the model loads.
        let loads = test.conversation.engine.slow();
        test.asks(&[listen(6)]);
        test.hear(&speech(1));
        test.asks(&[ToVoice::Cancel { id: 6 }]);
        assert_eq!(test.did(), [Did::Opens, Did::Closes, cancelled(6)]);
        drop(loads);
        // What was heard for the older is not in the newer.
        test.listen(7);
        test.hear(&fake::clip("en"));
        test.listen(8);
        test.did();
        test.hear(&fake::silence(3.0));
        assert_eq!(test.did(), []);
    }

    /// An ask that comes while the model is at work is done between two tokens, and one
    /// about another `Listen` does not stop it. So is the conduit's end.
    #[test]
    fn the_model_stops_for_the_shell() {
        // In the words so far, in all of them after a breath, and in a text.
        let (some, quiet, other) = (&speech(1)[..RATE / 20], &fake::silence(0.4)[..], ToVoice::Cancel { id: 9 });
        let breath = [speech(2), fake::silence(BREATH.as_secs_f32() - 0.2)].concat();
        for (before, words_at, begins, ask) in
            [(speech(1), 0, some, other), (breath, usize::MAX, quiet, other), (speech(1), usize::MAX, quiet, next(1))]
        {
            let at_work = |does: Later| {
                let mut test = Test::new(&["▁on"], true);
                test.listen(1);
                test.no_words();
                test.hear(&before);
                assert_eq!(test.did(), [Did::Opens]);
                test.conversation.listen.as_mut().unwrap().words_at = words_at;
                test.room.borrow().shell.send(&ask).unwrap();
                // What the model begins after, and what is read between two tokens.
                let mut room = test.room.borrow_mut();
                room.sound.push_back(Ok(begins.to_vec()));
                room.sound.extend([0.01; 12].map(|time| Ok(fake::silence(time))));
                room.later = Some((6, does));
                drop(room);
                test
            };
            for ask in [ToVoice::Cancel { id: 1 }, listen(2)] {
                let mut test = at_work(Box::new(move |shell| shell.send(&ask).unwrap()));
                test.goes_on().unwrap();
                let opens = matches!(ask, ToVoice::Listen { .. }).then_some(Did::Opens);
                let ends = [Did::Closes, ended(1, Stopped::Cancelled)];
                assert_eq!(test.did(), ends.into_iter().chain(opens.clone()).collect::<Vec<_>>());
                assert!(opens.is_some() || test.room.borrow().sound.len() >= 5, "it went on");
            }
            let mut test = at_work(Box::new(|shell| *shell = ShellEnd::pair().unwrap().0));
            assert!(matches!(test.goes_on(), Err(Error::Closed)));
            assert!(test.room.borrow().sound.len() >= 5, "it went on");
        }
    }

    /// The words so far are only written while nothing else waits, sound or an ask.
    #[test]
    fn the_words_so_far_come_last() {
        let words = |test: &Test| {
            let did = test.did().into_iter().take_while(|did| *did != NEXT);
            did.filter(|did| matches!(did, Did::Hears(1, Heard::Words(_)))).count()
        };
        let at_work = |sound: Vec<Vec<f32>>, later| {
            let mut test = Test::new(&["▁on"], true);
            test.listen(1);
            test.no_words();
            test.hear(&speech(1));
            test.conversation.listen.as_mut().unwrap().words_at = 0;
            test.room.borrow_mut().sound.extend(sound.into_iter().map(Ok));
            test.room.borrow_mut().later = later;
            test.on_time();
            test.goes_on().unwrap();
            test
        };
        let waits = at_work(speech(3).chunks(AT_ONCE).map(<[f32]>::to_vec).collect(), None);
        assert_eq!(words(&waits), 1);
        // One piece, and then nothing at each of the reads between two tokens.
        let pieces = [vec![speech(1)[..RATE / 20].to_vec()], vec![Vec::new(); 12]].concat();
        let asks: Later = Box::new(|shell| shell.send(&next(1)).unwrap());
        let asked = at_work(pieces, Some((8, asks)));
        assert_eq!(words(&asked), 0, "it went on");
    }

    /// Waits for what another thread does, on a busy machine too.
    fn until(mut done: impl FnMut() -> bool) {
        let from = Instant::now();
        while !done() {
            assert!(from.elapsed() < Duration::from_secs(60), "it never came");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn what_is_missing_is_said() {
        let mut test = Test::new(&["▁hello"], false);
        test.asks(&[listen(1), ToVoice::Listen { id: 2, language: Language::SPANISH }]);
        // Without a model the microphone stays closed.
        assert_eq!(test.did(), [ended(1, Stopped::Cancelled), ended(2, Stopped::NoModel)]);
        test.asks(&[listen(3)]);
        test.give(Err(Stopped::NoMicrophone));
        let closed = Did::Hears(3, Heard::Closed);
        assert_eq!(test.did(), [Did::Opens, Did::Closes, closed.clone(), ended(3, Stopped::NoMicrophone)]);
        // One that gives nothing. That the model was long at work is no fault of its own.
        test.asks(&[listen(3)]);
        let back = |test: &mut Test, by| test.conversation.listen.as_mut().unwrap().ear.last -= by;
        back(&mut test, 2 * LATE);
        test.give(Ok(fake::silence(0.1)));
        test.goes_on().unwrap();
        assert_eq!(test.did(), [Did::Opens]);
        back(&mut test, LATE);
        test.goes_on().unwrap();
        assert_eq!(test.did(), [Did::Closes, closed.clone(), ended(3, Stopped::NoMicrophone)]);
        test.room.borrow().shell.send(&listen(4)).unwrap();
        test.conversation.go_on(|| None).unwrap();
        assert_eq!(test.did(), [ended(4, Stopped::NoMicrophone)]);
        // Of the right length, but another file, which shows only once it was read.
        let mut test = Test::new(&["▁hello"], false);
        let path = test.folder.path().join("fake/model.safetensors");
        let whole = fs::read(&path).unwrap();
        let mut other = whole.clone();
        *other.last_mut().unwrap() ^= 1;
        fs::write(&path, other).unwrap();
        test.asks(&[listen(1)]);
        assert!(test.listens());
        until(|| {
            test.give(Ok(fake::silence(0.01)));
            !test.listens()
        });
        assert_eq!(test.did(), [Did::Opens, Did::Closes, ended(1, Stopped::NoModel)]);
        // One that fails after its `Listen` ended is begun again for the next.
        test.asks(&[listen(2), ToVoice::Cancel { id: 2 }]);
        test.conversation.engine.load(Language::ENGLISH).unwrap();
        until(|| test.conversation.engine.is_through());
        fs::write(&path, whole).unwrap();
        test.listen(1);
        test.hear(&[speech(1), pause()].concat());
        assert_eq!(test.ends().pop(), Some(sentence("hello")));
    }

    /// The microphone does not wait for the model: what is said while that loads is heard, as is
    /// all of it if it ends before.
    #[test]
    fn what_is_said_before_the_model_is_there_is_heard() {
        let mut counts = Vec::new();
        for slow in [false, true] {
            let mut test = Test::new(&["▁on"], true);
            test.listen(1);
            test.no_words();
            let loads = slow.then(|| test.conversation.engine.slow());
            test.hear(&speech(2));
            test.asks(&[next(1)]);
            test.hear(&speech(3));
            assert!(!slow || test.did() == [Did::Opens]);
            drop(loads);
            test.asks(&[ToVoice::Finish { id: 1 }]);
            counts.push(test.counts());
        }
        assert!(counts[0].len() == 2 && counts[0] == counts[1], "{counts:?}");
    }

    /// Nor does either wait as the model catches up: a finish or a cancel closes the microphone at once.
    #[test]
    fn the_shell_is_heard_while_the_model_catches_up() {
        // What comes at each of the reads between two parts of 4 s.
        let comes = || [(); 7].map(|()| Ok(speech(1)[..RATE / 20].to_vec()));
        let mut test = Test::new(&["▁on"], true);
        test.listen(1);
        test.room.borrow_mut().sound.extend(comes());
        let Conversation { listen: Some(listen), shell, engine, ended_by } = &mut test.conversation else { panic!() };
        assert!(listen.ear.feed(engine.model(true).unwrap().unwrap(), speech(4), shell, ended_by));
        assert_eq!(listen.ear.came.len(), 7);
        let (finish, cancel) = (ToVoice::Finish { id: 1 }, ToVoice::Cancel { id: 1 });
        for (ask, asks_next) in [(finish, false), (cancel, false), (finish, true), (cancel, true)] {
            let mut test = Test::new(&["▁on"], true);
            test.listen(1);
            test.no_words();
            let loads = test.conversation.engine.slow();
            test.hear(&speech(4));
            drop(loads);
            test.conversation.engine.model(true).unwrap();
            let mut room = test.room.borrow_mut();
            room.sound.extend(comes());
            room.later = Some((4, Box::new(move |shell| shell.send(&ask).unwrap())));
            drop(room);
            // As it hears on, or as it is to write.
            if asks_next { test.asks(&[next(1)]) } else { test.goes_on().unwrap() }
            assert!(test.room.borrow().sound.len() >= 3, "the microphone stayed open");
            let did = test.did();
            let ends = if ask == finish { FINISHED } else { ended(1, Stopped::Cancelled) };
            assert_eq!((&did[..2], did.last()), (&[Did::Opens, Did::Closes][..], Some(&ends)));
            // A cancel drops what was said, a finish has it written.
            assert_eq!(did.iter().any(|did| matches!(did, Did::Hears(_, Heard::Sentence(_)))), ask == finish);
        }
    }

    /// More than waits for the model at most: what came until then is written, and the shell hears why
    /// there is no more.
    #[test]
    fn a_microphone_far_ahead_of_the_model_is_closed() {
        let mut test = Test::new(&["▁hello"], false);
        test.listen(1);
        let loads = test.conversation.engine.slow();
        let said = [speech(2), pause()].concat();
        test.hear(&said);
        test.hear(&fake::silence(BEHIND.as_secs_f32() - 1.0));
        assert_eq!(test.did(), [Did::Opens]);
        drop(loads);
        test.give(Ok(fake::silence(1.5)));
        let hello = sentence("hello");
        assert_eq!(test.ends(), [Did::Closes, CLOSED, hello, ended(1, Stopped::Behind)]);
    }

    /// After more quiet than the English model stands, with a click in it or not, only the last of it
    /// is heard with the first words; after less, or by the Spanish one, which stands more, all is.
    #[test]
    fn long_quiet_before_the_first_words_is_not_heard() {
        let click = [&fake::silence(0.2), &fake::clip("en")[RATE / 2..RATE * 6 / 10], &fake::silence(0.7)].concat();
        let (long, short) = (fake::silence(1.0), fake::silence(0.2));
        let (en, es) = (Language::ENGLISH, Language::SPANISH);
        for (language, before, whole) in
            [(en, &long, false), (en, &click, false), (en, &short, true), (es, &long, true), (es, &click, true)]
        {
            let (shell, voice) = ShellEnd::pair().unwrap();
            let folder = tempfile::tempdir().unwrap();
            let engine = Engine::of(folder.path(), models(folder.path()));
            let mut test = Test::of(shell, Conversation::with(voice, engine), folder);
            test.asks(&[ToVoice::Listen { id: 1, language }]);
            // While it loads, what it will hear waits.
            let _loads = test.conversation.engine.slow();
            let sound = [&before[..], &fake::clip("en")].concat();
            let mut pieces = sound.chunks(RATE / 20);
            let mut heard = 0;
            let waiting = loop {
                let piece = pieces.next().unwrap();
                heard += piece.len();
                test.give(Ok(piece.to_vec()));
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
        test.did();
        let clip = fake::clip("en");
        test.conversation.listen.as_mut().unwrap().waiting = fake::silence(1.0);
        test.give(Ok(clip[RATE / 2..RATE * 9 / 10].to_vec()));
        assert_eq!(test.did(), []);
        test.give(Ok(clip[RATE * 9 / 10..RATE].to_vec()));
        assert_eq!(test.did(), [Did::Hears(1, Heard::Words(line("hello")))]);
    }

    /// The first word begins within 200 ms of the ask, and the model is there only after all
    /// was said.
    #[test]
    #[ignore = "it needs the models: `just hears`"]
    fn the_first_words_are_in_the_text() {
        let (shell, voice) = ShellEnd::pair().unwrap();
        let mut engine = Engine::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/models"));
        let loads = engine.slow();
        let folder = tempfile::tempdir().unwrap();
        let mut test = Test::of(shell, Conversation::with(voice, engine), folder);
        test.asks(&[listen(1)]);
        // Its first voice is at 0.3 s.
        let clip = &fake::clip("en")[RATE / 5..];
        test.hear(&[clip, &fake::silence(2.0)].concat());
        drop(loads);
        test.asks(&[ToVoice::Finish { id: 1 }]);
        let text = sentence("He clasped his hands on the desk and said.");
        assert_eq!(test.ends(), [Did::Opens, Did::Closes, CLOSED, text, FINISHED]);
    }

    /// However it ends, the model has forgotten the sound, up to the last sample.
    #[test]
    fn nothing_heard_is_kept() {
        let mut test = Test::new(&["▁hello"], false);
        let kept = |test: &mut Test| !test.conversation.engine.model(true).unwrap().unwrap().is_fresh();
        // Not a whole number of the pieces that the model works on.
        let some = &fake::clip("en")[..RATE * 5 / 4];
        for (what, ends) in [
            ("a cancel", &(|test: &mut Test| test.asks(&[ToVoice::Cancel { id: 1 }])) as &dyn Fn(&mut Test)),
            ("the microphone's end", &|test| test.give(Err(Stopped::NoMicrophone))),
            ("a text", &|test| test.asks(&[next(1)])),
            ("a pause", &|test| test.hear(&pause())),
        ] {
            test.listen(1);
            test.hear(some);
            assert!(kept(&mut test));
            ends(&mut test);
            assert!(!kept(&mut test), "after {what}");
        }
    }

    /// The shell reads nothing for 20 s, in which someone speaks quickly.
    #[test]
    fn the_answers_find_room() {
        let mut test = Test::new(&["▁quick"; 80], false);
        test.listen(1);
        speech(20).chunks(RATE / 20).for_each(|piece| test.give(Ok(piece.to_vec())));
        // It read as the microphone opened.
        let mut room = test.room.borrow_mut();
        room.did(None);
        assert!(room.did.len() > 20 * 9, "{} answers", room.did.len());
    }

    #[test]
    fn the_shell_going_ends_the_conversation() {
        for listens in [true, false] {
            let mut test = Test::new(&["▁hello"], false);
            if listens {
                test.listen(1);
            }
            test.room.borrow_mut().shell = ShellEnd::pair().unwrap().0;
            assert!(matches!(test.goes_on(), Err(Error::Closed)));
        }
    }

    /// As the system stops, or the shell's next conduit comes.
    #[test]
    fn the_microphone_goes_before_the_conduit() {
        let mut test = Test::new(&["▁hello"], false);
        test.asks(&[listen(1)]);
        let Test { conversation, room, .. } = test;
        drop(conversation);
        room.borrow_mut().did(None);
        assert_eq!(room.borrow().did, [Did::Opens, Did::Closes, Did::Gone]);
    }
}
