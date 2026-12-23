//! An app that asks for files, as a `Host` runs it.

use std::io::{PipeReader, PipeWriter, Write, pipe};

use qdos::{
    FromUser, Request,
    files::{Chosen, Endings, NoFile},
};

use super::*;

/// Asks for a file, and says what is in it, or why it has none.
struct Notes {
    files: Files,
    says: String,
}

#[derive(Clone)]
enum Msg {
    Open,
    Forget,
    Got(Result<Arc<Chosen>, NoFile>),
}

impl App for Notes {
    type Message = Msg;

    fn view(&self, _: &ViewContext) -> View<Msg> {
        View::new(view::column().text(&self.says).button("open", Msg::Open).button("forget", Msg::Forget))
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<Msg>) {
        self.says = match msg {
            Msg::Open => {
                cx.effect(self.files.choose("file", Endings::new(["txt"]).unwrap(), Msg::Got));
                "waits".into()
            }
            Msg::Forget => {
                cx.cancel_effect("file");
                "forgot".into()
            }
            Msg::Got(Ok(chosen)) => {
                let text = std::io::read_to_string(PipeReader::from(chosen.fd.try_clone().unwrap())).unwrap();
                format!("{}: {text}", &*chosen.name)
            }
            Msg::Got(Err(why)) => format!("{why:?}"),
        }
    }
}

/// The app's system, and a thread that serves it.
fn served() -> (SystemEnd, thread::JoinHandle<Result<(), Error>>) {
    let (app, system) = pair();
    let system = SystemEnd::try_from(system).unwrap();
    system.send(&ToUser::Hello { version: qdos::VERSION }).unwrap();
    let host = Host::new(System::connect(app).unwrap()).unwrap();
    let app = Notes { files: host.files(), says: "starts".into() };
    (system, thread::spawn(move || host.serve("shell", app)))
}

/// A shell that has the app's view, over a new conduit from the `system`.
fn sees(system: &SystemEnd) -> Client {
    let (socket, view) = pair();
    let app = "shell".to_string().try_into().unwrap();
    system.send(&ToUser::Update(Update::Conduit { app, socket: view })).unwrap();
    let mut client = shell(socket);
    until(&mut client, |client| client.documents().document().is_some());
    client
}

fn says(client: &mut Client, text: &str) {
    until(client, |client| node(client, "text", text).is_some());
}

/// The id of the next request, for a text file.
fn asked(system: &SystemEnd) -> u32 {
    let timeout = Timespec { tv_sec: 5, tv_nsec: 0 };
    loop {
        assert_eq!(poll(&mut [PollFd::new(system, PollFlags::IN)], Some(&timeout)), Ok(1), "it is not asked");
        if let FromUser::Request { id, request } = system.recv().unwrap() {
            assert_eq!(request, Request::File(Endings::new(["txt"]).unwrap()));
            return id;
        }
    }
}

fn replies(system: &SystemEnd, id: u32, file: Result<Chosen, NoFile>) {
    system.send(&ToUser::Update(Update::Reply { id, reply: Reply::File(file) })).unwrap();
}

/// A file with this `text`, and what writes to it as long as anyone could read it.
fn file(text: &str) -> (Chosen, PipeWriter) {
    let (read, mut write) = pipe().unwrap();
    write.write_all(text.as_bytes()).unwrap();
    (Chosen { name: "peas.txt".to_string().try_into().unwrap(), fd: read.into() }, write)
}

/// A press asks the system for a file, and the app gets it with its name, or why there is none.
#[test]
fn an_app_gets_the_file_that_is_chosen() {
    let (system, _) = served();
    let mut client = sees(&system);
    press(&mut client, "open");
    let (chosen, write) = file("sown in March");
    drop(write);
    replies(&system, asked(&system), Ok(chosen));
    says(&mut client, "peas.txt: sown in March");
    press(&mut client, "open");
    replies(&system, asked(&system), Err(NoFile::Cancelled));
    says(&mut client, "Cancelled");
}

/// The user goes on choosing though the shell opens the view anew, and is not asked again. What
/// they chose meanwhile comes to the app once its view is seen.
#[test]
fn a_file_outlives_the_view() {
    let (system, _) = served();
    let mut client = sees(&system);
    press(&mut client, "open");
    let id = asked(&system);
    says(&mut client, "waits");
    drop(client);
    drop(sees(&system));
    // For it to come while there is no view, though it may as well at any other time.
    thread::sleep(REST / 5);
    let (chosen, write) = file("sown in March");
    drop(write);
    replies(&system, id, Ok(chosen));
    let mut client = sees(&system);
    says(&mut client, "peas.txt: sown in March");
    // The next request is the next press's.
    assert!(matches!(system.try_recv(), Ok(None)));
}

/// An answer that comes before the shell sees the new view waits for that, at rest.
#[test]
fn a_file_waits_until_the_view_is_seen() {
    let (app, system) = pair();
    let system = SystemEnd::try_from(system).unwrap();
    system.send(&ToUser::Hello { version: qdos::VERSION }).unwrap();
    let (asks, files) = (System::connect(app).unwrap(), Files::new().unwrap());
    let (socket, view) = pair();
    let mut server = Server::new(view, Notes { files: files.clone(), says: "starts".into() }).unwrap().with(files);
    let mut client = shell(socket);
    hello(&mut client, &mut server);
    press(&mut client, "open");
    turn(&mut server);
    server.ask(&asks).unwrap();
    let (socket, view) = pair();
    server.reconnect(view).unwrap();
    server.replied(asked(&system), Reply::File(Err(NoFile::Cancelled)));
    assert_eq!(server.timeout(), None);
    turn(&mut server);
    let mut client = shell(socket);
    hello(&mut client, &mut server);
    assert!(node(&client, "text", "waits").is_some());
    assert_eq!(server.timeout(), Some(Duration::ZERO));
    turn(&mut server);
    patch(&mut client);
    assert!(node(&client, "text", "Cancelled").is_some());
}

/// A file for a request that the app made anew, or gave up, is closed and not taken for another.
#[test]
fn a_file_no_longer_wanted_is_closed() {
    let (system, _) = served();
    let mut client = sees(&system);
    let gone = |id| {
        let (chosen, write) = file("sown in March");
        replies(&system, id, Ok(chosen));
        let timeout = Timespec { tv_sec: 5, tv_nsec: 0 };
        assert_eq!(poll(&mut [PollFd::new(&write, PollFlags::empty())], Some(&timeout)), Ok(1), "it is held");
    };
    press(&mut client, "open");
    let first = asked(&system);
    press(&mut client, "open");
    let second = asked(&system);
    gone(first);
    press(&mut client, "forget");
    says(&mut client, "forgot");
    gone(second);
    press(&mut client, "open");
    says(&mut client, "waits");
    replies(&system, asked(&system), Err(NoFile::Unreadable));
    says(&mut client, "Unreadable");
}
