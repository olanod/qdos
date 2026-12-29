//! Distro profiles, `distros/<name>.toml` or a file kept elsewhere: which apps an image
//! runs and what each may use. An image is a board and a distro.

use crate::{apk::Name, board::RelativePath};
use qdos::apps::{self, Grant};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Display,
    fs, io,
    path::{Path, PathBuf},
};

/// A distro profile. A key it does not know is an error, as in a board profile.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Distro {
    /// The image's logo, which the shell shows before all else (`Distro::logo`): a PNG file, relative to the
    /// profile's directory as written, joined to it by `load`.
    pub logo: Option<PathBuf>,
    /// How much memory the board has that this image is for, in GiB, so that its first stage doesn't search
    /// for that (`board::KnownMemory`). A board with other memory then starts wrongly or not at all.
    /// Without it the first stage is as its maker built it.
    pub memory_gib: Option<u32>,
    /// Its apps, in name order: `[app.<name>]`.
    #[serde(default)]
    pub app: BTreeMap<apps::Name, App>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct App {
    /// The cargo package of its program, packed at `/apps/<name>`. It has this or
    /// `program`, not both.
    pub package: Option<Name>,
    /// The file of its program, built elsewhere: relative to the profile's directory as
    /// written, joined to it by `load`.
    pub program: Option<PathBuf>,
    pub grants: BTreeSet<Grant>,
    /// A trial waits for the app unless it is optional: it commits only once the app
    /// is ready, and rolls back if the app fails before. Not optional unless said so.
    #[serde(default)]
    pub optional: bool,
    /// The apps it has a conduit to (`apps::App::conduits`).
    #[serde(default)]
    pub conduits: BTreeSet<apps::Name>,
    /// Its program is linked dynamically against the musl of the board's
    /// `libraries`, to load a C library from them, instead of statically with eyra: it
    /// is built for the musl target of the board's architecture. Not unless said so.
    #[serde(default)]
    pub musl: bool,
    /// The licences its program ships with, such as a font's it draws with, packed at
    /// `/usr/share/licenses/<name>/`, each by its file name. `licences::read` finds them.
    #[serde(default)]
    pub licences: Vec<PathBuf>,
    /// The folder with the sounds of its texts that were made ahead (`just renders`), for the app that speaks:
    /// relative to the profile's directory as written, joined to it by `load`. Packed at `apps::SOUNDS`.
    pub sounds: Option<PathBuf>,
    /// The list of the models its program reads (`models::List`), a file of the source tree: an
    /// image with a boot section has them on a partition of their own, which every app can read
    /// at `/models`.
    pub models: Option<RelativePath>,
}

impl Distro {
    pub fn load(profile: &Path) -> io::Result<Distro> {
        let text = fs::read_to_string(profile)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", profile.display())))?;
        let mut distro = Distro::parse(&text).map_err(|e| io::Error::other(format!("{}: {e}", profile.display())))?;
        let of_apps = distro.app.values_mut().flat_map(|app| app.program.iter_mut().chain(&mut app.sounds));
        for file in of_apps.chain(&mut distro.logo) {
            *file = profile.with_file_name(&*file);
        }
        Ok(distro)
    }

    /// Refused if its manifest would be one the daemon does not run.
    fn parse(text: &str) -> Result<Distro, String> {
        let distro: Distro = toml::from_str(text).map_err(|e| e.to_string())?;
        apps::check(&distro.manifest()).map_err(|e| e.to_string())?;
        Ok(distro)
    }

    /// The file of its logo, if it has one. Refused if it is no PNG that the shell can show.
    pub fn logo(&self) -> io::Result<Option<Vec<u8>>> {
        let Some(path) = &self.logo else { return Ok(None) };
        let error = |e: &dyn Display| io::Error::other(format!("logo {}: {e}", path.display()));
        let file = fs::read(path).map_err(|e| error(&e))?;
        let size = pictures::size(&file).ok_or_else(|| error(&"not a PNG"))?;
        pictures::read(&file, size).map_err(|e| error(&e))?;
        Ok(Some(file))
    }

    /// The sounds that its apps bring, by the names of their files. Refused if one is none that the device would play,
    /// or if an app names a folder with none.
    pub fn sounds(&self) -> io::Result<BTreeMap<String, Vec<u8>>> {
        let mut sounds = BTreeMap::new();
        for folder in self.app.values().filter_map(|app| app.sounds.as_ref()) {
            let error = |e: &dyn Display| io::Error::other(format!("sounds {}: {e}", folder.display()));
            let mut files = fs::read_dir(folder).map_err(|e| error(&e))?.peekable();
            if files.peek().is_none() {
                return Err(error(&"there are none"));
            }
            for entry in files {
                let entry = entry.map_err(|e| error(&e))?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.len() != 64 || !name.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) {
                    return Err(error(&format!("{name} is not the name of a sound")));
                }
                // Not what a link leads to.
                if !entry.file_type().map_err(|e| error(&e))?.is_file() {
                    return Err(error(&format!("{name} is no file")));
                }
                let sound = fs::read(entry.path()).map_err(|e| error(&e))?;
                if !apps::is_sound(sound.len() as u64) {
                    return Err(error(&format!("{name} is no sound of up to 15 s")));
                }
                if sounds.get(&name).is_some_and(|other| *other != sound) {
                    return Err(error(&format!("{name} is another sound than that of another app")));
                }
                sounds.insert(name, sound);
            }
        }
        Ok(sounds)
    }

    /// The manifest the daemon reads: each app, its grants, whether it is optional
    /// and the apps it names a conduit to.
    pub fn manifest(&self) -> Vec<apps::App> {
        let app = |(name, app): (&apps::Name, &App)| apps::App {
            name: name.clone(),
            grants: Vec::from_iter(app.grants.clone()),
            optional: app.optional,
            conduits: Vec::from_iter(app.conduits.clone()),
        };
        self.app.iter().map(app).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn committed_distros_load() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let distros = root.join("distros");
        let names = crate::board::names(&distros).unwrap();
        assert!(names.contains(&"dev".to_string()), "{names:?}");
        let fixture = root.join("system-tests/distros/two-apps.toml");
        for path in names.iter().map(|name| distros.join(format!("{name}.toml"))).chain([fixture]) {
            for app in Distro::load(&path).unwrap().app.values() {
                crate::licences::read(&app.licences, &path, &root).unwrap();
            }
        }
    }

    /// The logo is beside the profile; one that the shell couldn't show is refused, saying why.
    #[test]
    fn a_distros_logo_is_a_picture_that_the_shell_can_show() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/qdboot-test-logo");
        fs::create_dir_all(&dir).unwrap();
        let logo = |file: &[u8]| {
            fs::write(dir.join("logo.png"), file).unwrap();
            fs::write(dir.join("distro.toml"), "logo = \"logo.png\"").unwrap();
            Distro::load(&dir.join("distro.toml")).unwrap().logo().map_err(|e| e.to_string())
        };
        let png = |depth, bytes| {
            let mut file = Vec::new();
            let mut png = png::Encoder::new(&mut file, 2, 1);
            png.set_depth(depth);
            png.write_header().unwrap().write_image_data(&[255; 4][..bytes]).unwrap();
            file
        };
        let good = png(png::BitDepth::Eight, 2);
        assert_eq!(logo(&good).unwrap(), Some(good));
        assert!(logo(&png(png::BitDepth::Sixteen, 4)).unwrap_err().contains("has not 8 bits a channel"));
        assert!(logo(b"<svg/>").unwrap_err().ends_with("logo.png: not a PNG"));
        assert_eq!(Distro::parse("").unwrap().logo().unwrap(), None);
    }

    /// The sounds that an app brings are in a folder beside the profile. Nothing else may be there.
    #[test]
    fn an_app_brings_sounds() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/qdboot-test-sounds");
        let _ = fs::remove_dir_all(&dir);
        for app in ["a", "b"] {
            fs::create_dir_all(dir.join(app)).unwrap();
        }
        let app = |app| format!("[app.{app}]\npackage = \"p\"\ngrants = [\"say\"]\nsounds = \"{app}\"\n");
        fs::write(dir.join("distro.toml"), app("a") + &app("b")).unwrap();
        let name = "0a".repeat(32);
        let sounds = || Distro::load(&dir.join("distro.toml")).unwrap().sounds().map_err(|e| e.to_string());
        let [file, other] = ["a", "b"].map(|app| dir.join(app).join(&name));
        fs::write(&file, [1, 0]).unwrap();
        assert!(sounds().unwrap_err().ends_with("b: there are none"));
        for sound in [vec![1, 0], vec![0; apps::SOUND_MAX]] {
            fs::write(&file, &sound).unwrap();
            fs::write(&other, &sound).unwrap();
            assert_eq!(sounds().unwrap(), BTreeMap::from([(name.clone(), sound)]));
        }
        for none in [vec![], vec![1], vec![0; apps::SOUND_MAX + 2]] {
            fs::write(&file, none).unwrap();
            assert!(sounds().unwrap_err().ends_with("is no sound of up to 15 s"));
        }
        fs::write(&other, [1, 0]).unwrap();
        fs::write(&file, [2, 0]).unwrap();
        assert!(sounds().unwrap_err().ends_with("is another sound than that of another app"));
        fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(&other, &file).unwrap();
        assert!(sounds().unwrap_err().ends_with("is no file"));
        fs::remove_file(&file).unwrap();
        fs::write(dir.join("a/README"), "").unwrap();
        assert!(sounds().unwrap_err().ends_with("a: README is not the name of a sound"));
        fs::remove_dir_all(dir.join("a")).unwrap();
        assert!(sounds().is_err());
    }

    /// The manifest has the apps in name order, each grant once, optional only if
    /// said so; or the profile is refused, saying why.
    #[test]
    fn a_distro_declares_apps_and_their_grants() {
        let app = |name: &str, grants: &str| format!("[app.{name}]\npackage = \"p\"\ngrants = [{grants}]\n");
        let ok = [
            (String::new(), ""),
            (app("ui", "\"display\", \"input\""), "ui: display input"),
            (
                app("vos", "\"power\", \"power\"") + &app("ui", "\"input\", \"display\""),
                "ui: display input; vos: power",
            ),
            (app("a", "\"power\"") + &app("b", "\"power\""), "a: power; b: power"),
            (app("vos", "\"power\"") + "optional = true\n" + &app("ui", ""), "ui:; vos: power optional"),
            (app("ui", "") + "conduits = [\"vos\"]\n" + &app("vos", ""), "ui: conduit vos; vos:"),
            (
                app("ui", "") + "conduits = [\"vos\", \"vos\"]\n" + &app("vos", "") + "conduits = [\"ui\"]\n",
                "ui: conduit vos; vos: conduit ui",
            ),
        ];
        for (text, expected) in ok {
            let manifest = Distro::parse(&text).unwrap().manifest();
            let grants = |app: &apps::App| app.grants.iter().map(|g| format!(" {g}")).collect::<String>();
            let optional = |app: &apps::App| if app.optional { " optional" } else { "" };
            let conduits = |app: &apps::App| app.conduits.iter().map(|c| format!(" conduit {c}")).collect::<String>();
            let got: Vec<_> = manifest
                .iter()
                .map(|app| format!("{}:{}{}{}", app.name, grants(app), optional(app), conduits(app)))
                .collect();
            assert_eq!(got.join("; "), expected, "{text}");
        }
        let refused = [
            (
                app("a", "\"display\"") + &app("b", "\"display\", \"power\""),
                "apps a, b hold `display`: one app at most",
            ),
            (app("a", "\"input\"") + &app("b", "") + &app("c", "\"input\""), "apps a, c hold `input`"),
            (
                app("a", "\"microphone\"") + &app("b", "\"microphone\", \"speaker\""),
                "apps a, b hold `microphone`: one app at most",
            ),
            (app("a", "\"root\""), "unknown variant `root`"),
            (app("A", ""), "\"A\" is not an app name"),
            (app("a.b", ""), "unknown field `b`"),
            (app("a", "") + "optional = \"yes\"\n", "invalid type: string \"yes\", expected a boolean"),
            (app("a", "") + "musl = \"yes\"\n", "invalid type: string \"yes\", expected a boolean"),
            (app("a", "") + "essential = true\n", "unknown field `essential`"),
            (app("a", "") + "conduits = [\"a\"]\n", "app a names a conduit to itself"),
            (app("a", "") + "conduits = [\"b\"]\n", "app a names a conduit to b, which is no app"),
            (app("a", "") + "conduits = [\"B\"]\n", "\"B\" is not an app name"),
            ("user = \"qdos-user-test\"\n".into(), "unknown field `user`"),
        ];
        for (text, error) in refused {
            let e = Distro::parse(&text).err().unwrap();
            assert!(e.contains(error), "{text}: {e}");
        }
    }
}
