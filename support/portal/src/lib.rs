//! A file that the user chooses in their desktop's own dialog, which its portal opens
//! (`org.freedesktop.portal.FileChooser`), over the bus of the user's session.
//!
//! Any program of the session may send to this one, so what comes is read only as far as this:
//!
//! - **Whose it is.** The bus writes the sender on every message. The portal is the one
//!   connection that has the portal's name as it is asked, by the unique name that the bus gave
//!   it, and gives to no other after it. The call goes to that one, and only its answer counts,
//!   and only to this call. If it leaves the bus, that is the end: another that takes the
//!   portal's name knows nothing of the call.
//! - **What it is.** An answer is short, and is read here, from its raw bytes ([`body`]), with
//!   each length checked and a limit to how deep values are in each other. Of all that it tells,
//!   only how it went and the first file's address are taken.
//! - **Where the file is.** Only a path on this machine is taken.
//!
//! `rustbus`, which receives the messages, is not of the kind that this repository asks for where
//! others' bytes are read: it has `unsafe` code, and in a body it can read past the end, and call
//! itself without a limit. So it reads no body here but the bus's reply to the Hello. It does read
//! each message's header, where only the depth of what is nested in a field that it doesn't know
//! has no limit; the bus has one, and passes on no deeper header.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod body;

use std::{
    collections::HashMap, error::Error, ffi::OsString, os::unix::ffi::OsStringExt, path::PathBuf, time::Duration,
};

use percent_encoding::percent_decode_str;
use rustbus::{
    DuplexConn, Marshal, MessageBuilder, MessageType, Signature,
    connection::{self, Timeout},
    get_session_bus_path,
    message_builder::MarshalledMessage,
};

use body::Body;

/// The names of the bus itself, which no one else on it can have, and of the portal.
const BUS: &str = "org.freedesktop.DBus";
const PORTAL: &str = "org.freedesktop.portal.Desktop";

/// How often it is asked whether the file is still wanted, while the user chooses.
const TICK: Duration = Duration::from_secs(1);
/// The most bytes in an answer: one file, and a few words on how it was chosen.
const MOST: usize = 64 << 10;
/// How deep values in it may be in each other: twice as deep as what portals tell of a file.
const DEEPEST: usize = 8;

pub type Result<T, E = Box<dyn Error + Send + Sync>> = std::result::Result<T, E>;

/// Has the user choose a file whose name ends in one of `endings`, or any if there are none, in a
/// dialog with this `title`: where it is, or `None` if they chose none. It waits for them for as
/// long as the file is `wanted`; after that, within a second, the dialog closes and this fails.
/// It fails too where there is no portal, or it has no such dialog.
pub fn choose(title: &str, endings: &[String], wanted: impl Fn() -> bool) -> Result<Option<PathBuf>> {
    // Without the descriptors that messages may carry: none comes.
    let bus = DuplexConn::connect_to_bus(get_session_bus_path()?, false)?;
    Bus { bus, wanted }.choose(title, endings)
}

/// A connection to the bus. As it is dropped, the portal closes the dialog that it has open for it.
struct Bus<W> {
    bus: DuplexConn,
    wanted: W,
}

/// The value of an option of the call.
#[derive(Marshal, Signature)]
enum Value {
    Text(String),
    /// Each a name, and what files are of it: by a pattern of their names, if its number is 0.
    Kinds(Vec<(String, Vec<(u32, String)>)>),
}

impl<W: Fn() -> bool> Bus<W> {
    fn choose(&mut self, title: &str, endings: &[String]) -> Result<Option<PathBuf>> {
        let own = self.bus.send_hello(Timeout::Infinite)?;
        // It may not run yet; or run, but not be the bus's to start; or not be there, as the next says.
        let _ = self.ask("StartServiceByName", |call| call.body.push_param2(PORTAL, 0_u32));
        let owner = self.ask("GetNameOwner", |call| call.body.push_param(PORTAL))?;
        let portal = Body::of(&owner, "s").and_then(|mut owner| owner.text()).ok_or("the bus names no portal")?;
        // Before the call, so that neither its answer nor the portal's end is missed.
        for signal in [
            format!("type='signal',sender='{portal}',interface='org.freedesktop.portal.Request',member='Response'"),
            format!("type='signal',sender='{BUS}',member='NameOwnerChanged',arg0='{portal}'"),
        ] {
            self.ask("AddMatch", |call| call.body.push_param(signal))?;
        }

        // The portal answers from this path.
        let path =
            format!("/org/freedesktop/portal/desktop/request/{}/file", own.trim_start_matches(':').replace('.', "_"));
        let mut options = HashMap::from([("handle_token", Value::Text("file".into()))]);
        if !endings.is_empty() {
            // Most dialogs tell `TXT` from `txt`.
            let either = |ending: &String| [(0, format!("*.{ending}")), (0, format!("*.{}", ending.to_uppercase()))];
            let name = endings.iter().map(|ending| format!(".{ending}")).collect::<Vec<_>>().join(", ");
            options.insert("filters", Value::Kinds(vec![(name, endings.iter().flat_map(either).collect())]));
        }
        let mut call = MessageBuilder::new()
            .call("OpenFile")
            .with_interface("org.freedesktop.portal.FileChooser")
            .on("/org/freedesktop/portal/desktop")
            .at(portal)
            .build();
        // For no window by its name: the dialog stands by itself.
        call.body.push_param3("", title, options)?;
        let call = self.bus.send.send_message_write_all(&call)?;

        loop {
            let message = self.next()?;
            let head = &message.dynheader;
            let from = |name: &str| head.sender.as_deref() == Some(name);
            let member = head.member.as_deref();
            match message.typ {
                MessageType::Signal
                    if from(portal) && member == Some("Response") && head.object.as_ref() == Some(&path) =>
                {
                    return chosen(&message);
                }
                MessageType::Signal if from(BUS) && member == Some("NameOwnerChanged") => {
                    return Err("the desktop's portal has gone".into());
                }
                MessageType::Error if (from(portal) || from(BUS)) && head.response_serial == Some(call) => {
                    return Err(failed(&message));
                }
                _ => {}
            }
        }
    }

    /// The bus's own reply to a call of its `method`, whose arguments `with` adds.
    fn ask<E: Error + Send + Sync + 'static>(
        &mut self,
        method: &str,
        with: impl FnOnce(&mut MarshalledMessage) -> Result<(), E>,
    ) -> Result<MarshalledMessage> {
        let mut call =
            MessageBuilder::new().call(method).with_interface(BUS).on("/org/freedesktop/DBus").at(BUS).build();
        with(&mut call)?;
        let call = self.bus.send.send_message_write_all(&call)?;
        loop {
            let message = self.next()?;
            let head = &message.dynheader;
            if head.sender.as_deref() == Some(BUS) && head.response_serial == Some(call) {
                return if message.typ == MessageType::Reply { Ok(message) } else { Err(failed(&message)) };
            }
        }
    }

    /// The next message, whoever sent it.
    fn next(&mut self) -> Result<MarshalledMessage> {
        while (self.wanted)() {
            match self.bus.recv.get_next_message(Timeout::Duration(TICK)) {
                Err(connection::Error::TimedOut) => {}
                got => return Ok(got?),
            }
        }
        Err("the file is no longer wanted".into())
    }
}

/// Why a call failed, by the name of the error alone.
fn failed(message: &MarshalledMessage) -> Box<dyn Error + Send + Sync> {
    message.dynheader.error_name.as_deref().unwrap_or("no reply").into()
}

/// The file in the portal's answer, if the user chose one.
fn chosen(answer: &MarshalledMessage) -> Result<Option<PathBuf>> {
    if answer.get_buf().len() > MOST {
        return Err("the portal's answer is too long".into());
    }
    let (how, file) = Body::of(answer, "ua{sv}").and_then(read).ok_or("the portal's answer is malformed")?;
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
fn read(mut answer: Body<'_>) -> Option<(u32, Option<&str>)> {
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
            (_, types) => told.skip(types, DEEPEST)?,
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
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        os::{
            linux::net::SocketAddrExt,
            unix::net::{SocketAddr, UnixListener, UnixStream},
        },
        path::Path,
        process,
        sync::atomic::{AtomicU32, Ordering},
        thread,
    };

    use nix::sys::socket::UnixAddr;
    use rustbus::{
        ByteOrder,
        message_builder::MarshalledMessageBody,
        wire::{
            marshal::marshal,
            unmarshal::{self, traits::Variant},
        },
    };

    /// This connection's own name on the bus, the portal's, and a stranger's.
    const OWN: &str = ":1.7";
    const OWNER: &str = ":1.3";
    const STRANGER: &str = ":1.9";
    const PATH: &str = "/org/freedesktop/portal/desktop/request/1_7/file";
    const PEAS: &str = "file:///home/robin/peas.txt";

    /// What may stand in an answer.
    #[derive(Marshal, Signature)]
    enum Told {
        Uris(Vec<String>),
        Uri(String),
        Number(u32),
        Bytes(Vec<u8>),
        Kinds(Vec<(String, Vec<(u32, String)>)>),
        More((bool, u8, u64)),
    }

    fn receive(socket: &mut UnixStream) -> Option<MarshalledMessage> {
        let mut bytes = vec![0; 16];
        socket.read_exact(&mut bytes).ok()?;
        let (_, header) = unmarshal::unmarshal_header(&bytes, 0).unwrap();
        let fields = u32::from_le_bytes(bytes[12..].try_into().unwrap()).next_multiple_of(8);
        bytes.resize((16 + fields + header.body_len) as usize, 0);
        socket.read_exact(&mut bytes[16..]).ok()?;
        let (used, fields) = unmarshal::unmarshal_dynamic_header(&header, &bytes, 12).unwrap();
        Some(unmarshal::unmarshal_next_message(&header, fields, &bytes, 12 + used).unwrap().1)
    }

    /// Sends `message` with the two fields of its header that `rustbus` leaves out, as only a bus
    /// writes the one, and an error has the other.
    fn send(socket: &mut UnixStream, message: &MarshalledMessage) {
        let mut bytes = vec![];
        marshal(message, 1, &mut bytes).unwrap();
        let fields = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
        bytes.truncate(16 + fields as usize);
        for (field, text) in [(7, &message.dynheader.sender), (4, &message.dynheader.error_name)] {
            let Some(text) = text else { continue };
            bytes.resize(bytes.len().next_multiple_of(8), 0);
            bytes.extend([field, 1, b's', 0]);
            bytes.extend((text.len() as u32).to_le_bytes());
            bytes.extend(text.as_bytes());
            bytes.push(0);
        }
        let fields = bytes.len() as u32 - 16;
        bytes[12..16].copy_from_slice(&fields.to_le_bytes());
        bytes.resize(bytes.len().next_multiple_of(8), 0);
        bytes.extend(message.get_buf());
        // It may be gone.
        let _ = socket.write_all(&bytes);
    }

    fn from(sender: &str, mut message: MarshalledMessage) -> MarshalledMessage {
        message.dynheader.sender = Some(sender.into());
        message
    }

    fn error(call: &MarshalledMessage) -> MarshalledMessage {
        let mut error = call.dynheader.make_error_response("org.example.No", None);
        error.typ = MessageType::Error;
        error
    }

    /// An answer to a call from `path`, with `how` it went and `told` under a `name`.
    fn answer(path: &str, how: u32, name: &str, told: Told) -> MarshalledMessage {
        let mut answer =
            MessageBuilder::new().signal("org.freedesktop.portal.Request", "Response", path).to(OWN).build();
        answer.body.push_param2(how, HashMap::from([(name, told)])).unwrap();
        answer
    }

    fn uris(uris: &[&str]) -> Told {
        Told::Uris(uris.iter().map(|uri| uri.to_string()).collect())
    }

    /// The bus says that `name` has gone.
    fn gone(name: &str) -> MarshalledMessage {
        let mut gone = MessageBuilder::new().signal(BUS, "NameOwnerChanged", "/org/freedesktop/DBus").build();
        gone.body.push_param3(name, name, "").unwrap();
        from(BUS, gone)
    }

    /// A user who chooses, on a bus of their own that is in this process: as the portal is called
    /// it sends what `calls` gives for that call. If that is nothing, there is no portal.
    fn chosen_on(
        endings: &[&str],
        mut calls: impl FnMut(&MarshalledMessage) -> Vec<MarshalledMessage> + Send + 'static,
        wanted: impl Fn() -> bool,
    ) -> Result<Option<PathBuf>> {
        static BUSES: AtomicU32 = AtomicU32::new(0);
        let name = format!("qdos-portal-{}-{}", process::id(), BUSES.fetch_add(1, Ordering::Relaxed));
        let bus = UnixListener::bind_addr(&SocketAddr::from_abstract_name(&name).unwrap()).unwrap();
        thread::spawn(move || {
            let (mut app, _) = bus.accept().unwrap();
            for (line, reply) in [("\0AUTH EXTERNAL ", "OK 0\r\n"), ("BEGIN\r\n", "")] {
                let mut said = String::new();
                while !said.ends_with('\n') {
                    let mut byte = [0];
                    app.read_exact(&mut byte).unwrap();
                    said.push(byte[0].into());
                }
                assert!(said.starts_with(line), "{said:?}");
                app.write_all(reply.as_bytes()).unwrap();
            }
            while let Some(call) = receive(&mut app) {
                let mut reply = call.dynheader.make_response();
                let replies = match call.dynheader.member.as_deref().unwrap() {
                    "OpenFile" => calls(&call),
                    "StartServiceByName" => vec![from(BUS, error(&call))],
                    "GetNameOwner" if calls(&call).is_empty() => vec![from(BUS, error(&call))],
                    member => {
                        match member {
                            "Hello" => reply.body.push_param(OWN).unwrap(),
                            "GetNameOwner" => reply.body.push_param(OWNER).unwrap(),
                            _ => {}
                        }
                        vec![from(BUS, reply)]
                    }
                };
                replies.iter().for_each(|reply| send(&mut app, reply));
            }
        });
        let bus = DuplexConn::connect_to_bus(UnixAddr::new_abstract(name.as_bytes()).unwrap(), false).unwrap();
        let endings: Vec<_> = endings.iter().map(|ending| ending.to_string()).collect();
        Bus { bus, wanted }.choose("A file for the notes", &endings)
    }

    /// As the portal is called, it answers so.
    fn answered(
        answers: impl Fn(&MarshalledMessage) -> Vec<MarshalledMessage> + Send + 'static,
    ) -> Result<Option<PathBuf>> {
        chosen_on(&[], answers, || true)
    }

    /// The dialog says what it is for and which files to show, and is asked of the portal itself,
    /// by its own name on the bus; and the file chosen in it comes.
    #[test]
    fn a_file_is_chosen_among_those_wanted() {
        for (endings, kinds) in
            [(&[][..], None), (&["txt", "md"], Some((".txt, .md", ["*.txt", "*.TXT", "*.md", "*.MD"])))]
        {
            let calls = move |call: &MarshalledMessage| {
                if call.dynheader.member.as_deref() == Some("OpenFile") {
                    assert_eq!(call.dynheader.destination.as_deref(), Some(OWNER));
                    call.body.validate().unwrap();
                    let (_, title, options): (&str, &str, HashMap<&str, Variant>) = call.body.parser().get3().unwrap();
                    assert_eq!(title, "A file for the notes");
                    assert_eq!(options["handle_token"].get::<&str>().unwrap(), "file");
                    type Kinds<'a> = Vec<(&'a str, Vec<(u32, &'a str)>)>;
                    let shown = options.get("filters").map(|kinds| kinds.get::<Kinds>().unwrap());
                    assert_eq!(shown, kinds.map(|(name, kinds)| vec![(name, kinds.map(|kind| (0, kind)).to_vec())]));
                }
                // The portal's reply to the call says nothing yet.
                let reply = from(OWNER, call.dynheader.make_response());
                vec![reply, from(OWNER, answer(PATH, 0, "uris", uris(&[PEAS])))]
            };
            assert_eq!(chosen_on(endings, calls, || true).unwrap().as_deref(), Some(Path::new("/home/robin/peas.txt")));
        }
    }

    #[test]
    fn no_file_is_chosen() {
        let cancels = |_: &_| vec![from(OWNER, answer(PATH, 1, "uris", uris(&[])))];
        assert_eq!(answered(cancels).unwrap(), None);
    }

    /// Whatever else is on the bus can't answer for the portal: not from its own name, not even
    /// if it has come to have the portal's; nor does the portal's answer to another call count.
    #[test]
    fn only_the_portal_answers() {
        let forged = || answer(PATH, 0, "uris", uris(&["file:///home/robin/forged"]));
        let answers = move |call: &MarshalledMessage| {
            let mut called = forged();
            called.typ = MessageType::Call;
            vec![
                from(STRANGER, forged()),
                from(PORTAL, forged()),
                forged(),
                from(STRANGER, error(call)),
                from(STRANGER, gone(OWNER)),
                from(OWNER, answer(&PATH.replace("file", "other"), 0, "uris", uris(&["file:///home/robin/forged"]))),
                from(OWNER, called),
                from(OWNER, answer(PATH, 0, "uris", uris(&[PEAS]))),
            ]
        };
        assert_eq!(answered(answers).unwrap().as_deref(), Some(Path::new("/home/robin/peas.txt")));
    }

    /// Where no file can be chosen, it says so rather than wait.
    #[test]
    fn a_portal_that_fails_is_told_of() {
        type Answers = fn(&MarshalledMessage) -> Vec<MarshalledMessage>;
        let calls: [(Answers, &str); 5] = [
            (|_| vec![], "org.example.No"),
            (|call| vec![from(OWNER, error(call))], "org.example.No"),
            (|call| vec![from(BUS, error(call))], "org.example.No"),
            (|_| vec![from(OWNER, answer(PATH, 2, "uris", uris(&[])))], "the dialog closed by itself"),
            // Another has its name by the time the user has chosen.
            (
                |_| vec![gone(OWNER), from(STRANGER, answer(PATH, 0, "uris", uris(&[PEAS])))],
                "the desktop's portal has gone",
            ),
        ];
        for (answers, why) in calls {
            assert_eq!(answered(answers).unwrap_err().to_string(), why);
        }
    }

    /// An app that has ended leaves no dialog behind.
    #[test]
    fn a_dialog_closes_once_no_file_is_wanted() {
        let asked = AtomicU32::new(0);
        let wanted = || asked.fetch_add(1, Ordering::Relaxed) < 7;
        let answers = |call: &MarshalledMessage| vec![from(OWNER, call.dynheader.make_response())];
        assert!(chosen_on(&[], answers, wanted).is_err());
    }

    fn of(bytes: Vec<u8>) -> MarshalledMessage {
        let mut answer = MarshalledMessage::new();
        answer.body = MarshalledMessageBody::from_parts(bytes, vec![], "ua{sv}".into(), ByteOrder::LittleEndian);
        answer
    }

    /// An answer that tells more, of all kinds and in any order of its bytes, gives the file too.
    #[test]
    fn a_file_is_found_among_what_else_is_told() {
        for order in [ByteOrder::LittleEndian, ByteOrder::BigEndian] {
            for name in ["a", "zzzz"] {
                let mut answer = MarshalledMessage::with_byteorder(order);
                let text = || "seeds".to_string();
                let more = Told::More((true, 7, 1 << 40));
                let told = HashMap::from([
                    (name, more),
                    ("choices", Told::Kinds(vec![(text(), vec![(0, text())])])),
                    ("uris", uris(&[PEAS, "file:///other"])),
                    ("number", Told::Number(7)),
                    ("bytes", Told::Bytes(vec![1, 2, 3])),
                ]);
                answer.body.push_param2(0_u32, told).unwrap();
                assert_eq!(chosen(&answer).unwrap().as_deref(), Some(Path::new("/home/robin/peas.txt")));
            }
        }
    }

    /// An answer that is cut off, or goes on after its end, is an error, and so is one of other
    /// types. Whichever of its bytes is changed, nothing panics.
    #[test]
    fn a_malformed_answer_is_an_error() {
        let mut whole = answer(PATH, 0, "uris", uris(&[PEAS, PEAS])).get_buf().to_vec();
        assert!(chosen(&of(whole.clone())).unwrap().is_some());
        for len in 0..whole.len() {
            assert!(chosen(&of(whole[..len].to_vec())).is_err(), "{len}");
        }
        assert!(chosen(&of([&whole[..], &[0]].concat())).is_err());
        // The lengths of the whole, of its first name, of the files and of the first of them.
        for at in [4, 8, 20, 24] {
            for len in [1 << 10, 1 << 31, u32::MAX] {
                let mut long = whole.clone();
                long[at..at + 4].copy_from_slice(&len.to_le_bytes());
                assert!(chosen(&of(long)).is_err(), "{len} at {at}");
            }
        }
        for at in 0..whole.len() {
            for byte in 0..=u8::MAX {
                let mut changed = whole.clone();
                changed[at] = byte;
                let _ = chosen(&of(changed));
            }
        }
        for told in
            [Told::Uri(PEAS.into()), Told::Number(1 << 31), Told::Bytes(PEAS.into()), uris(&[]), uris(&["notes"])]
        {
            assert!(chosen(&answer(PATH, 0, "uris", told)).is_err());
        }
        assert!(chosen(&answer(PATH, 0, "urls", uris(&[PEAS]))).is_err());
        for types in ["", "u", "ua{ss}", "ua{sv}u"] {
            let mut other = MarshalledMessage::new();
            other.body =
                MarshalledMessageBody::from_parts(whole.clone(), vec![], types.into(), ByteOrder::LittleEndian);
            assert!(chosen(&other).is_err(), "{types}");
        }
        // The zero after the last address.
        *whole.last_mut().unwrap() = b'a';
        assert!(chosen(&of(whole)).is_err());
    }

    /// Values in each other are followed as deep as eight, however deep they are: with variants
    /// alone, or with structs around each.
    #[test]
    fn a_deep_answer_is_an_error() {
        let nested = |types: &[u8], times| {
            let mut whole = answer(PATH, 1, "seeds", Told::Number(0)).get_buf().to_vec();
            whole.truncate(whole.iter().rposition(|&byte| byte == b's').unwrap() + 2);
            let mut nest = |types: &[u8]| {
                whole.push(types.len() as u8);
                whole.extend(types);
                whole.push(0);
                if types.starts_with(b"(") {
                    whole.resize(whole.len().next_multiple_of(8), 0);
                }
            };
            (0..times).for_each(|_| nest(types));
            nest(b"y");
            whole.push(7);
            let told = whole.len() as u32 - 8;
            whole[4..8].copy_from_slice(&told.to_le_bytes());
            chosen(&of(whole)).map_err(|e| e.to_string())
        };
        let malformed = Err("the portal's answer is malformed".to_string());
        for (types, least, most) in [(&b"v"[..], 7, 21_000), (b"(v)", 3, 8_000), (b"((((v))))", 1, 4_000)] {
            assert_eq!(nested(types, least), Ok(None));
            assert_eq!(nested(types, least + 1), malformed);
            assert_eq!(nested(types, most), malformed);
        }
    }

    #[test]
    fn a_long_answer_is_refused() {
        let long = |len| chosen(&answer(PATH, 0, "uris", uris(&[PEAS, &"a".repeat(len)])));
        assert!(long(MOST - 200).is_ok() && long(MOST).is_err());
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
