//! What must stay secret, such as the password of a Wi-Fi network. A secret belongs to an
//! owner, who reaches only its own, by their names.
//!
//! Each owner has one file, replaced whole, so a power cut leaves the old one or the new one.
//! The file isn't encrypted yet: only the system process can read it, but so can whoever holds
//! the disk.

use std::{
    collections::BTreeMap,
    io::{self, ErrorKind},
    path::PathBuf,
    sync::{Mutex, PoisonError},
};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::storage;

/// A secret. It is wiped from memory when it is dropped. It has no `Debug`, so that it can't end
/// up in a log.
#[derive(Serialize, Deserialize)]
pub struct Secret(Zeroizing<Vec<u8>>);

impl Secret {
    pub fn new(value: Vec<u8>) -> Self {
        Self(Zeroizing::new(value))
    }

    /// The value itself, not to be copied or shown.
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}

/// Held while a file is changed: another change in between would be lost.
static CHANGING: Mutex<()> = Mutex::new(());

/// The secrets of one owner.
pub struct Secrets {
    dir: PathBuf,
    owner: &'static str,
}

impl Secrets {
    /// The owner is named in the code, never by what comes from outside.
    pub fn of(owner: &'static str) -> Self {
        Self { dir: "/qdos/secrets".into(), owner }
    }

    pub fn get(&self, name: &[u8]) -> io::Result<Option<Secret>> {
        Ok(self.all()?.remove(name))
    }

    /// Keeps what `secret` makes of the one of this name that is there, in place of it, and returns
    /// once it is on the disk. If it makes none, all stays as it is.
    /// If the file is damaged this fails, and leaves it as it is, for what may still be in it.
    pub fn set(&self, name: &[u8], secret: impl FnOnce(Option<&Secret>) -> Option<Secret>) -> io::Result<()> {
        self.change(|all| secret(all.get(name)).map(|secret| all.insert(name.to_vec(), secret)).is_some())
    }

    /// Forgets the secret, if there is one, as [`Self::set`] keeps it. A damaged file that was put
    /// aside may have it too, and is deleted.
    pub fn remove(&self, name: &[u8]) -> io::Result<()> {
        self.change(|all| all.remove(name).is_some())?;
        storage::delete_aside(&self.dir, self.owner)
    }

    /// If the file is damaged it is put aside, and there are no secrets then. If not, one that was
    /// put aside before is deleted.
    pub fn start_over(&self) -> io::Result<()> {
        let _changing = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        match self.all() {
            Err(e) if e.kind() == ErrorKind::InvalidData => storage::put_aside(&self.dir, self.owner),
            Err(e) => Err(e),
            Ok(_) => storage::delete_aside(&self.dir, self.owner),
        }
    }

    /// `change` says whether it changed any.
    fn change(&self, change: impl FnOnce(&mut BTreeMap<Vec<u8>, Secret>) -> bool) -> io::Result<()> {
        let _changing = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        let mut all = self.all()?;
        if !change(&mut all) {
            return Ok(());
        }
        let bytes = Zeroizing::new(storage::encode(&all));
        if bytes.len() > storage::RECORD_MAX {
            return Err(io::Error::other(format!("{} has too many secrets", self.owner)));
        }
        storage::replace(&self.dir, self.owner, &bytes)
    }

    /// Each secret by its name.
    pub fn all(&self) -> io::Result<BTreeMap<Vec<u8>, Secret>> {
        let Some(bytes) = storage::read_private(&self.dir, self.owner, storage::RECORD_MAX)?.map(Zeroizing::new) else {
            return Ok(BTreeMap::new());
        };
        storage::decode(&bytes)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, format!("the secrets of {} are damaged", self.owner)))
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt, path::Path};

    use super::*;

    fn store(test: &str, owner: &'static str) -> Secrets {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/test-secrets").join(test);
        Secrets { dir, owner }
    }

    /// The store of a test, with nothing in it.
    fn empty(test: &str) -> Secrets {
        let store = store(test, "wifi");
        let _ = fs::remove_dir_all(&store.dir);
        fs::create_dir_all(store.dir.parent().unwrap()).unwrap();
        store
    }

    fn set(store: &Secrets, name: &[u8], value: &str) {
        store.set(name, |_| Some(Secret::new(value.into()))).unwrap();
    }

    fn get(store: &Secrets, name: &[u8]) -> Option<String> {
        store.get(name).unwrap().map(|secret| String::from_utf8(secret.expose().to_vec()).unwrap())
    }

    fn names(store: &Secrets) -> Vec<Vec<u8>> {
        store.all().unwrap().into_keys().collect()
    }

    #[test]
    fn a_secret_is_kept_by_its_name() {
        let store = empty("kept");
        assert!(names(&store).is_empty());
        assert_eq!(get(&store, b"home"), None);
        // A network's name can be any bytes.
        let named = [(&b"home"[..], "first"), (b"../\0\xff", "other"), (b"home.new", "third"), (b"home", "second")];
        for (name, value) in named {
            set(&store, name, value);
        }
        assert_eq!(get(&store, b"home").as_deref(), Some("second"));
        assert_eq!(get(&store, b"../\0\xff").as_deref(), Some("other"));
        assert_eq!(names(&store), [&b"../\0\xff"[..], b"home", b"home.new"]);
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&store.dir), mode(&store.dir.join("wifi"))), (0o700, 0o600));
        assert_eq!(fs::read_dir(&store.dir).unwrap().count(), 1);
    }

    /// So a forgotten one doesn't come back.
    #[test]
    fn a_secret_is_made_of_the_one_before() {
        let store = empty("made");
        let longer = |name| store.set(name, |kept| Some(Secret::new([kept?.expose(), b" and more"].concat()))).unwrap();
        longer(b"home");
        assert!(names(&store).is_empty());
        set(&store, b"home", "first");
        longer(b"home");
        assert_eq!(get(&store, b"home").as_deref(), Some("first and more"));
    }

    #[test]
    fn a_secret_is_forgotten_alone() {
        let store = empty("forgotten");
        store.remove(b"home").unwrap();
        set(&store, b"home", "first");
        set(&store, b"work", "other");
        store.remove(b"home").unwrap();
        assert_eq!(names(&store), [b"work"]);
        assert_eq!(get(&store, b"work").as_deref(), Some("other"));
    }

    /// Only a damaged file is put aside, until something is forgotten or it starts over again.
    #[test]
    fn to_start_over_puts_a_damaged_file_aside() {
        let store = empty("start over");
        store.start_over().unwrap();
        set(&store, b"home", "password");
        store.start_over().unwrap();
        assert_eq!(get(&store, b"home").as_deref(), Some("password"));
        fs::write(store.dir.join("wifi"), b"damaged").unwrap();
        store.start_over().unwrap();
        assert!(names(&store).is_empty());
        let aside = store.dir.join("wifi.damaged");
        assert_eq!(fs::read(&aside).unwrap(), b"damaged");
        set(&store, b"home", "new");
        assert_eq!(get(&store, b"home").as_deref(), Some("new"));
        store.start_over().unwrap();
        assert!(!aside.exists());
        fs::write(&aside, b"damaged").unwrap();
        store.remove(b"work").unwrap();
        assert!(!aside.exists());
        assert_eq!(get(&store, b"home").as_deref(), Some("new"));
    }

    #[test]
    fn secrets_set_at_once_are_all_kept() {
        let store = empty("at once");
        std::thread::scope(|scope| {
            for name in 0..8u8 {
                let store = &store;
                scope.spawn(move || set(store, &[name], "password"));
            }
        });
        assert_eq!(names(&store).len(), 8);
    }

    #[test]
    fn an_owner_reaches_only_its_own() {
        let (wifi, other) = (empty("owners"), store("owners", "other"));
        set(&wifi, b"home", "of wifi");
        assert_eq!(get(&other, b"home"), None);
        assert!(names(&other).is_empty());
        set(&other, b"home", "of the other");
        assert_eq!(get(&wifi, b"home").as_deref(), Some("of wifi"));
    }

    /// The file as versions to come will find it.
    #[test]
    fn a_file_is_one_of_format_1() {
        let store = empty("format");
        set(&store, b"home", "key");
        assert_eq!(fs::read(store.dir.join("wifi")).unwrap(), b"\x01\x01\x04home\x03key");
    }

    /// The new file is written beside the old one, but not yet renamed over it.
    #[test]
    fn a_power_cut_in_a_write_leaves_the_old_secrets() {
        let store = empty("cut");
        set(&store, b"home", "old");
        for beside in [&b"\x01\x01\x04home\x03new"[..], b"\x01\x01\x04ho", b""] {
            fs::write(store.dir.join("wifi.new"), beside).unwrap();
            assert_eq!(get(&store, b"home").as_deref(), Some("old"));
        }
        set(&store, b"work", "new");
        assert_eq!(get(&store, b"home").as_deref(), Some("old"));
        assert!(!store.dir.join("wifi.new").exists());
    }

    #[test]
    fn a_damaged_file_is_an_error_and_stays() {
        let store = empty("damaged");
        set(&store, b"home", "password");
        let file = store.dir.join("wifi");
        let good = fs::read(&file).unwrap();
        for damaged in [&good[..good.len() - 1], &[&good[..], b"x"].concat(), &[&[2], &good[1..]].concat(), b""] {
            fs::write(&file, damaged).unwrap();
            for error in [
                store.get(b"home").err().unwrap(),
                store.all().err().unwrap(),
                store.set(b"work", |_| Some(Secret::new(b"new".into()))).unwrap_err(),
                store.remove(b"home").unwrap_err(),
            ] {
                assert_eq!(error.to_string(), "the secrets of wifi are damaged");
            }
            assert_eq!(fs::read(&file).unwrap(), damaged);
        }
    }

    #[test]
    fn more_than_can_be_read_again_is_not_kept() {
        let store = empty("many");
        set(&store, b"home", "password");
        assert!(store.set(b"big", |_| Some(Secret::new(vec![0; storage::RECORD_MAX]))).is_err());
        assert_eq!(get(&store, b"home").as_deref(), Some("password"));
    }
}
