//! The files of an app's pictures over a conduit: those its document names, each once, as fast as
//! the shell takes them.

use std::collections::VecDeque;

use s4_protocol::{
    Close, Direction, Document, FlowCredit, FlowData, FlowId, FlowOffer, FlowSpec, Framing, LaneOffer, Ordering,
    Reliability, ResourceOffer, Route,
};
use s4_rui::{File, NodeBuilder, Picture, extension};

use super::*;
use crate::{AHEAD_BYTES, AHEAD_FILES, VIEW_FILES, VIEW_PIXELS};

/// A PNG's start, which says how large it is, and bytes up to `length`, as `seed` has them.
fn file([width, height]: [u32; 2], length: usize, seed: u8) -> Vec<u8> {
    let sides = [width, height].map(u32::to_be_bytes).concat();
    let mut file = [b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR", &sides[..]].concat();
    file.extend((file.len()..length).map(|at| (at / 251) as u8 ^ at as u8 ^ seed));
    file
}

/// Pictures by the names of what they show, each of which a button takes away.
#[derive(Clone)]
struct Album(Vec<(&'static str, Picture)>);

impl Album {
    fn new<const N: usize>(files: [(&'static str, &[u8]); N]) -> Album {
        Album(files.map(|(name, file)| (name, Picture::png(file).unwrap())).into())
    }
}

impl App for Album {
    type Message = &'static str;

    fn view(&self, _context: &ViewContext) -> View<&'static str> {
        View::new(
            self.0.iter().fold(view::column(), |page, (name, picture)| {
                page.child(view::image(*name, picture)).button(*name, *name)
            }),
        )
    }

    fn update(&mut self, name: &'static str, _cx: &mut Cx<&'static str>) {
        self.0.retain(|(of, _)| *of != name);
    }
}

/// One picture, and at each press the other.
struct Turns([Picture; 2]);

impl App for Turns {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> View<()> {
        View::new(view::column().child(view::image("a bean", &self.0[0])).button("Next", ()))
    }

    fn update(&mut self, _: (), _cx: &mut Cx<()>) {
        self.0.swap(0, 1);
    }
}

/// Turns `server` and takes what `client` is sent until neither has anything more: the files that
/// came.
pub fn files(client: &mut Client, server: &mut Server) -> Vec<Vec<u8>> {
    let (mut files, mut idle) = (Vec::new(), 0);
    while idle < 3 {
        turn(server);
        idle += 1;
        loop {
            let there = |client: &Client| {
                poll(&mut [PollFd::new(client, PollFlags::IN)], Some(&Timespec::default())).unwrap() > 0
            };
            if !there(client) {
                break;
            }
            idle = 0;
            match client.try_recv().unwrap() {
                Some(Received::Picture { picture, bytes: Bytes(file) }) => {
                    assert_eq!(Picture::png(&file).unwrap().reference(), picture);
                    files.push(file);
                }
                Some(Received::File { name, bytes: Bytes(file) }) => {
                    assert_eq!(models::name(&file), name);
                    files.push(file);
                }
                _ => {}
            }
        }
    }
    files
}

/// Each picture the document names comes whole, and once, though it names one twice, or goes on to
/// name it; what it names later comes too, and a new session gets all again.
#[test]
fn the_pictures_a_document_names_come_once() {
    let [small, large, largest] = [30, 200_000, 1 << 20].map(|length| file([64, 48], length, 0));
    let pictures = [("a bean", &small[..]), ("a pea", &large), ("a leek", &largest), ("the bean", &small)];
    let (mut client, mut server) = connect(Album::new(pictures));
    assert!(files(&mut client, &mut server) == [&small[..], &large, &largest]);
    for name in ["a pea", "a bean"] {
        press(&mut client, name);
        assert!(files(&mut client, &mut server).is_empty());
    }

    let (socket, view) = pair();
    let mut client = shell(socket);
    server.reconnect(view).unwrap();
    assert!(files(&mut client, &mut server) == [&largest[..], &small]);
}

/// A picture the app takes away while its file is on its way comes to its end.
#[test]
fn a_picture_that_goes_meanwhile_harms_nothing() {
    let [pea, leek] = [1, 2].map(|seed| file([64, 48], 300_000, seed));
    for turns in 0..12 {
        let (mut client, mut server) = connect(Album::new([("a pea", &pea), ("a leek", &leek)]));
        turn(&mut server);
        until(&mut client, |client| client.drawing().is_some());
        for _ in 0..turns {
            turn(&mut server);
            let _ = client.try_recv().unwrap();
        }
        press(&mut client, "a pea");
        assert!(files(&mut client, &mut server).contains(&leek), "{turns}");
    }
}

/// A picture that a button takes away and brings back.
struct Blinks(Picture, bool);

impl App for Blinks {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> View<()> {
        let picture = if self.1 { view::row().child(view::image("a bean", &self.0)) } else { view::row() };
        View::new(view::column().child(picture).button("blink", ()))
    }

    fn update(&mut self, _: (), _cx: &mut Cx<()>) {
        self.1 = !self.1;
    }
}

/// A picture that goes and comes back before the app is told that its file is taken still comes.
#[test]
fn a_picture_that_is_soon_back_comes() {
    let bean = file([64, 48], 90, 0);
    let (mut client, mut server) = connect(Blinks(Picture::png(&bean).unwrap(), true));
    turn(&mut server);
    until(&mut client, |client| client.drawing().is_some());
    for _ in 0..2 {
        press(&mut client, "blink");
    }
    for _ in 0..2 {
        turn(&mut server);
    }
    assert!(files(&mut client, &mut server) == [bean]);
}

/// Past the pictures that the shell takes at once, one comes as another goes.
#[test]
fn a_picture_that_goes_gives_its_place_to_another() {
    let most = usize::from(VIEW_FILES);
    let all: Vec<_> = (1..).take(most + 2).map(|width| file([width, 48], 90, 0)).collect();
    let picture = |file: &Vec<u8>| Picture::png(file).unwrap();
    let names = ["a bean", "a pea"].into_iter().chain(iter::repeat("a leek"));
    let (mut client, mut server) = connect(Album(names.zip(all.iter().map(picture)).collect()));
    assert!(files(&mut client, &mut server) == all[..most]);
    for (name, next) in [("a bean", most), ("a pea", most + 1)] {
        press(&mut client, name);
        assert!(files(&mut client, &mut server) == all[next..=next]);
    }
}

/// A picture may be all that a view has room for, and another as large then takes its place.
#[test]
fn the_largest_picture_gives_its_place_to_another() {
    let [bean, pea] = [1, 2].map(|seed| file([2048, (VIEW_PIXELS / 2048) as u32], 1 << 20, seed));
    let (mut client, mut server) = connect(Turns([&bean, &pea].map(|file| Picture::png(file).unwrap())));
    for file in [&bean, &pea, &bean] {
        assert!(files(&mut client, &mut server) == [&file[..]]);
        press(&mut client, "Next");
    }
}

/// The shell takes no picture of too many bytes, nor one that has no room among the others' pixels;
/// the others come all the same. It does not come once another goes.
#[test]
fn a_picture_over_the_limits_is_refused() {
    let half = [2048, (VIEW_PIXELS / 2 / 2048) as u32];
    let [heavy, one, other] = [((1 << 20) + 1, 0), (90, 1), (90, 2)].map(|(n, seed)| file(half, n, seed));
    let small = file([1, 1], 90, 3);
    let pictures = [("heavy", &heavy[..]), ("one", &one), ("other", &other), ("small", &small)];
    let (mut client, mut server) = connect(Album::new(pictures));
    assert!(files(&mut client, &mut server) == [&one[..], &other]);
    press(&mut client, "one");
    assert!(files(&mut client, &mut server).is_empty());
}

/// A page passes a picture on its way: the answer to a press comes before the end of a large file.
#[test]
fn a_page_does_not_wait_for_a_file() {
    let (leek, bean) = (file([64, 48], 1 << 20, 0), file([64, 48], 90, 1));
    let (mut client, mut server) = connect(Album::new([("a leek", &leek), ("a bean", &bean)]));
    let mut came = Vec::new();
    for _ in 0..8 {
        turn(&mut server);
        came.extend(take(&mut client));
    }
    assert_eq!(came, [Received::Document], "the leek is on its way");
    press(&mut client, "a bean");
    for _ in 0..1000 {
        turn(&mut server);
        came.extend(take(&mut client));
        if came.len() == 3 {
            break;
        }
    }
    assert_eq!(came.len(), 3);
    assert_eq!(came[1], Received::Document);
    assert!(matches!(&came[2], Received::Picture { bytes: Bytes(file), .. } if *file == leek));
}

/// The shell and an app driven by hand, whose document names the pictures of `files`.
fn naming<const N: usize>(files: [&[u8]; N]) -> (Client, Script) {
    let mut root = core("s4.column", 1);
    root.children.extend((2..).zip(files).map(|(node, file)| {
        let mut image = core("s4.image", node);
        image.props.insert("alt".into(), "a bean".into());
        image.props.insert("picture".into(), Picture::png(file).unwrap().reference().into());
        image
    }));
    script_of(Document {
        document: 1,
        route: Route::root(),
        revision: 1,
        input_ack: 0,
        root: Box::new(root),
        focus: None,
    })
}

/// The offer of `file` as `resource`.
fn offer(resource: u64, file: &[u8]) -> ResourceOffer {
    ResourceOffer {
        resource,
        kind: extension().resources[0].clone(),
        media_type: "image/png".into(),
        length: Some(file.len() as u64),
        digest: Some(Picture::png(file).unwrap().reference().digest),
    }
}

/// The next message the shell sent, if any.
fn said(script: &Script) -> Option<Message> {
    script.0.try_recv().unwrap().map(|frame| decode(&frame.0, LIMITS).unwrap())
}

/// Offers `offer`: whether the shell takes it.
fn takes(client: &mut Client, script: &Script, offer: ResourceOffer) -> bool {
    let resource = offer.resource;
    script.say(&Message::ResourceOffer(offer));
    assert_eq!(client.try_recv().unwrap(), None);
    let Some(Message::ResourceAccept(answer)) = said(script) else { panic!("no answer") };
    assert_eq!(answer.resource, resource);
    answer.accepted
}

/// Opens `flow` of the bytes of `resource`: the credit the shell gives at first, if it takes it.
fn opens(client: &mut Client, script: &Script, flow: FlowId, resource: u64) -> Option<u32> {
    let spec = FlowSpec {
        kind: extension().flows[1].clone(),
        direction: Direction::ServerToClient,
        framing: Framing::Bytes,
        reliability: Reliability::Reliable,
        ordering: Ordering::Ordered,
        priority: 2,
        media_type: "image/png".into(),
        max_chunk: LIMITS.max_flow_chunk,
    };
    let lanes = vec![LaneOffer { binding: Identifier::new(CONTROL_LANE).unwrap(), parameters: Value::Null }];
    let parameters = Value::object([("resource".into(), Value::from(resource))]);
    script.say(&Message::FlowOffer(FlowOffer { flow, spec, parameters, lanes }));
    assert_eq!(client.try_recv().unwrap(), None);
    let Some(Message::FlowAccept(answer)) = said(script) else { panic!("no answer") };
    assert_eq!(answer.flow, flow);
    Some(answer.selection?.initial_credit)
}

/// Sends `bytes` over the flow 1 at `sequence`: what the shell makes of them.
fn sends(client: &mut Client, script: &Script, sequence: u64, bytes: &[u8]) -> Result<Option<Received>, Error> {
    script.say(&Message::FlowData(FlowData { flow: 1, sequence, bytes: bytes.to_vec() }));
    client.try_recv()
}

fn closes(client: &mut Client, script: &Script, code: u16) -> Result<Option<Received>, Error> {
    script.say(&Message::FlowClose(Close { id: 1, code, reason: "complete".into() }));
    client.try_recv()
}

/// Of what an app offers, the shell takes only a picture that its document names, a PNG of a length
/// and of sides it may have; and of two offers of it the last alone.
#[test]
fn the_shell_takes_what_the_document_names() {
    let [bean, pea] = [1, 2].map(|seed| file([8, 8], 90, seed));
    let (mut client, script) = naming([&bean]);
    let named = |resource| offer(resource, &bean);
    for offer in [
        offer(1, &pea),
        ResourceOffer { digest: None, ..named(2) },
        ResourceOffer { length: None, ..named(3) },
        ResourceOffer { length: Some((1 << 20) + 1), ..named(4) },
        ResourceOffer { media_type: "image/webp".into(), ..named(5) },
    ] {
        assert!(!takes(&mut client, &script, offer));
    }
    assert!(takes(&mut client, &script, named(6)));
    assert!(takes(&mut client, &script, named(7)));
    assert!(opens(&mut client, &script, 1, 6).is_none() && opens(&mut client, &script, 2, 7).is_some());
    for (sides, taken) in [([MAX_SIDE, 1], true), ([MAX_SIDE + 1, 1], false), ([1, MAX_SIDE + 1], false)] {
        let long = file(sides, 90, 0);
        let (mut client, script) = naming([&long]);
        assert_eq!(takes(&mut client, &script, offer(1, &long)), taken, "{sides:?}");
    }
}

/// The shell gives credit for the file's length, and for 64 KiB on their way at most; it asks for
/// more once half of them came.
#[test]
fn credit_goes_with_what_came() {
    let file = file([8, 8], 100_000, 0);
    let (mut client, script) = naming([&file]);
    assert!(takes(&mut client, &script, offer(1, &file)));
    assert_eq!(opens(&mut client, &script, 1, 1), Some(64 << 10));
    let credit = |bytes| Some(Message::FlowCredit(FlowCredit { flow: 1, bytes }));
    let (chunks, credits) = ([20_000, 20_000, 32_000, 28_000], [None, credit(100_000 - (64 << 10)), None, None]);
    let mut at = 0;
    for ((sequence, length), given) in (0..).zip(chunks).zip(credits) {
        assert_eq!(sends(&mut client, &script, sequence, &file[at..at + length]).unwrap(), None);
        assert_eq!(said(&script), given, "chunk {sequence}");
        at += length;
    }
    let picture = Picture::png(&file).unwrap().reference();
    assert_eq!(closes(&mut client, &script, 0).unwrap(), Some(Received::Picture { picture, bytes: Bytes(file) }));
}

/// Files come one after another: else an app could have the shell keep all but the last byte of each.
#[test]
fn the_shell_takes_one_file_at_a_time() {
    let [bean, pea] = [1, 2].map(|seed| file([8, 8], 90, seed));
    let (mut client, script) = naming([&bean, &pea]);
    assert!([(1, &bean), (2, &pea)].iter().all(|(id, file)| takes(&mut client, &script, offer(*id, file))));
    assert_eq!(opens(&mut client, &script, 1, 1), Some(90));
    assert_eq!(opens(&mut client, &script, 2, 2), None);
    sends(&mut client, &script, 0, &bean).unwrap();
    assert!(matches!(closes(&mut client, &script, 0), Ok(Some(Received::Picture { .. }))));
    assert_eq!(opens(&mut client, &script, 3, 2), Some(90));
}

/// A file that is not what its offer says, or not whole, ends the session, and so do bytes past its
/// credit; one the app says it can't send is forgotten, and may be offered again.
#[test]
fn a_file_is_what_its_offer_says() {
    let (bean, pea) = (file([8, 8], 90, 1), file([8, 8], 90, 2));
    let sent = |bytes: &[u8]| {
        let (mut client, script) = naming([&bean]);
        assert!(takes(&mut client, &script, offer(1, &bean)));
        assert_eq!(opens(&mut client, &script, 1, 1), Some(90));
        let sent = sends(&mut client, &script, 0, bytes);
        (client, script, sent)
    };
    for bytes in [&pea[..], &bean[..89]] {
        let (mut client, script, sent) = sent(bytes);
        assert_eq!(sent.unwrap(), None);
        assert!(matches!(closes(&mut client, &script, 0), Err(Error::Protocol(_))));
    }
    assert!(matches!(sent(&[&bean[..], &[0]].concat()).2, Err(Error::Protocol(_))));
    let (mut client, script, _) = sent(&bean[..9]);
    assert_eq!(closes(&mut client, &script, 1).unwrap(), None);
    assert!(takes(&mut client, &script, offer(2, &bean)));
}

/// Datagrams at either side along a session with a file: random bytes, and the other side's frames
/// changed. Taking them never panics.
#[test]
fn arbitrary_datagrams_with_files_never_panic() {
    let [bean, pea] = [1, 2].map(|seed| file([8, 8], 200, seed));
    let album = Album::new([("a bean", &bean), ("a pea", &pea)]);
    let mut session = Relayed::new(album.clone());
    let came: Vec<Received> = (0..12).flat_map(|_| session.step()).collect();
    assert_eq!(came.iter().filter(|came| matches!(came, Received::Picture { .. })).count(), 2);
    press(&mut session.client, "a bean");
    session.step();
    hostile_at_the_shell(&session.from_app);
    hostile_at_the_app(&session.from_shell, || album.clone());
}

/// What its world names, as a button goes on: things of a file each, and bodies of a file each ahead.
struct Ahead(VecDeque<[Vec<File>; 2]>);

impl App for Ahead {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> View<()> {
        let body = |file: &File| extension::node("qdos.thing", 1).unwrap().optional().files([file.clone()]);
        let [things, ahead] = &self.0[0];
        let things = things.iter().map(|file| body(file).prop("pose", Value::Null));
        let world = things.chain(ahead.iter().map(body)).fold(without_floor().unwrap(), NodeBuilder::child);
        View::new(view::column().button("next", ()).child(world))
    }

    fn update(&mut self, _next: (), _cx: &mut Cx<()>) {
        self.0.pop_front();
    }
}

/// The files that come as an app's world names one after the other of `all`.
fn come<const N: usize>(all: [[&[Vec<u8>]; 2]; N]) -> [Vec<Vec<u8>>; N] {
    let named = |files: &[Vec<u8>]| files.iter().map(|file| File::new(file.clone(), "")).collect();
    let (shell, view) = pair();
    let mut client = Client::connect(shell, VIEWPORT, Offers { world: true, ..Offers::default() }).unwrap();
    let mut server = Server::new(view, Ahead(all.map(|both| both.map(named)).into())).unwrap();
    std::array::from_fn(|nth| {
        if nth > 0 {
            press(&mut client, "next");
        }
        files(&mut client, &mut server)
    })
}

/// Of what is named ahead so many files come at the most, and the others leave their room to what things need. One that
/// did not come does so only after a view without it, whatever needs it.
#[test]
fn so_many_files_come_ahead() {
    let most = usize::from(AHEAD_FILES);
    let others = usize::from(VIEW_FILES) - most;
    let all: Vec<_> = (0..others + most + 9).map(|nth| nth.to_le_bytes().to_vec()).collect();
    let (things, ahead) = all.split_at(others);
    let late = &ahead[most..=most];
    let came = come([[&things[..1], ahead], [things, ahead], [late, ahead], [things, &[]], [late, &[]]]);
    assert!(came[0] == [&things[..1], &ahead[..most]].concat() && came[1] == things[1..]);
    assert!(came[2].is_empty() && came[4] == late);
}

/// What things had counts as it is named ahead, and none of it goes: past the files of a view those of new things wait
/// until it names fewer.
#[test]
fn what_went_leaves_its_room_once_it_is_named_no_longer() {
    let all: Vec<_> = (0..usize::from(VIEW_FILES) + 9).map(|nth| nth.to_le_bytes().to_vec()).collect();
    let (had, new) = all.split_at(200);
    let room = usize::from(VIEW_FILES) - had.len();
    let came = come([[had, &[]], [new, had], [new, &[]]]);
    assert!(came[0] == had && came[1] == new[..room] && came[2] == new[room..]);
}

/// And so many bytes, which take nothing from what things need.
#[test]
fn so_many_bytes_come_ahead() {
    let all: Vec<_> = (0..19).map(|nth| vec![nth; 1 << 20]).collect();
    let (things, ahead) = all.split_at(2);
    let most = (AHEAD_BYTES >> 20) as usize;
    let came = come([[&things[..1], ahead], [things, ahead]]);
    assert!(came[0] == [&things[..1], &ahead[..most]].concat() && came[1] == things[1..]);
}
