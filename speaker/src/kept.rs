//! The sounds made ahead: in memory, and on a device in a folder that the system has for this app, from one start to
//! the next. Each is found by the app, the text and the voice it is of, and what it was made by. An image can bring
//! some, in a folder that stays as it is.

use std::{
    fs::File,
    io::{self, ErrorKind, Read, Write},
    mem,
    os::fd::OwnedFd,
    sync::mpsc::{Sender, channel},
    thread::{self, JoinHandle},
    time::{Duration, SystemTime},
};

use rustix::fs::{AtFlags, Dir, Mode, OFlags, fsync, openat, renameat, unlinkat};
use sha2::{Digest, Sha256};
use speech::speaker::Utterance;

use crate::{FILES, RATE};

/// The longest that is kept, in samples: 15 seconds.
pub const LONGEST: usize = 15 * RATE;
/// All of them together, in samples: some three and a half minutes, or 10 MB.
const ROOM: usize = 210 * RATE;
/// Goes with each name, beside the model's files: to be counted up as the same text comes to sound another way.
const MADE_AS: &str = "1";
/// One that is being written, or that a power cut left so.
const NEW: &str = "new";

/// The name of a sound, and its samples.
type Sound = (String, Vec<i16>);

#[derive(Default)]
pub struct Sounds {
    /// Each by its name, the one that was made or used last at the end.
    sounds: Vec<Sound>,
    /// What there is to do in the folder, and the thread that does it: a card can take seconds, and meanwhile a text
    /// is to be cut.
    folder: Option<(Sender<Change>, JoinHandle<()>)>,
    /// The folder of those that the image brings, each read as it is asked for.
    brought: Option<OwnedFd>,
}

enum Change {
    Made(String, Vec<i16>),
    Used(String),
    Gone(String),
}

/// The name of the sound of this, also of its file: a hash, which doesn't tell the text.
pub fn name(Utterance { app, voice, text }: &Utterance) -> String {
    let files = FILES.map(|(_, pinned)| pinned.sha256).join(" ");
    let of = format!("{MADE_AS} {files} {voice:?} {:?} {}", app.as_str(), text.as_str());
    pinned::hex(&Sha256::digest(of.as_bytes()))
}

impl Sounds {
    /// None yet but those `brought` in this folder.
    pub fn new(brought: Option<OwnedFd>) -> Self {
        Self { sounds: Vec::new(), folder: None, brought }
    }

    /// The sound of this name, if it is kept, from now on all others go before it, or else if it is brought.
    pub fn sound(&mut self, name: &str) -> Option<Vec<i16>> {
        let Some(at) = self.sounds.iter().position(|(known, _)| known == name) else { return self.brought(name) };
        if at + 1 < self.sounds.len() {
            let used = self.sounds.remove(at);
            self.sounds.push(used);
            self.change(Change::Used(name.into()));
        }
        self.sounds.last().map(|(_, sound)| sound.clone())
    }

    fn brought(&self, name: &str) -> Option<Vec<i16>> {
        match read_one(self.brought.as_ref()?, name) {
            Ok((_, sound)) => Some(sound),
            Err(error) => {
                if error.kind() != ErrorKind::NotFound {
                    eprintln!("a file that the image brings is no sound: {error}");
                }
                None
            }
        }
    }

    /// Keeps this one, in place of those not used for the longest if there is no room.
    pub fn add(&mut self, name: String, sound: Vec<i16>) {
        self.change(Change::Made(name.clone(), sound.clone()));
        self.sounds.push((name, sound));
        self.make_room();
    }

    /// Takes in what is in the `folder`, and keeps there what was made before it came, and the next ones, too. A
    /// second time changes nothing: it is the same one.
    pub fn open(&mut self, folder: OwnedFd) -> io::Result<()> {
        if self.folder.is_some() {
            return Ok(());
        }
        let mut sounds = read(&folder)?;
        let (changes, to_do) = channel();
        let thread = thread::Builder::new().name("folder".into()).spawn(move || {
            let mut failed = false;
            // The order of use, for the next start, is counted, as the clock may be wrong.
            for (nth, change) in (1..).zip(to_do) {
                let last = SystemTime::UNIX_EPOCH + Duration::from_secs(nth);
                let done = match change {
                    Change::Made(name, sound) => write(&folder, &name, &sound, last),
                    Change::Used(name) => used(&folder, &name, last),
                    Change::Gone(name) => remove(&folder, &name),
                };
                if let Err(error) = done
                    && !mem::replace(&mut failed, true)
                {
                    eprintln!("the folder of what is kept can't be changed, now or later: {error}");
                }
            }
        })?;
        self.folder = Some((changes, thread));
        for (name, sound) in &self.sounds {
            self.change(Change::Made(name.clone(), sound.clone()));
        }
        sounds.retain(|(name, _)| self.sounds.iter().all(|(made, _)| made != name));
        self.sounds.splice(..0, sounds);
        // All are numbered afresh, so that none keeps a time that a wrong clock gave it.
        for (name, _) in &self.sounds {
            self.change(Change::Used(name.clone()));
        }
        self.make_room();
        Ok(())
    }

    fn change(&self, change: Change) {
        if let Some((changes, _)) = &self.folder {
            // It fails only if the thread has gone.
            let _ = changes.send(change);
        }
    }

    fn make_room(&mut self) {
        while self.sounds.iter().map(|(_, sound)| sound.len()).sum::<usize>() > ROOM {
            let (name, _) = self.sounds.remove(0);
            self.change(Change::Gone(name));
        }
    }
}

/// What is still to be done in the folder is, first.
impl Drop for Sounds {
    fn drop(&mut self) {
        if let Some((changes, thread)) = self.folder.take() {
            drop(changes);
            let _ = thread.join();
        }
    }
}

/// Written whole or not at all, also if the power goes, as used at `last`.
fn write(folder: &OwnedFd, name: &str, sound: &[i16], last: SystemTime) -> io::Result<()> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut file = File::from(openat(folder, NEW, flags, Mode::RUSR | Mode::WUSR)?);
    let written = file.write_all(&sound.iter().flat_map(|sample| sample.to_le_bytes()).collect::<Vec<_>>());
    if let Err(error) = written.and_then(|()| file.set_modified(last)).and_then(|()| file.sync_all()) {
        // On a full device it holds what others could use.
        let _ = remove(folder, NEW);
        return Err(error);
    }
    renameat(folder, NEW, folder, name)?;
    Ok(fsync(folder)?)
}

/// This one was used at `last`. A power cut may undo that.
fn used(folder: &OwnedFd, name: &str, last: SystemTime) -> io::Result<()> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    File::from(openat(folder, name, flags, Mode::empty())?).set_modified(last)
}

fn remove(folder: &OwnedFd, name: &str) -> io::Result<()> {
    Ok(unlinkat(folder, name, AtFlags::empty())?)
}

/// All sounds in the folder, in the order of their use. What is none goes.
fn read(folder: &OwnedFd) -> io::Result<Vec<Sound>> {
    let mut sounds = Vec::new();
    for entry in Dir::read_from(folder)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "." || name == ".." {
            continue;
        }
        match read_one(folder, &name) {
            Ok((used, sound)) => sounds.push((used, name, sound)),
            Err(error) => {
                eprintln!("a file in the folder of what is kept is no sound: {error}");
                if let Err(error) = remove(folder, &name) {
                    eprintln!("and it stays there: {error}");
                }
            }
        }
    }
    sounds.sort_by_key(|&(used, ..)| used);
    Ok(sounds.into_iter().map(|(_, name, sound)| (name, sound)).collect())
}

/// One, and when it was used.
fn read_one(folder: &OwnedFd, name: &str) -> io::Result<(SystemTime, Vec<i16>)> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let mut file = File::from(openat(folder, name, flags, Mode::empty())?);
    let meta = file.metadata()?;
    let len = usize::try_from(meta.len()).unwrap_or(usize::MAX);
    if name == NEW || !meta.is_file() || len == 0 || len > LONGEST * size_of::<i16>() {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; len];
    file.read_exact(&mut bytes)?;
    Ok((meta.modified()?, bytes.as_chunks().0.iter().map(|&sample| i16::from_le_bytes(sample)).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::maker::tests::text;
    use speech::speaker::Voice;
    use std::{fs, path::Path};

    fn opened(path: &Path) -> Sounds {
        let mut kept = Sounds::default();
        kept.open(File::open(path).unwrap().into()).unwrap();
        kept
    }

    fn names(kept: &Sounds) -> Vec<&str> {
        kept.sounds.iter().map(|(name, _)| &**name).collect()
    }

    /// Another voice, another text or another app is another sound.
    #[test]
    fn each_sound_has_a_name_of_its_own() {
        let named = |app: &str, voice, words| name(&Utterance { app: app.into(), voice, text: text(words) });
        let one = named("notes", Voice::Calm, "one");
        assert_eq!(one, named("notes", Voice::Calm, "one"));
        let others = [("notes", Voice::Deep, "one"), ("notes", Voice::Calm, "two"), ("mail", Voice::Calm, "one")];
        assert!(others.into_iter().all(|(app, voice, words)| named(app, voice, words) != one));
    }

    #[test]
    fn a_sound_is_there_at_the_next_start() {
        let folder = tempfile::tempdir().unwrap();
        opened(folder.path()).add("one".into(), vec![1, -2, 3]);
        // What a power cut left, and what is too long, are gone after this.
        fs::write(folder.path().join(NEW), [0; 4]).unwrap();
        fs::write(folder.path().join("long"), vec![0; 2 * LONGEST + 2]).unwrap();
        // This can't be removed, and costs no sound.
        fs::create_dir(folder.path().join("folder")).unwrap();
        let mut kept = opened(folder.path());
        assert_eq!(kept.sound("one"), Some(vec![1, -2, 3]));
        assert_eq!(kept.sound("two"), None);
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
        kept.open(File::open(folder.path()).unwrap().into()).unwrap();
        assert_eq!(names(&kept), ["one"]);
    }

    /// Without a folder a sound is kept for as long as this runs, and in the folder once that comes.
    #[test]
    fn a_folder_may_come_later() {
        let folder = tempfile::tempdir().unwrap();
        ["one", "two"].into_iter().for_each(|name| opened(folder.path()).add(name.into(), vec![1]));
        let mut kept = Sounds::default();
        ["three", "one"].into_iter().for_each(|name| kept.add(name.into(), vec![4]));
        assert_eq!(kept.sound("three"), Some(vec![4]));
        kept.open(File::open(folder.path()).unwrap().into()).unwrap();
        assert_eq!(names(&kept), ["two", "one", "three"]);
        drop(kept);
        assert_eq!(names(&opened(folder.path())), ["two", "one", "three"]);
    }

    /// What was made here goes before it. In its folder nothing changes, not even what is no sound.
    #[test]
    fn an_image_brings_sounds() {
        let (brought, own) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        for (name, sound) in [("one", &[1, 0][..]), ("two", &[2, 0]), ("none", &[])] {
            fs::write(brought.path().join(name), sound).unwrap();
        }
        let mut kept = Sounds::new(Some(File::open(brought.path()).unwrap().into()));
        assert_eq!(["one", "none", "three"].map(|name| kept.sound(name)), [Some(vec![1]), None, None]);
        kept.open(File::open(own.path()).unwrap().into()).unwrap();
        kept.add("two".into(), vec![4]);
        assert_eq!(["one", "two"].map(|name| kept.sound(name)), [Some(vec![1]), Some(vec![4])]);
        drop(kept);
        assert_eq!(names(&opened(own.path())), ["two"]);
        assert_eq!(fs::read_dir(brought.path()).unwrap().count(), 3);
    }

    /// Also where a clock was far ahead once: from the next start on that is mended.
    #[test]
    fn the_order_needs_no_clock() {
        let folder = tempfile::tempdir().unwrap();
        let mut kept = opened(folder.path());
        ["one", "two"].into_iter().for_each(|name| kept.add(name.into(), vec![1]));
        drop(kept);
        // The last that ext4 holds.
        let end = SystemTime::UNIX_EPOCH + Duration::from_secs(15_032_385_535);
        File::open(folder.path().join("two")).unwrap().set_modified(end).unwrap();
        opened(folder.path()).add("three".into(), vec![1]);
        assert_eq!(names(&opened(folder.path())), ["one", "two", "three"]);
    }

    #[test]
    fn those_not_used_for_the_longest_go_as_the_room_is_full() {
        let folder = tempfile::tempdir().unwrap();
        let mut kept = opened(folder.path());
        let all = ROOM / LONGEST;
        let add = |kept: &mut Sounds, n: usize| kept.add(n.to_string(), vec![n as i16; LONGEST]);
        (0..all).for_each(|n| add(&mut kept, n));
        assert!(kept.sound("0").is_some());
        // The order is the same after a restart.
        drop(kept);
        let mut kept = opened(folder.path());
        (all..all + 2).for_each(|n| add(&mut kept, n));
        let left: Vec<_> = (3..all).chain([0, all, all + 1]).map(|n| n.to_string()).collect();
        assert_eq!(names(&kept), left);
        drop(kept);
        assert_eq!(names(&opened(folder.path())), left);
    }
}
