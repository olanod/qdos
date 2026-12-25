//! The sounds made ahead: in memory, and on a device in a folder that the system has for this app, from one start to
//! the next. Each is found by the text and the voice it is of, and what it was made by.

use std::{
    fs::File,
    io::{self, Read, Write},
    os::fd::OwnedFd,
};

use rustix::fs::{AtFlags, Dir, Mode, OFlags, fsync, openat, renameat, unlinkat};
use sha2::{Digest, Sha256};
use speech::speaker::{Text, Voice};

use crate::{NETWORK, RATE};

/// The longest that is kept, in samples: 15 seconds.
pub const LONGEST: usize = 15 * RATE;
/// All of them together, in samples: some three and a half minutes, or 10 MB.
const ROOM: usize = 210 * RATE;
/// Goes with each name, beside the network: to be counted up as the same text comes to sound another way.
const MADE_AS: &str = "1";
/// One that is being written, or that a power cut left so.
const NEW: &str = "new";

#[derive(Default)]
pub struct Sounds {
    /// The oldest first, each by its name.
    sounds: Vec<(String, Vec<i16>)>,
    folder: Option<OwnedFd>,
}

/// The name of the sound of this text in this voice, also of its file: a hash, which doesn't tell the text.
pub fn name(text: &Text, voice: Voice) -> String {
    let of = format!("{MADE_AS} {} {voice:?} {}", NETWORK.1.sha256, text.as_str());
    pinned::hex(&Sha256::digest(of.as_bytes()))
}

impl Sounds {
    pub fn sound(&self, name: &str) -> Option<&[i16]> {
        self.sounds.iter().find_map(|(known, sound)| (known == name).then_some(&sound[..]))
    }

    /// Keeps this one, in place of the oldest if there is no room.
    pub fn add(&mut self, name: String, sound: Vec<i16>) {
        if let Some(folder) = &self.folder
            && let Err(error) = write(folder, &name, &sound)
        {
            eprintln!("a sound is kept only until this process ends: {error}");
        }
        self.sounds.push((name, sound));
        self.make_room();
    }

    /// Takes in what is in the `folder`, and keeps the next ones there, too. A second time changes nothing: it is
    /// the same one.
    pub fn open(&mut self, folder: OwnedFd) {
        if self.folder.is_some() {
            return;
        }
        match read(&folder) {
            Ok(sounds) => self.sounds.splice(..0, sounds),
            Err(error) => return eprintln!("the folder of what is kept can't be read: {error}"),
        };
        self.folder = Some(folder);
        self.make_room();
    }

    fn make_room(&mut self) {
        while self.sounds.iter().map(|(_, sound)| sound.len()).sum::<usize>() > ROOM {
            let (name, _) = self.sounds.remove(0);
            if let Some(folder) = &self.folder {
                remove(folder, &name);
            }
        }
    }
}

/// Written whole or not at all, also if the power goes.
fn write(folder: &OwnedFd, name: &str, sound: &[i16]) -> io::Result<()> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut file = File::from(openat(folder, NEW, flags, Mode::RUSR | Mode::WUSR)?);
    let written = file.write_all(&sound.iter().flat_map(|sample| sample.to_le_bytes()).collect::<Vec<_>>());
    if let Err(error) = written.and_then(|()| file.sync_all()) {
        // On a full device it holds what others could use.
        remove(folder, NEW);
        return Err(error);
    }
    renameat(folder, NEW, folder, name)?;
    Ok(fsync(folder)?)
}

/// All sounds in the folder, the oldest first. What is none goes.
fn read(folder: &OwnedFd) -> io::Result<Vec<(String, Vec<i16>)>> {
    let mut sounds = Vec::new();
    for entry in Dir::read_from(folder)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "." || name == ".." {
            continue;
        }
        match read_one(folder, &name) {
            Ok((written, sound)) => sounds.push((written, name, sound)),
            Err(error) => {
                eprintln!("a file in the folder of what is kept is no sound: {error}");
                remove(folder, &name);
            }
        }
    }
    sounds.sort_by_key(|&(written, ..)| written);
    Ok(sounds.into_iter().map(|(_, name, sound)| (name, sound)).collect())
}

/// One, and when it was written.
fn read_one(folder: &OwnedFd, name: &str) -> io::Result<(std::time::SystemTime, Vec<i16>)> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let mut file = File::from(openat(folder, name, flags, Mode::empty())?);
    let meta = file.metadata()?;
    let len = usize::try_from(meta.len()).unwrap_or(usize::MAX);
    if name == NEW || !meta.is_file() || len == 0 || len > LONGEST * size_of::<i16>() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; len];
    file.read_exact(&mut bytes)?;
    Ok((meta.modified()?, bytes.as_chunks().0.iter().map(|&sample| i16::from_le_bytes(sample)).collect()))
}

fn remove(folder: &OwnedFd, name: &str) {
    if let Err(error) = unlinkat(folder, name, AtFlags::empty()) {
        eprintln!("a file in the folder of what is kept stays: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::maker::tests::text;
    use std::{fs, path::Path};

    fn opened(path: &Path) -> Sounds {
        let mut kept = Sounds::default();
        kept.open(File::open(path).unwrap().into());
        kept
    }

    #[test]
    fn a_sound_is_there_at_the_next_start() {
        let folder = tempfile::tempdir().unwrap();
        let (one, two) = (name(&text("one"), Voice::Calm), name(&text("one"), Voice::Deep));
        assert_ne!(one, two);
        opened(folder.path()).add(one.clone(), vec![1, -2, 3]);
        // What a power cut left, and what is too long, are gone after this.
        fs::write(folder.path().join(NEW), [0; 4]).unwrap();
        fs::write(folder.path().join("long"), vec![0; 2 * LONGEST + 2]).unwrap();
        let mut kept = opened(folder.path());
        assert_eq!((kept.sound(&one), kept.sound(&two)), (Some(&[1, -2, 3][..]), None));
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
        kept.open(File::open(folder.path()).unwrap().into());
        assert_eq!(kept.sounds.len(), 1);
        // Without a folder it is kept, too, for as long as this runs.
        let mut kept = Sounds::default();
        kept.add(two.clone(), vec![4]);
        assert_eq!(kept.sound(&two), Some(&[4][..]));
    }

    #[test]
    fn the_oldest_go_as_the_room_is_full() {
        let folder = tempfile::tempdir().unwrap();
        let mut kept = opened(folder.path());
        let all = ROOM / LONGEST;
        (0..all + 2).for_each(|n| kept.add(n.to_string(), vec![n as i16; LONGEST]));
        let there = |kept: &Sounds| (0..all + 2).filter(|n| kept.sound(&n.to_string()).is_some()).collect::<Vec<_>>();
        assert_eq!(there(&kept), (2..all + 2).collect::<Vec<_>>());
        assert_eq!(there(&opened(folder.path())), there(&kept));
    }
}
