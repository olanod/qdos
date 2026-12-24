//! The licences that a distro's profile, or a list of models, names to go along in an image.

use crate::board::RelativePath;
use color_eyre::{Result, eyre::eyre};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

/// The texts of the `named` files, by file name. Each path is relative to the file `by` that
/// names it, or to the source tree `tree` if it names a directory and has no `..`: a bare
/// `LICENSE` is never qdos's own. It must be there in one of the two and not in both, and no two
/// may have the same file name.
pub fn read(named: &[PathBuf], by: &Path, tree: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut texts = BTreeMap::new();
    for path in named {
        let error = |what: &str| eyre!("{}: licence {}: {what}", by.display(), path.display());
        if path.is_absolute() {
            return Err(error("not a relative path"));
        }
        let in_tree = RelativePath::try_from(path.clone()).ok().filter(|_| path.components().count() > 1);
        let in_tree = in_tree.map(|RelativePath(path)| tree.join(path));
        let places = [Some(by.with_file_name(path)), in_tree].into_iter().flatten();
        let files: BTreeSet<_> = places.filter_map(|place| fs::canonicalize(place).ok()).collect();
        let file = match Vec::from_iter(files).as_slice() {
            [file] => fs::read(file).map_err(|e| error(&e.to_string()))?,
            [] => return Err(error("not there, nor, if it names a directory, in qdos's source tree")),
            _ => return Err(error("both beside that file and in qdos's source tree")),
        };
        let name = path.file_name().ok_or_else(|| error("no file name"))?.to_string_lossy();
        if texts.insert(name.into(), file).is_some() {
            return Err(error("another has the same file name"));
        }
    }
    Ok(texts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_licence_is_beside_what_names_it_or_in_the_source_tree() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/qdboot-test-licences");
        let _ = fs::remove_dir_all(&dir);
        let (tree, app) = (dir.join("tree"), dir.join("app"));
        for file in [
            "Apache.txt",
            "app/fonts/MIT.txt",
            "app/LICENSE",
            "app/OFL.txt",
            "app/texts/both.txt",
            "tree/fonts/OFL.txt",
            "tree/LICENSE",
            "tree/texts/both.txt",
        ] {
            let path = dir.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, file).unwrap();
        }
        let read = |named: &[&str], by: &Path| {
            let named: Vec<_> = named.iter().map(PathBuf::from).collect();
            let texts = read(&named, by, &tree).map_err(|e| e.to_string())?;
            Ok::<_, String>(
                texts.into_iter().map(|(name, text)| (name, String::from_utf8(text).unwrap())).collect::<Vec<_>>(),
            )
        };
        let distro = app.join("distro.toml");
        let texts = [("Apache.txt", "Apache.txt"), ("MIT.txt", "app/fonts/MIT.txt"), ("OFL.txt", "tree/fonts/OFL.txt")];
        let texts = texts.map(|(name, text)| (name.to_owned(), text.to_owned()));
        assert_eq!(read(&["fonts/OFL.txt", "fonts/MIT.txt", "../Apache.txt"], &distro).unwrap(), texts);
        // Beside the profile is in the source tree.
        assert_eq!(read(&["texts/both.txt"], &tree.join("distro.toml")).unwrap().len(), 1);
        // A bare name is not the source tree's, whether there is one beside the profile or not.
        let own = [("LICENSE".to_owned(), "app/LICENSE".to_owned())];
        assert_eq!(read(&["LICENSE"], &distro).unwrap(), own);
        assert!(read(&["LICENSE"], &app.join("fonts/distro.toml")).unwrap_err().contains("LICENSE: not there"));
        for (named, error) in [
            (&["fonts/GPL.txt"][..], "fonts/GPL.txt: not there"),
            (&["texts/both.txt"], "both.txt: both beside that file and in qdos's source tree"),
            (&["OFL.txt", "fonts/OFL.txt"], "fonts/OFL.txt: another has the same file name"),
            (&["/etc/passwd"], "/etc/passwd: not a relative path"),
            (&["fonts"], "fonts: "),
        ] {
            let e = read(named, &distro).unwrap_err();
            assert!(e.starts_with(distro.to_str().unwrap()) && e.contains(error), "{named:?}: {e}");
        }
        // It is there from the source tree, but not from the profile.
        assert!(read(&["../app/fonts/MIT.txt"], &tree.join("fonts/distro.toml")).unwrap_err().contains("not there"));
    }
}
