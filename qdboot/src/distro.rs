//! Distro profiles, `distros/<name>.toml` or a file kept elsewhere: which apps an image
//! runs and what each may use. An image is a board and a distro.

use crate::{apk::Name, board::RelativePath};
use qdos::apps::{self, Grant};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

/// A distro profile. A key it does not know is an error, as in a board profile.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Distro {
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
    /// The licences its program ships with, such as a font's it draws with: files of
    /// the source tree, packed at `/usr/share/licenses/<name>/`, each by its file name.
    #[serde(default)]
    pub licences: Vec<RelativePath>,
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
        for program in distro.app.values_mut().flat_map(|app| &mut app.program) {
            *program = profile.with_file_name(&*program);
        }
        Ok(distro)
    }

    /// Refused if its manifest would be one the daemon does not run.
    fn parse(text: &str) -> Result<Distro, String> {
        let distro: Distro = toml::from_str(text).map_err(|e| e.to_string())?;
        apps::check(&distro.manifest()).map_err(|e| e.to_string())?;
        Ok(distro)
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
            Distro::load(&path).unwrap();
        }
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
            (app("a", "\"network\""), "unknown variant `network`"),
            (app("A", ""), "\"A\" is not an app name"),
            (app("a.b", ""), "unknown field `b`"),
            (app("a", "") + "optional = \"yes\"\n", "invalid type: string \"yes\", expected a boolean"),
            (app("a", "") + "musl = \"yes\"\n", "invalid type: string \"yes\", expected a boolean"),
            (app("a", "") + "essential = true\n", "unknown field `essential`"),
            (app("a", "") + "licences = [\"/etc/passwd\"]\n", "/etc/passwd is not a plain relative path"),
            (app("a", "") + "licences = [\"../OFL.txt\"]\n", "../OFL.txt is not a plain relative path"),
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
