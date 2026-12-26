//! A file that the user chooses in their desktop's own dialog, which its portal opens
//! (`org.freedesktop.portal.FileChooser`), a notice that their desktop shows, and whether they want
//! less motion, over the bus of the user's session.
//!
//! The bus is the user's own, and is believed. But any program of the session may send to this one
//! over it, so what comes is read only as far as this:
//!
//! - **Whose it is.** The bus writes on every message who sent it, by a name of its own for each
//!   connection, which it gives to no other afterwards. It is asked once which connection has the
//!   portal's name: the call goes to that one, and only its answer to this call counts. If it
//!   leaves the bus, that is the end: another that takes the portal's name knows nothing of the
//!   call. Once anything fails on the connection, or a message is too long, nothing more is read
//!   from it, as it could be from within a message.
//! - **What it is.** Nothing but this crate reads what comes, from its raw bytes ([`wire`]): each
//!   length is checked, and there is a limit to how long a message is and how deep values in it are
//!   in each other. Of a header, the fields that D-Bus has are read, each of its own type and at
//!   most once, and any other is stepped over by its type; a message whose header is not so is
//!   dropped. Of all that the answer tells, only how it went and the first file's address are
//!   taken.
//! - **Where the file is.** Only a path on this machine is taken.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod bus;
mod wire;

use std::{
    env,
    error::Error,
    ffi::OsString,
    os::unix::ffi::OsStringExt,
    path::PathBuf,
    time::{Duration, Instant},
};

use percent_encoding::percent_decode_str;

use bus::{BUS, Bus};
use wire::{Message, Reader};

/// The portal's name on the bus.
const PORTAL: &str = "org.freedesktop.portal.Desktop";
/// What shows notices, by its name on the bus.
const NOTICES: &str = "org.freedesktop.Notifications";
/// How long either may take, but for a dialog. It may have to start first.
const SOON: Duration = Duration::from_secs(5);

pub type Failure = Box<dyn Error + Send + Sync>;
pub type Result<T, E = Failure> = std::result::Result<T, E>;

/// Has the user choose a file whose name ends in one of `endings`, or any if there are none, in a
/// dialog with this `title`: where it is, or `None` if they chose none. It waits for them for as
/// long as the file is `wanted`; after that, within a second, the dialog closes and this fails.
/// It fails too where there is no portal, or it has no such dialog.
pub fn choose(title: &str, endings: &[String], wanted: impl Fn() -> bool) -> Result<Option<PathBuf>> {
    choose_on(&addresses(), title, endings, wanted)
}

/// Has the desktop show a notice by the `program`, as when it can't open its window and nobody sees
/// what it prints. In the `text` a `<` or `&` may begin markup. It fails if nothing has shown it
/// within 5 s.
pub fn notice(program: &str, text: &str) -> Result<()> {
    let until = Instant::now() + SOON;
    notice_on(&addresses(), program, text, || Instant::now() < until)
}

/// Whether the user has their desktop show less motion. It fails if nothing has said so within 5 s, or
/// the desktop doesn't know.
pub fn wants_less_motion() -> Result<bool> {
    let until = Instant::now() + SOON;
    wants_less_motion_on(&addresses(), || Instant::now() < until)
}

/// Where the bus of the user's session is.
fn addresses() -> String {
    env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default()
}

fn notice_on(addresses: &str, program: &str, text: &str, wanted: impl Fn() -> bool) -> Result<()> {
    let mut bus = Bus::connect(addresses, wanted)?;
    bus.ask("Hello", "", |_| {})?;
    let to = [NOTICES, "/org/freedesktop/Notifications", NOTICES];
    let call = bus.call(to, "Notify", "susssasa{sv}i", |call| {
        call.text(program);
        // In place of no other, and without an icon.
        call.number(0);
        call.text("");
        call.text(program);
        call.text(text);
        // Nothing to press, nothing more to tell, and it stays until the user closes it.
        call.number(0);
        call.array(|_| {});
        call.number(0);
    })?;
    // Whoever says so: nothing hangs on it but whether this is over.
    bus.wait(|message| match message.kind {
        _ if message.answers != Some(call) => None,
        wire::REPLY => Some(Ok(())),
        wire::ERROR => Some(Err(message.failed())),
        _ => None,
    })?
}

fn wants_less_motion_on(addresses: &str, wanted: impl Fn() -> bool) -> Result<bool> {
    let mut bus = Bus::connect(addresses, wanted)?;
    bus.ask("Hello", "", |_| {})?;
    // Not every portal knows the standard's key yet; GNOME's own is the older one.
    let less = setting(&mut bus, "org.freedesktop.appearance", "reduced-motion", "u").map(|less| less == 1);
    less.or_else(|_| Ok(setting(&mut bus, "org.gnome.desktop.interface", "enable-animations", "b")? == 0))
}

/// What the desktop's `key` of these settings is, of a type that is a number: `b` or `u`.
fn setting<W: Fn() -> bool>(bus: &mut Bus<W>, settings: &str, key: &str, is: &str) -> Result<u32> {
    let portal = [PORTAL, "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings"];
    let call = bus.call(portal, "ReadOne", "ss", |call| {
        call.text(settings);
        call.text(key);
    })?;
    // Whoever says so: only how much moves hangs on it.
    bus.wait(|mut message| match message.kind {
        _ if message.answers != Some(call) => None,
        wire::REPLY => {
            let is_number = message.types == "v" && message.body.types() == Some(is);
            let says = is_number.then(|| message.body.number()).flatten();
            Some(says.ok_or_else(|| "the desktop's answer is malformed".into()))
        }
        wire::ERROR => Some(Err(message.failed())),
        _ => None,
    })?
}

/// Chooses it by the portal on the bus at one of the `addresses`. As the connection ends, the portal
/// closes the dialog that it has open for it.
fn choose_on(addresses: &str, title: &str, endings: &[String], wanted: impl Fn() -> bool) -> Result<Option<PathBuf>> {
    let mut bus = Bus::connect(addresses, wanted)?;
    let own = bus.ask("Hello", "", |_| {})?.ok_or("the bus gives no name")?;
    // It may not run yet; or run, but not be the bus's to start; or not be there, as the next says.
    let _ = bus.ask("StartServiceByName", "su", |call| {
        call.text(PORTAL);
        call.number(0);
    });
    let portal = bus.ask("GetNameOwner", "s", |call| call.text(PORTAL))?.ok_or("the bus names no portal")?;
    // Before the call, so that neither its answer nor the portal's end is missed.
    for signal in [
        format!("type='signal',sender='{portal}',interface='org.freedesktop.portal.Request',member='Response'"),
        format!("type='signal',sender='{BUS}',member='NameOwnerChanged',arg0='{portal}'"),
    ] {
        bus.ask("AddMatch", "s", |call| call.text(&signal))?;
    }

    // The portal answers from this path.
    let path =
        format!("/org/freedesktop/portal/desktop/request/{}/file", own.trim_start_matches(':').replace('.', "_"));
    let chooser = [&portal, "/org/freedesktop/portal/desktop", "org.freedesktop.portal.FileChooser"];
    let call = bus.call(chooser, "OpenFile", "ssa{sv}", |call| {
        // For no window by its name: the dialog stands by itself.
        call.text("");
        call.text(title);
        call.array(|options| {
            options.entry("handle_token", "s");
            options.text("file");
            if !endings.is_empty() {
                options.entry("filters", "a(sa(us))");
                options.array(|filters| {
                    filters.text(&endings.iter().map(|ending| format!(".{ending}")).collect::<Vec<_>>().join(", "));
                    filters.array(|patterns| {
                        // Most dialogs tell `TXT` from `txt`.
                        for ending in endings.iter().flat_map(|ending| [ending.clone(), ending.to_uppercase()]) {
                            patterns.align(8);
                            // By a pattern of its name.
                            patterns.number(0);
                            patterns.text(&format!("*.{ending}"));
                        }
                    });
                });
            }
        });
    })?;

    let (portal, path) = (Some(&*portal), Some(&*path));
    bus.wait(|message| match (message.kind, message.member) {
        (wire::SIGNAL, Some("Response")) if message.sender == portal && message.path == path => Some(chosen(message)),
        (wire::SIGNAL, Some("NameOwnerChanged")) if message.sender == Some(BUS) => {
            Some(Err("the desktop's portal has gone".into()))
        }
        (wire::ERROR, _) if [portal, Some(BUS)].contains(&message.sender) && message.answers == Some(call) => {
            Some(Err(message.failed()))
        }
        _ => None,
    })?
}

/// The file in the portal's `answer`, if the user chose one.
fn chosen(answer: Message<'_>) -> Result<Option<PathBuf>> {
    let told = (answer.types == "ua{sv}").then(|| read(answer.body)).flatten();
    let (how, file) = told.ok_or("the portal's answer is malformed")?;
    match how {
        0 => {
            let file = file.ok_or("the portal's answer has no file")?;
            path(file).map(Some).ok_or_else(|| "the file chosen is not on this machine".into())
        }
        1 => Ok(None),
        _ => Err("the dialog closed by itself".into()),
    }
}

/// How it went, by a number, and the first of the files' addresses, if there are any: they are the
/// strings under `uris` in what else the answer tells by name.
fn read(mut answer: Reader<'_>) -> Option<(u32, Option<&str>)> {
    let how = answer.number()?;
    let mut file = None;
    let mut told = answer.array(8)?;
    while !told.is_read() {
        told.align(8)?;
        match (told.text()?, told.types()?) {
            ("uris", "as") => {
                let mut uris = told.array(4)?;
                while !uris.is_read() {
                    file = file.or(Some(uris.text()?));
                }
            }
            (_, types) => told.skip(types)?,
        }
    }
    answer.is_read().then_some((how, file))
}

/// The path that a `file:` address of this machine stands for.
fn path(uri: &str) -> Option<PathBuf> {
    let path = uri.strip_prefix("file://")?;
    let path = path.strip_prefix("localhost").unwrap_or(path);
    let path = path.starts_with('/').then(|| percent_decode_str(path).collect::<Vec<u8>>())?;
    (!path.contains(&0)).then(|| OsString::from_vec(path).into())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        os::{
            linux::net::SocketAddrExt,
            unix::net::{SocketAddr, UnixListener, UnixStream},
        },
        path::Path,
        process,
        sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
        thread,
        time::{Duration, Instant},
    };

    use bus::MOST;
    use wire::{ERROR, HEAD, REPLY, SIGNAL, Writer};

    /// This connection's own name on the bus, the portal's, and a stranger's.
    const OWN: &str = ":1.7";
    const OWNER: &str = ":1.3";
    const STRANGER: &str = ":1.9";
    const PATH: &str = "/org/freedesktop/portal/desktop/request/1_7/file";
    const PEAS: &str = "file:///home/robin/peas.txt";
    const FORGED: &str = "file:///home/robin/forged";

    /// A field of a header, whose value is text.
    fn field(fields: &mut Writer, code: u8, text: &str) {
        fields.field(code, if code == 1 { "o" } else { "s" });
        fields.text(text);
    }

    /// A message with these fields in its header, a `body` of values of these `types`, and the
    /// `sender` last, as the bus adds it.
    fn message(kind: u8, sender: &str, fields: impl FnOnce(&mut Writer), types: &str, body: &[u8]) -> Vec<u8> {
        let mut message = Writer(vec![b'l', kind, 0, 1]);
        message.number(body.len() as u32);
        message.number(9);
        message.array(|all| {
            fields(all);
            all.field(8, "g");
            all.types(types);
            field(all, 7, sender);
        });
        message.align(8);
        message.0.extend(body);
        message.0
    }

    /// The number of a call.
    fn number(call: &[u8]) -> u32 {
        u32::from_le_bytes(call[8..12].try_into().unwrap())
    }

    /// An answer to the call of this number, with a `text`, by the name of an error or without one.
    pub fn reply(call: u32, sender: &str, error: Option<&str>, text: Option<&str>) -> Vec<u8> {
        let fields = |fields: &mut Writer| {
            fields.field(5, "u");
            fields.number(call);
            error.iter().for_each(|error| field(fields, 4, error));
        };
        let mut body = Writer::default();
        text.iter().for_each(|text| body.text(text));
        message(if error.is_some() { ERROR } else { REPLY }, sender, fields, text.map_or("", |_| "s"), &body.0)
    }

    fn fails(call: u32, sender: &str) -> Vec<u8> {
        reply(call, sender, Some("org.example.No"), None)
    }

    fn response(fields: &mut Writer, path: &str) {
        field(fields, 1, path);
        field(fields, 2, "org.freedesktop.portal.Request");
        field(fields, 3, "Response");
    }

    fn answer(sender: &str, path: &str, body: &[u8]) -> Vec<u8> {
        message(SIGNAL, sender, |fields| response(fields, path), "ua{sv}", body)
    }

    /// What an answer tells by a name: its type, and what writes it.
    type Told<'a> = (&'a str, &'a str, &'a dyn Fn(&mut Writer));

    /// The body of an answer: `how` it went, and what else is `told`.
    fn body(how: u32, told: &[Told]) -> Vec<u8> {
        let mut body = Writer::default();
        body.number(how);
        body.array(|all| {
            for (name, types, write) in told {
                all.entry(name, types);
                write(all);
            }
        });
        body.0
    }

    fn uris(how: u32, uris: &[&str]) -> Vec<u8> {
        body(how, &[("uris", "as", &|told| texts(told, uris))])
    }

    fn texts(told: &mut Writer, texts: &[&str]) {
        let mut all = Writer::default();
        texts.iter().for_each(|text| all.text(text));
        told.number(all.0.len() as u32);
        told.0.extend(all.0);
    }

    /// The bus says that `name` has gone, or `sender` does.
    fn gone(sender: &str, name: &str) -> Vec<u8> {
        let mut body = Writer::default();
        [name, name, ""].iter().for_each(|text| body.text(text));
        message(SIGNAL, sender, |fields| field(fields, 3, "NameOwnerChanged"), "sss", &body.0)
    }

    fn receive(socket: &mut UnixStream) -> Option<Vec<u8>> {
        let mut call = vec![0; HEAD];
        socket.read_exact(&mut call).ok()?;
        call.resize(wire::len(&call).unwrap(), 0);
        socket.read_exact(&mut call[HEAD..]).ok()?;
        Some(call)
    }

    /// The addresses of a bus that is in this process: as the portal is called, or what shows notices,
    /// it sends what `calls` gives for that call. If that is nothing, there is no portal.
    fn a_bus(calls: impl Fn(&[u8]) -> Vec<Vec<u8>> + Send + 'static) -> String {
        static BUSES: AtomicU32 = AtomicU32::new(0);
        let name = format!("qdos-portal-{}-{}", process::id(), BUSES.fetch_add(1, Relaxed));
        let bus = UnixListener::bind_addr(&SocketAddr::from_abstract_name(&name).unwrap()).unwrap();
        thread::spawn(move || {
            let (mut app, _) = bus.accept().unwrap();
            for (says, reply) in [("\0AUTH EXTERNAL\r\n", "DATA\r\n"), ("DATA\r\n", "OK 0\r\n"), ("BEGIN\r\n", "")] {
                let mut said = vec![0; says.len()];
                app.read_exact(&mut said).unwrap();
                assert_eq!(str::from_utf8(&said), Ok(says));
                app.write_all(reply.as_bytes()).unwrap();
            }
            while let Some(call) = receive(&mut app) {
                let (method, id) = (Message::of(&call).unwrap().member.unwrap(), number(&call));
                let replies = match method {
                    "OpenFile" | "Notify" | "ReadOne" => calls(&call),
                    "StartServiceByName" => vec![fails(id, BUS)],
                    "GetNameOwner" if calls(&call).is_empty() => vec![fails(id, BUS)],
                    // Neither a stranger's word counts, nor what the bus says to another call.
                    "GetNameOwner" => vec![
                        reply(id, STRANGER, None, Some(STRANGER)),
                        fails(id, STRANGER),
                        reply(id + 1, BUS, None, Some(STRANGER)),
                        fails(id + 1, BUS),
                        reply(id, BUS, None, Some(OWNER)),
                    ],
                    "Hello" => vec![reply(id, BUS, None, Some(OWN))],
                    _ => vec![reply(id, BUS, None, None)],
                };
                // It may be gone.
                let _ = replies.iter().try_for_each(|reply| app.write_all(reply));
            }
        });
        format!("tcp:host=localhost;unix:path=/none;unix:guid=1,abstract={}", name.replace('-', "%2d"))
    }

    /// What a user chooses on such a bus. The file is wanted for 20 s at most.
    fn chosen_on(
        endings: &[&str],
        calls: impl Fn(&[u8]) -> Vec<Vec<u8>> + Send + 'static,
        wanted: impl Fn() -> bool,
    ) -> Result<Option<PathBuf>> {
        let endings: Vec<_> = endings.iter().map(|ending| ending.to_string()).collect();
        let until = Instant::now() + Duration::from_secs(20);
        choose_on(&a_bus(calls), "A file for the notes", &endings, || Instant::now() < until && wanted())
    }

    /// As the portal is called, it answers so.
    fn answered(answers: impl Fn(&[u8]) -> Vec<Vec<u8>> + Send + 'static) -> Result<Option<PathBuf>> {
        chosen_on(&[], answers, || true)
    }

    fn peas() -> Option<PathBuf> {
        Some("/home/robin/peas.txt".into())
    }

    /// The dialog says what it is for and which files to show, and is asked of the portal itself,
    /// by its own name on the bus; and the file chosen in it comes.
    #[test]
    fn a_file_is_chosen_among_those_wanted() {
        for (endings, kinds) in
            [(&[][..], None), (&["txt", "md"], Some((".txt, .md", ["*.txt", "*.TXT", "*.md", "*.MD"])))]
        {
            let calls = move |call: &[u8]| {
                let Message { member, types, mut body, .. } = Message::of(call).unwrap();
                if member == Some("OpenFile") {
                    assert!(call.windows(13).any(|field| field == b"\x06\x01s\0\x04\0\0\0:1.3\0"));
                    assert_eq!(types, "ssa{sv}");
                    assert_eq!([body.text(), body.text()], [Some(""), Some("A file for the notes")]);
                    let mut options = body.array(8).unwrap();
                    assert_eq!([options.text(), options.types()], [Some("handle_token"), Some("s")]);
                    assert_eq!(options.text(), Some("file"));
                    if let Some((name, kinds)) = kinds {
                        options.align(8).unwrap();
                        assert_eq!([options.text(), options.types()], [Some("filters"), Some("a(sa(us))")]);
                        let mut shown = options.array(8).unwrap();
                        assert_eq!(shown.text(), Some(name));
                        let mut patterns = shown.array(8).unwrap();
                        for kind in kinds {
                            patterns.align(8).unwrap();
                            assert_eq!((patterns.number(), patterns.text()), (Some(0), Some(kind)));
                        }
                        assert!(patterns.is_read() && shown.is_read());
                    }
                    assert!(options.is_read() && body.is_read());
                }
                // The portal's reply to the call says nothing yet.
                vec![reply(number(call), OWNER, None, Some(PATH)), answer(OWNER, PATH, &uris(0, &[PEAS]))]
            };
            assert_eq!(chosen_on(endings, calls, || true).unwrap(), peas());
        }
    }

    #[test]
    fn no_file_is_chosen() {
        assert_eq!(answered(|_| vec![answer(OWNER, PATH, &uris(1, &[]))]).unwrap(), None);
    }

    /// A stranger's answer with a field that no one knows, as a bus may pass it on: a struct of
    /// bytes that would be the portal's name as the sender, and a field that covers the true one, to
    /// a reader that is off by the one byte of padding before it.
    fn hidden_sender() -> Vec<u8> {
        let fields = |fields: &mut Writer| {
            field(fields, 1, PATH);
            field(fields, 3, "Response");
            field(fields, 2, "org.freedesktop.portal.Request");
            assert_eq!(fields.0.len() % 8, 7);
            fields.field(98, &format!("({})", "y".repeat(95)));
            fields.align(8);
            let within = fields.0.len();
            field(fields, 7, OWNER);
            field(fields, 4, "a.b.c.d");
            fields.0.push(99);
            fields.types("ay");
            fields.number(120);
            fields.0.resize(within + 95, 0);
        };
        message(SIGNAL, STRANGER, fields, "ua{sv}", &uris(0, &[FORGED]))
    }

    /// Whatever else is on the bus can't answer for the portal: not from its own name, not even
    /// if it has come to have the portal's; nor does the portal's answer to another call count.
    #[test]
    fn only_the_portal_answers() {
        let answers = |call: &[u8]| {
            let forged = |sender| answer(sender, PATH, &uris(0, &[FORGED]));
            let mut called = forged(OWNER);
            called[1] = 1;
            let twice = |fields: &mut Writer| {
                response(fields, PATH);
                field(fields, 7, OWNER);
            };
            vec![
                forged(STRANGER),
                forged(PORTAL),
                hidden_sender(),
                message(SIGNAL, STRANGER, twice, "ua{sv}", &uris(0, &[FORGED])),
                fails(number(call), STRANGER),
                fails(number(call) - 1, OWNER),
                gone(STRANGER, OWNER),
                answer(OWNER, &PATH.replace("file", "other"), &uris(0, &[FORGED])),
                called,
                answer(OWNER, PATH, &uris(0, &[PEAS])),
            ]
        };
        assert_eq!(answered(answers).unwrap(), peas());
    }

    /// Where no file can be chosen, it says so rather than wait.
    #[test]
    fn a_portal_that_fails_is_told_of() {
        type Answers = fn(&[u8]) -> Vec<Vec<u8>>;
        let calls: [(Answers, &str); 6] = [
            (|_| vec![], "org.example.No"),
            (|call| vec![fails(number(call), OWNER)], "org.example.No"),
            (|call| vec![fails(number(call), BUS)], "org.example.No"),
            (|_| vec![answer(OWNER, PATH, &uris(2, &[]))], "the dialog closed by itself"),
            // Another has its name by the time the user has chosen.
            (|_| vec![gone(BUS, OWNER), answer(STRANGER, PATH, &uris(0, &[PEAS]))], "the desktop's portal has gone"),
            (|_| vec![answer(OWNER, PATH, &[0; MOST])], "a message on the bus is too long"),
        ];
        for (answers, why) in calls {
            assert_eq!(answered(answers).unwrap_err().to_string(), why);
        }
        assert!(choose_on("", "A file for the notes", &[], || true).is_err(), "no bus");
    }

    /// An app that has ended leaves no dialog behind.
    #[test]
    fn a_dialog_closes_once_no_file_is_wanted() {
        static OPENS: AtomicBool = AtomicBool::new(false);
        let answers = |call: &[u8]| {
            OPENS.store(Message::of(call).unwrap().member == Some("OpenFile"), Relaxed);
            vec![reply(number(call), OWNER, None, Some(PATH))]
        };
        let ended = chosen_on(&[], answers, || !OPENS.load(Relaxed));
        assert_eq!(ended.unwrap_err().to_string(), "it is no longer wanted");
    }

    /// It is asked of the portal's settings, by the standard's key and then by GNOME's; and what is no answer to either
    /// is an error.
    #[test]
    fn a_desktop_says_whether_less_moves() {
        type Says = Option<(&'static str, u32)>;
        let says = |standard: Says, gnome: Says| {
            let calls = move |call: &[u8]| {
                let Message { types: asks, mut body, .. } = Message::of(call).unwrap();
                assert_eq!(asks, "ss");
                let id = self::number(call);
                let says = match [body.text(), body.text()].map(Option::unwrap) {
                    ["org.freedesktop.appearance", "reduced-motion"] => standard,
                    ["org.gnome.desktop.interface", "enable-animations"] => gnome,
                    other => panic!("{other:?}"),
                };
                let Some((types, number)) = says else { return vec![fails(id, OWNER)] };
                let mut value = Writer::default();
                value.types(types);
                value.align(4);
                value.number(number);
                let answers = |fields: &mut Writer| {
                    fields.field(5, "u");
                    fields.number(id);
                };
                vec![reply(id + 1, OWNER, None, None), message(REPLY, OWNER, answers, "v", &value.0)]
            };
            let until = Instant::now() + SOON;
            wants_less_motion_on(&a_bus(calls), || Instant::now() < until).map_err(|e| e.to_string())
        };
        assert_eq!([0, 1, 2].map(|number| says(Some(("u", number)), None)), [Ok(false), Ok(true), Ok(false)]);
        // The standard's counts, if there is one.
        assert_eq!(says(Some(("u", 1)), Some(("b", 1))), Ok(true));
        assert_eq!([0, 1].map(|number| says(None, Some(("b", number)))), [Ok(true), Ok(false)]);
        assert_eq!(says(Some(("i", 1)), Some(("u", 0))), Err("the desktop's answer is malformed".into()));
        assert_eq!(says(None, None), Err("org.example.No".into()));
        assert!(wants_less_motion_on("", || true).is_err(), "no bus");
    }

    /// It says whose it is and what the matter is, and stays; and one that isn't shown is an error.
    #[test]
    fn a_notice_is_shown_until_it_is_closed() {
        let shown = |answers: fn(u32) -> Vec<u8>| {
            let calls = move |call: &[u8]| {
                let Message { types, mut body, .. } = Message::of(call).unwrap();
                assert!(call.windows(NOTICES.len()).any(|name| name == NOTICES.as_bytes()));
                assert_eq!(types, "susssasa{sv}i");
                assert_eq!((body.text(), body.number(), body.text()), (Some("Notes"), Some(0), Some("")));
                assert_eq!([body.text(), body.text()], [Some("Notes"), Some("No screen")]);
                assert!(body.array(4).unwrap().is_read() && body.array(8).unwrap().is_read());
                assert_eq!((body.number(), body.is_read()), (Some(0), true));
                vec![reply(number(call) + 1, STRANGER, None, None), answers(number(call))]
            };
            let until = Instant::now() + SOON;
            notice_on(&a_bus(calls), "Notes", "No screen", || Instant::now() < until).map_err(|e| e.to_string())
        };
        assert_eq!(shown(|call| reply(call, STRANGER, None, None)), Ok(()));
        assert_eq!(shown(|call| fails(call, BUS)), Err("org.example.No".into()));
        assert!(notice_on("", "Notes", "No screen", || true).is_err(), "no bus");
    }

    /// What an answer with this body, said to be of these `types`, comes to.
    fn read_as(types: &str, body: &[u8]) -> Result<Option<PathBuf>, String> {
        let answer = message(SIGNAL, OWNER, |_| {}, types, body);
        chosen(Message::of(&answer).unwrap()).map_err(|e| e.to_string())
    }

    /// An answer that tells more, of all kinds, gives the file too.
    #[test]
    fn a_file_is_found_among_what_else_is_told() {
        for name in ["a", "zzzz"] {
            let more = |told: &mut Writer| {
                told.align(8);
                told.0.extend([7, 0]);
                told.0.extend(300_u16.to_le_bytes());
                told.number(1);
                told.0.extend((1_u64 << 40).to_le_bytes());
                told.types("a{sv}");
            };
            let bytes = |told: &mut Writer| {
                told.number(3);
                told.0.extend([1, 2, 3]);
            };
            let nested = |told: &mut Writer| {
                told.types("(sv)");
                told.align(8);
                told.text("seeds");
                told.types("u");
                told.number(7);
            };
            let choices = |told: &mut Writer| told.array(|all| all.0.extend([0xff; 5]));
            let found = |told: &mut Writer| texts(told, &[PEAS, "file:///other"]);
            let told: [Told; 5] = [
                (name, "(yqbtg)", &more),
                ("bytes", "ay", &bytes),
                ("nested", "v", &nested),
                ("choices", "a(sa{s(ua(ss))})", &choices),
                ("uris", "as", &found),
            ];
            assert_eq!(read_as("ua{sv}", &body(0, &told)), Ok(peas()));
            let last_first: Vec<_> = told.into_iter().rev().collect();
            assert_eq!(read_as("ua{sv}", &body(0, &last_first)), Ok(peas()));
        }
    }

    /// An answer that is cut off, or goes on after its end, is an error, and so is one of other
    /// types. Whichever of its bytes is changed, nothing panics.
    #[test]
    fn a_malformed_answer_is_an_error() {
        let read = |body: &[u8]| read_as("ua{sv}", body);
        let mut whole = uris(0, &[PEAS, PEAS]);
        assert_eq!(read(&whole), Ok(peas()));
        for len in 0..whole.len() {
            assert!(read(&whole[..len]).is_err(), "{len}");
        }
        assert!(read(&[&whole[..], &[0]].concat()).is_err());
        // The lengths of the whole, of its first name, of the files and of the first of them.
        for at in [4, 8, 20, 24] {
            for len in [1 << 10, 1 << 31, u32::MAX] {
                let mut long = whole.clone();
                long[at..at + 4].copy_from_slice(&len.to_le_bytes());
                assert!(read(&long).is_err(), "{len} at {at}");
            }
        }
        for at in 0..whole.len() {
            for byte in 0..=u8::MAX {
                let mut changed = whole.clone();
                changed[at] = byte;
                let _ = read(&changed);
            }
        }
        for types in ["s", "y", "", "ss", "aa", "(s", "a", "a{", "z", "é"] {
            assert!(read(&body(0, &[("uris", types, &|told| told.text(PEAS))])).is_err(), "{types}");
        }
        // Empty arrays, but for the last five, which are of no type that there is.
        let told = |types| read_as("ua{sv}", &body(1, &[("seeds", types, &|told| told.array(|_| {}))]));
        for types in ["a{sv}", "a{s(ua(ss))}"] {
            assert_eq!(told(types), Ok(None), "{types}");
        }
        for (types, is_one) in [("(s)", true), ("(s}", false), ("(sv)", true), ("{sv}", false)] {
            let told = |told: &mut Writer| {
                told.align(8);
                told.text("peas");
                if types.contains('v') {
                    told.types("y");
                    told.0.push(7);
                }
            };
            assert_eq!(read_as("ua{sv}", &body(1, &[("seeds", types, &told)])).is_ok(), is_one, "{types}");
        }
        for types in ["a(s}", "a{s)", "a()", "a{s}", "a{svv}"] {
            assert!(told(types).is_err(), "{types}");
        }
        assert!(read(&uris(0, &[])).is_err() && read(&uris(0, &["notes"])).is_err());
        assert!(read(&body(0, &[("urls", "as", &|told| texts(told, &[PEAS]))])).is_err());
        for types in ["", "u", "ua{ss}", "ua{sv}u"] {
            assert!(read_as(types, &whole).is_err(), "{types}");
        }
        // The zero after the last address.
        *whole.last_mut().unwrap() = b'a';
        assert!(read(&whole).is_err());
    }

    /// Values in each other are followed as deep as eight, however deep they are: with variants
    /// alone, or with structs around each.
    #[test]
    fn a_deep_answer_is_an_error() {
        let nested = |types: &str, times| {
            let nest = |told: &mut Writer| {
                for _ in 0..times {
                    told.types(types);
                    if types.starts_with('(') {
                        told.align(8);
                    }
                }
                told.types("y");
                told.0.push(7);
            };
            read_as("ua{sv}", &body(1, &[("seeds", "v", &nest)]))
        };
        for (types, least, most) in [("v", 6, 21_000), ("(v)", 3, 8_000), ("((((v))))", 1, 4_000)] {
            assert_eq!(nested(types, least), Ok(None));
            for times in [least + 1, most] {
                assert_eq!(nested(types, times), Err("the portal's answer is malformed".into()));
            }
        }
    }

    /// A real bus takes this for one of its own, and tells who the portal is. It opens nothing.
    #[test]
    #[ignore = "needs the bus of a desktop's session"]
    fn a_real_bus_is_understood() {
        let mut bus = Bus::connect(&env::var("DBUS_SESSION_BUS_ADDRESS").unwrap(), || true).unwrap();
        let names = [("Hello", None), ("GetNameOwner", Some(PORTAL))].map(|(method, of)| {
            let types = if of.is_some() { "s" } else { "" };
            bus.ask(method, types, |call| of.iter().for_each(|of| call.text(of))).unwrap().unwrap()
        });
        assert!(names.iter().all(|name| name.starts_with(':')) && names[0] != names[1], "{names:?}");
    }

    #[test]
    fn only_a_path_on_this_machine_is_taken() {
        for (uri, is) in [
            (PEAS, Some("/home/robin/peas.txt")),
            ("file://localhost/peas.txt", Some("/peas.txt")),
            ("file:///two%20rows%25/Gr%C3%B6%C3%9Fe", Some("/two rows%/Größe")),
            ("file:///100%", Some("/100%")),
            ("file:///peas%00.txt", None),
            ("file://greenhouse/peas.txt", None),
            ("file://localhosts/peas.txt", None),
            ("file:peas.txt", None),
            ("file://", None),
            ("/peas.txt", None),
            ("https://example.org/peas.txt", None),
            ("", None),
        ] {
            assert_eq!(path(uri).as_deref(), is.map(Path::new), "{uri}");
        }
    }
}
