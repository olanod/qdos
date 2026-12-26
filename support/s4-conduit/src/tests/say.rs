//! An app that has texts said.

use speech::speaker::{KEEP_MAX, TEXT_MAX, Text};

use super::*;

/// Says texts, and shows how often it heard of them, and what last.
#[derive(Default)]
struct Talks {
    heard: usize,
    said: Option<Said>,
    /// Whether each text that it had kept is, as it heard.
    kept: Vec<Kept>,
}

#[derive(Clone)]
enum Talk {
    Say(String, Voice),
    /// So many texts at once.
    Many(usize),
    Said(Said),
    Keep(String),
    Kept(Kept),
}

const VOICES: [Voice; 5] = [Voice::Plain, Voice::Calm, Voice::Light, Voice::Deep, Voice::Thin];

impl App for Talks {
    type Message = Talk;

    fn view(&self, _: &ViewContext) -> View<Talk> {
        let page = view::column().text(format!("{}: {:?}", self.heard, self.said));
        let say = |text: &str, voice| Talk::Say(text.into(), voice);
        let page = page.button("two lines", say("Good\nmorning", Voice::Calm)).button("many", Talk::Many(5));
        let page = page.text(format!("{:?}", self.kept)).button("keep one", Talk::Keep("One".into()));
        let page = page.button("keep two", Talk::Keep("Two".into()));
        let page = page.button("keep all", Talk::Keep("x".repeat(KEEP_MAX + 1)));
        let page = page.button("too long", say(&"x".repeat(TEXT_MAX + 1), Voice::Plain));
        View::new(VOICES.iter().fold(page, |page, &voice| page.button(format!("{voice:?}"), say("Hello", voice))))
    }

    fn update(&mut self, talk: Talk, cx: &mut Cx<Talk>) {
        match talk {
            Talk::Say(text, voice) => cx.effect(say(text, voice, Talk::Said).unwrap()),
            Talk::Many(times) => {
                (0..times).for_each(|n| cx.effect(say(format!("{n}"), Voice::Plain, Talk::Said).unwrap()))
            }
            Talk::Said(said) => (self.heard, self.said) = (self.heard + 1, Some(said)),
            Talk::Keep(text) => cx.effect(keep_sound(text, Voice::Thin, Talk::Kept).unwrap()),
            Talk::Kept(kept) => self.kept.push(kept),
        }
    }
}

/// A shell that lets the app speak, or not, and its app, once its view shows.
fn talks(may: bool) -> (Client, Server) {
    let (shell, view) = pair();
    let mut client = Client::connect(shell, VIEWPORT, Offers { speech: may, ..Offers::default() }).unwrap();
    let mut server = Server::new(view, Talks::default()).unwrap();
    hello(&mut client, &mut server);
    (client, server)
}

/// Presses `button`: the texts that the shell is then to say.
fn pressed(client: &mut Client, server: &mut Server, button: &str) -> Vec<(u64, Voice, Text)> {
    press(client, button);
    turn(server);
    asked(client)
}

fn asked(client: &mut Client) -> Vec<(u64, Voice, Text)> {
    let says = |received| match received {
        Received::Say { call, voice, text } => Some((call, voice, text)),
        Received::Over { .. } => panic!("the app asks for an end"),
        _ => None,
    };
    take(client).into_iter().filter_map(says).collect()
}

/// Whether the app shows that it heard so often, and what last, once it took what it was told.
#[track_caller]
fn shows(client: &mut Client, server: &mut Server, heard: usize, said: Option<Said>) {
    turn(server);
    take(client);
    let text = format!("{heard}: {said:?}");
    assert!(node(client, "text", &text).is_some(), "not {text}");
}

#[test]
fn an_app_hears_what_came_of_its_text() {
    let (mut client, mut server) = talks(true);
    for (n, voice) in VOICES.into_iter().enumerate() {
        let said = [Said::Spoken, Said::Cut, Said::Refused][n % 3];
        let asked = pressed(&mut client, &mut server, &format!("{voice:?}"));
        let [(call, as_asked, text)] = &asked[..] else { panic!("{asked:?}") };
        assert_eq!((*as_asked, text.as_str()), (voice, "Hello"));
        client.said(*call, said).unwrap();
        shows(&mut client, &mut server, n + 1, Some(said));
    }
    let asked = pressed(&mut client, &mut server, "two lines");
    assert_eq!(asked[0].2.as_str(), "Good\nmorning");
}

/// An app hears that the sound begins, and later of its end; or, if it says another by then, only of that.
#[test]
fn an_app_hears_that_its_text_begins() {
    let (mut client, mut server) = talks(true);
    let mut begins = |ends| {
        let first = pressed(&mut client, &mut server, "Deep");
        client.said(first[0].0, Said::Begun).unwrap();
        turn(&mut server);
        let received = take(&mut client);
        let over = received.iter().find_map(|got| if let Received::Over { call } = got { Some(*call) } else { None });
        shows(&mut client, &mut server, ends, Some(Said::Begun));
        over.unwrap()
    };
    let (first, second) = (begins(1), begins(2));
    // Of the first, which the second cut.
    client.said(first, Said::Cut).unwrap();
    shows(&mut client, &mut server, 2, Some(Said::Begun));
    client.said(second, Said::Spoken).unwrap();
    shows(&mut client, &mut server, 3, Some(Said::Spoken));
}

/// Without the shell's leave none of it reaches the shell, and the app's view goes on.
#[test]
fn an_app_without_leave_is_refused() {
    let (mut client, mut server) = talks(false);
    for ends in 1..3 {
        assert_eq!(pressed(&mut client, &mut server, "Plain"), []);
        shows(&mut client, &mut server, ends, Some(Said::Refused));
    }
}

#[test]
fn a_text_that_is_too_long_is_refused() {
    let (mut client, mut server) = talks(true);
    assert_eq!(pressed(&mut client, &mut server, "too long"), []);
    shows(&mut client, &mut server, 1, Some(Said::Refused));
}

/// The texts to keep that reached the shell: the call of each, and the text.
fn to_keep(client: &mut Client) -> Vec<(u64, String)> {
    let keeps = |received| match received {
        Received::Keep { call, voice: Voice::Thin, text } => Some((call, text.as_str().to_owned())),
        _ => None,
    };
    take(client).into_iter().filter_map(keeps).collect()
}

/// An app hears whether its text is kept, whatever it has said meanwhile. The shell has one at a time, and the app
/// hears of the newest alone.
#[test]
fn an_app_hears_whether_its_text_is_kept() {
    let (mut client, mut server) = talks(true);
    press(&mut client, "keep one");
    turn(&mut server);
    let first = to_keep(&mut client);
    assert_eq!(first[0].1, "One");
    let asked = pressed(&mut client, &mut server, "many");
    assert_eq!(asked.len(), 2);
    client.said(asked[0].0, Said::NotKept).unwrap();
    turn(&mut server);
    let newest = self::asked(&mut client);
    client.said(newest[0].0, Said::NotKept).unwrap();
    shows(&mut client, &mut server, 1, Some(Said::NotKept));
    press(&mut client, "keep two");
    turn(&mut server);
    assert_eq!(to_keep(&mut client), []);
    client.kept(first[0].0, Kept::Yes).unwrap();
    turn(&mut server);
    let second = to_keep(&mut client);
    assert!(node(&client, "text", "[]").is_some(), "it heard of the first");
    assert_eq!(second[0].1, "Two");
    client.kept(second[0].0, Kept::Yes).unwrap();
    turn(&mut server);
    take(&mut client);
    assert!(node(&client, "text", "[Yes]").is_some());
    // The shell never sees one that is too long.
    press(&mut client, "keep all");
    turn(&mut server);
    assert_eq!(to_keep(&mut client), []);
    turn(&mut server);
    take(&mut client);
    assert!(node(&client, "text", "[Yes, TooLong]").is_some());
    // Without leave none reaches the shell.
    let (mut client, mut server) = talks(false);
    press(&mut client, "keep one");
    turn(&mut server);
    assert_eq!(to_keep(&mut client), []);
    assert!(node(&client, "text", "[No]").is_some());
}

/// Of many texts at once the shell gets no more than it takes, and the newest once it answered; and the app
/// hears of that alone.
#[test]
fn the_newest_text_is_the_one_that_counts() {
    let (mut client, mut server) = talks(true);
    let texts = |asked: &[(_, _, Text)]| asked.iter().map(|(.., text)| text.as_str().to_owned()).collect::<Vec<_>>();
    let first = pressed(&mut client, &mut server, "many");
    assert_eq!(texts(&first), ["0", "1"]);
    client.said(first[0].0, Said::Cut).unwrap();
    turn(&mut server);
    let newest = asked(&mut client);
    assert_eq!(texts(&newest), ["4"]);
    client.said(first[1].0, Said::Cut).unwrap();
    shows(&mut client, &mut server, 0, None);
    client.said(newest[0].0, Said::Spoken).unwrap();
    shows(&mut client, &mut server, 1, Some(Said::Spoken));
}

/// What was being said as the shell opens the view anew is not said again: the app hears that it was cut.
#[test]
fn a_text_is_not_said_twice() {
    let (mut client, mut server) = talks(true);
    pressed(&mut client, &mut server, "Deep");
    // The second is gone before the app saw it.
    let mut anew = || {
        let (shell, view) = pair();
        server.reconnect(view).unwrap();
        Client::connect(shell, VIEWPORT, Offers { speech: true, ..Offers::default() }).unwrap()
    };
    anew();
    let mut client = anew();
    turn(&mut server);
    assert_eq!(asked(&mut client), []);
    assert!(node(&client, "text", &format!("1: {:?}", Some(Said::Cut))).is_some());
    let asked = pressed(&mut client, &mut server, "Deep");
    client.said(asked[0].0, Said::Spoken).unwrap();
    shows(&mut client, &mut server, 2, Some(Said::Spoken));
}
