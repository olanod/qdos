use std::os::fd::AsFd;

use wpa2::Way;

use super::*;

/// The RSN element's body of an access point that offers the ciphers `to_all` and `to_one`
/// and the ways `proofs`, each the last byte of a suite of the standard. Its orders are proven if
/// it has WPA3.
fn rsn(to_all: u8, to_one: &[u8], proofs: &[u8]) -> Vec<u8> {
    let suite = |&kind: &u8| [0x00, 0x0f, 0xac, kind];
    let list = |kinds: &[u8]| {
        let count = u16::try_from(kinds.len()).unwrap().to_le_bytes();
        [&count[..], &kinds.iter().flat_map(suite).collect::<Vec<_>>()].concat()
    };
    [&[1, 0][..], &suite(&to_all), &list(to_one), &list(proofs), &[if proofs.contains(&8) { 0x80 } else { 0 }, 0]].concat()
}

/// That of one with WPA3, with a key's name, and with the cipher `orders` for its orders to all.
fn with_orders(orders: u8) -> Vec<u8> {
    [&rsn(4, &[4], &[8])[..], &[1, 0], &[0xff; 16], &[0x00, 0x0f, 0xac, orders]].concat()
}

fn element(kind: u8, body: &[u8]) -> Vec<u8> {
    [&[kind, u8::try_from(body.len()).unwrap()], body].concat()
}

fn read(private: bool, elements: &[Vec<u8>]) -> Option<Network> {
    let Answer { name, security, .. } = Entry { private, wpa3: true, elements: elements.concat() }.read();
    name.map(|name| Network { name, security })
}

fn network(name: &[u8], security: Security) -> Option<Network> {
    Some(Network { name: Name::try_from(name.to_vec()).unwrap(), security })
}

#[test]
fn a_network_is_known_by_its_name_and_how_it_is_secured() {
    use Security::{Open, Other, Wpa2, Wpa3};
    let name = element(SSID, b"home");
    let wpa3 = rsn(4, &[4], &[8]);
    let bare = wpa3.strip_suffix(&[0x80, 0]).unwrap();
    let both = rsn(4, &[4], &[2, 8]);
    let wpa1 = element(221, &[0x00, 0x50, 0xf2, 1, 1, 0]);
    let cases = [
        (false, vec![], Open),
        // WEP, and the first WPA, which has an element of its own.
        (true, vec![], Other),
        (true, vec![wpa1.clone()], Other),
        (true, vec![element(RSN, &rsn(4, &[4], &[2]))], Wpa2),
        // Mixed with WPA3 that has only its older way, or doesn't prove its orders; with WPA; and
        // with accounts.
        (true, vec![element(RSN, &rsn(4, &[4], &[2, 8]))], Wpa2),
        (true, vec![element(RSN, both.strip_suffix(&[0x80, 0]).unwrap()), element(RSNX, &[0x20])], Wpa2),
        (true, vec![wpa1, element(RSN, &rsn(4, &[2, 4], &[1, 2]))], Wpa2),
        // TKIP for all, or for one; accounts; WPA3 alone with only its older way.
        (true, vec![element(RSN, &rsn(2, &[2, 4], &[2]))], Other),
        (true, vec![element(RSN, &rsn(4, &[2], &[2]))], Other),
        (true, vec![element(RSN, &rsn(4, &[4], &[1]))], Other),
        (true, vec![element(RSN, &wpa3)], Other),
        (true, vec![element(RSN, &wpa3), element(RSNX, &[0x10])], Other),
        // WPA3 alone: with a cipher for the orders to all, after a list of one, or with none named.
        (true, vec![element(RSN, &wpa3), element(RSNX, &[0x20])], Wpa3),
        (true, vec![element(RSN, &with_orders(6)), element(RSNX, &[0x31, 0])], Wpa3),
        // Mixed with WPA2.
        (true, vec![element(RSN, &both), element(RSNX, &[0x20])], Wpa3),
        // A cipher for them that we don't have, and orders that aren't proven.
        (true, vec![element(RSN, bare), element(RSNX, &[0x20])], Other),
        (true, vec![element(RSN, &[bare, &[0x0c, 0]].concat()), element(RSNX, &[0x20])], Other),
        (true, vec![element(RSN, &with_orders(12)), element(RSNX, &[0x20])], Other),
        // An element for security that says it isn't private has it all the same.
        (false, vec![element(RSN, &rsn(4, &[4], &[2]))], Wpa2),
    ];
    for (private, others, security) in cases {
        let elements = [&[name.clone(), element(1, &[0x82, 0x84])], &others[..]].concat();
        assert_eq!(read(private, &elements), network(b"home", security), "{private} {others:02x?}");
    }
}

/// With a radio that can't join by WPA3, a network that has both is joined by WPA2.
#[test]
fn a_network_with_both_goes_by_the_radio() {
    let of = |proofs, wpa3| {
        let elements = [element(SSID, b"home"), element(RSN, &rsn(4, &[4], proofs)), element(RSNX, &[0x20])].concat();
        let Answer { security, wpa2_too, .. } = Entry { private: true, wpa3, elements }.read();
        (security, wpa2_too)
    };
    assert_eq!([of(&[2, 8], true), of(&[2, 8], false)], [(Security::Wpa3, true), (Security::Wpa2, false)]);
    // It is told all the same what a network with WPA3 alone has.
    assert_eq!(of(&[8], false), (Security::Wpa3, false));
}

/// Bytes of a name are kept as they are, whatever they mean as text.
#[test]
fn a_name_is_any_bytes_but_not_none() {
    for name in [&b"a"[..], &[0xff, 0xc3, 0x28], b"\x1b[2J\r\n\0", "\u{202e}caf\u{e9}".as_bytes(), &[7; 32]] {
        assert_eq!(read(false, &[element(SSID, name)]), network(name, Security::Open), "{name:02x?}");
    }
    // Hidden: no name, or zeros in its place. And one too long.
    for name in [&[][..], &[0], &[0; 32], &[7; 33], &[7; 255]] {
        // How it is secured is told all the same.
        let elements = [element(SSID, name), element(RSN, &rsn(4, &[4], &[2]))].concat();
        let answer = Entry { private: true, wpa3: true, elements }.read();
        assert_eq!(answer, Answer { name: None, security: Security::Wpa2, wpa2_too: false }, "{name:02x?}");
    }
    assert_eq!(read(false, &[]), None);
    assert_eq!(read(false, &[element(1, b"home")]), None);
}

#[test]
fn of_repeated_elements_the_first_counts() {
    let names = [element(SSID, b"home"), element(SSID, b"other")];
    assert_eq!(read(false, &names), network(b"home", Security::Open));
    // So a second name doesn't show a hidden network, nor a second element secure it.
    assert_eq!(read(false, &[element(SSID, b""), element(SSID, b"other")]), None);
    let secured = [element(SSID, b"home"), element(RSN, &[]), element(RSN, &rsn(4, &[4], &[2]))];
    assert_eq!(read(true, &secured), network(b"home", Security::Other));
}

/// Wherever the elements end, what came whole before that counts, and nothing panics.
#[test]
fn elements_cut_short_end_the_entry() {
    let elements = [element(SSID, b"home"), element(RSN, &rsn(4, &[4], &[2]))].concat();
    for end in 0..=elements.len() {
        let read = read(true, &[elements[..end].to_vec()]);
        let security = if end == elements.len() { Security::Wpa2 } else { Security::Other };
        assert_eq!(read, if end < 6 { None } else { network(b"home", security) }, "{end}");
    }
    // A length over what is left hides what follows.
    assert_eq!(read(false, &[vec![1, 200], element(SSID, b"home")]), None);
}

/// An RSN element that is cut short, claims more suites than it has or has another version
/// secures nothing that we know.
#[test]
fn an_rsn_element_that_makes_no_sense_is_other() {
    let good = rsn(4, &[4], &[2]);
    let mut version = good.clone();
    version[0] = 2;
    let mut to_one = good.clone();
    to_one[6..8].copy_from_slice(&u16::MAX.to_le_bytes());
    let mut proofs = good.clone();
    proofs[12..14].copy_from_slice(&2u16.to_le_bytes());
    let wrong = [vec![], vec![0xff; 255], rsn(4, &[], &[2]), rsn(4, &[4], &[]), version, to_one, proofs];
    // The last two bytes aren't read.
    for rsn in wrong.into_iter().chain((0..good.len() - 2).map(|end| good[..end].to_vec())) {
        let elements = [element(SSID, b"home"), element(RSN, &rsn)];
        assert_eq!(read(true, &elements), network(b"home", Security::Other), "{rsn:02x?}");
    }
}

/// Hundreds of entries of any bytes give answers that go through a socket whole.
#[test]
fn any_bytes_give_an_answer() {
    let (system, reader) = SystemEnd::pair().unwrap();
    let mut seed = 1u32;
    let mut byte = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 24) as u8
    };
    for n in 0..800 {
        // Every other begins with a name; the kinds after it are few, so that some are read.
        let name: Vec<u8> = (0..byte() % 40).map(|_| byte()).collect();
        let mut elements = if n % 2 == 0 { element(SSID, &name) } else { vec![] };
        elements.extend((0..usize::from(byte()) * n % ELEMENTS_MAX).map(|i| if i % 9 == 0 { RSN } else { byte() }));
        elements.truncate(ELEMENTS_MAX);
        system.send(&Entry { private: n % 3 == 0, wpa3: n % 5 == 0, elements }).unwrap();
        let answer = reader.recv().unwrap().read();
        reader.send(&answer).unwrap();
        assert_eq!(system.recv().unwrap(), answer);
        if n % 2 == 0 {
            assert_eq!(answer.name, Name::try_from(name).ok());
        }
    }
}

/// The largest entry and the largest answer fit their limits, and what is larger doesn't go.
#[test]
fn the_limits_hold_what_they_say() {
    let (system, reader) = SystemEnd::pair().unwrap();
    system.send(&Entry { private: true, wpa3: true, elements: vec![1; ELEMENTS_MAX] }).unwrap();
    assert!(system.send(&Entry { private: true, wpa3: true, elements: vec![1; ELEMENTS_MAX + 1] }).is_err());
    let largest = Answer { name: Name::try_from(vec![7; NAME_MAX]).ok(), security: Security::Other, wpa2_too: true };
    reader.send(&largest).unwrap();
    assert_eq!(system.recv().unwrap(), largest);
}

/// A reader that somebody took over can't pass on a name that is none.
#[test]
fn an_answer_with_no_name_of_a_network_is_refused() {
    use conduits::Error;
    #[derive(Serialize, Deserialize)]
    struct Forged(Option<Vec<u8>>, Security, bool);
    impl Message for Forged {
        const MAX_LEN: usize = 64;
    }
    for name in [vec![], vec![0; 4], vec![7; NAME_MAX + 1]] {
        let (forger, system) = Conduit::<Forged, Entry>::pair().unwrap();
        let system = SystemEnd::try_from(system.as_fd().try_clone_to_owned().unwrap()).unwrap();
        forger.send(&Forged(Some(name), Security::Open, false)).unwrap();
        let refused = system.recv().unwrap_err();
        assert!(!matches!(refused, Error::Closed | Error::Io(_)), "{refused}");
    }
}

const OURS: Address = [2; 6];
const THEIRS: Address = [4; 6];

fn wpa2_key() -> Secret {
    Secret::Wpa2(NetworkKey::new(b"only for tests", b"home").unwrap())
}

fn wpa3_key() -> Secret {
    Secret::Wpa3(sae::NetworkKey::new(b"only for tests", b"home").unwrap(), [[1; 32], [2; 32], [3; 32]].into())
}

fn join(secret: Secret, elements: Vec<u8>) -> Join {
    Join { secret, ours: OURS, theirs: THEIRS, elements, nonce: [0xff; 32] }
}

/// The longest messages are as long as they may be.
#[test]
fn what_joining_needs_fits_its_messages() {
    let (system, joiner) = SystemJoinEnd::pair().unwrap();
    let joiner = JoinerEnd::try_from(joiner).unwrap();
    for secret in [wpa2_key(), wpa3_key()] {
        system.send(&Joining::Network(join(secret, vec![0xff; ELEMENTS_MAX]))).unwrap();
        let Joining::Network(join) = joiner.recv().unwrap() else { panic!("no network") };
        // They don't say how it is secured.
        assert!(Joiner::new(join).is_none());
    }
    system.send(&Joining::Handshake { frame: vec![0xff; FRAME_MAX], nonce: [0xff; 32] }).unwrap();
    assert!(matches!(joiner.recv().unwrap(), Joining::Handshake { frame, .. } if frame.len() == FRAME_MAX));

    let group = || Some(GroupKey { index: 3, key: [0xff; 16], count: [0xff; 6] });
    let keys = wpa2::Keys { pair: Some([0xff; 16]), group: group(), orders: group() };
    let step = Step { answer: vec![0xff; wpa2::ANSWER_MAX], keys };
    joiner.send(&Reply::Handshake(Ok(step))).unwrap();
    assert!(matches!(system.recv().unwrap(), Reply::Handshake(Ok(step)) if step.keys.pair.is_some()));
    joiner.send(&Reply::Exchange(Ok(Some(vec![0xff; joiner::MESSAGE_MAX])))).unwrap();
    assert!(matches!(system.recv().unwrap(), Reply::Exchange(Ok(Some(message))) if message.len() == joiner::MESSAGE_MAX));
}

/// The answer to an access point's first frame of the handshake.
fn answer_to_first(joiner: &mut Joiner, version: u8) -> Vec<u8> {
    let mut frame = [0; 99];
    frame[..7].copy_from_slice(&[2, 3, 0, 95, 2, 0, 0x88 | version]);
    match joiner.receive(Joining::Handshake { frame: frame.to_vec(), nonce: [0; 32] }) {
        Some(Reply::Handshake(Ok(step))) => step.answer,
        _ => panic!("no answer"),
    }
}

/// With WPA2 there is no exchange, but the handshake at once.
#[test]
fn a_network_of_wpa2_is_joined_by_the_handshake() {
    let begin = || {
        let elements = [element(SSID, b"home"), element(RSN, &rsn(4, &[4], &[2]))].concat();
        Joiner::new(join(wpa2_key(), elements)).unwrap()
    };
    let (mut joiner, first) = begin();
    assert!(matches!(first, Reply::Exchange(Ok(None))));
    assert!(answer_to_first(&mut joiner, 2).ends_with(Way::Wpa2.elements()));
    assert!(begin().0.receive(Joining::Exchange(vec![])).is_none());
}

/// Our side of the exchange as it begins, and our first message.
fn exchange() -> (Joiner, Vec<u8>) {
    let elements = [element(SSID, b"home"), element(RSN, &rsn(4, &[4], &[8])), element(RSNX, &[0x20])].concat();
    match Joiner::new(join(wpa3_key(), elements)).unwrap() {
        (joiner, Reply::Exchange(Ok(Some(message)))) => (joiner, message),
        _ => panic!("no message"),
    }
}

/// What the access point sends: a header, that it is SAE, the message's number, how it goes, and
/// more.
fn authentication(number: u16, status: u16, body: &[u8]) -> Vec<u8> {
    [&[0; 24][..], &[3, 0], &number.to_le_bytes(), &status.to_le_bytes(), body].concat()
}

/// The access point's commit, with `password`.
fn their_commit(password: &[u8]) -> sae::Commit {
    let key = sae::NetworkKey::new(password, b"home").unwrap();
    sae::Commit::new(&key, &THEIRS, &OURS, [[8; 48], [9; 48]]).unwrap()
}

fn sent(joiner: &mut Joiner, frame: Vec<u8>) -> Result<Option<Vec<u8>>, Failed> {
    match joiner.receive(Joining::Exchange(frame)) {
        Some(Reply::Exchange(sent)) => sent,
        _ => panic!("no answer"),
    }
}

/// An access point that is busy asks once for our commit with a token of its own.
#[test]
fn a_network_of_wpa3_is_joined_by_the_exchange_first() {
    for busy in [false, true] {
        let (mut joiner, first) = exchange();
        assert_eq!(first[..4], [1, 0, 126, 0]);
        let mut commit = first.clone();
        if busy {
            let token = element(255, &[&[93][..], &[7; 254]].concat());
            let frame = authentication(1, 76, &[&[19, 0], &token[..]].concat());
            commit = sent(&mut joiner, frame.clone()).unwrap().unwrap();
            assert!(commit == [&first[..], &token].concat() && commit.len() == joiner::MESSAGE_MAX);
        }
        let theirs = their_commit(b"only for tests");
        let confirm = sent(&mut joiner, authentication(1, 126, &theirs.message())).unwrap().unwrap();
        assert_eq!(confirm[..4], [2, 0, 0, 0]);
        let theirs = theirs.answer(&commit[4..]).unwrap();
        assert!(theirs.answer(&confirm[4..]).is_ok());
        assert_eq!(sent(&mut joiner, authentication(2, 0, &theirs.message())), Ok(None));
        let answer = answer_to_first(&mut joiner, 0);
        assert!(answer.ends_with(Way::Wpa3.elements()));
    }
}

/// After any of these the exchange is over.
#[test]
fn an_exchange_that_goes_wrong_ends() {
    let commit = || their_commit(b"only for tests").message();
    let token = [&[19, 0][..], &element(255, &[93, 7])].concat();
    let cases = [
        (authentication(1, 126, &commit())[..29].to_vec(), Failed::Malformed),
        (authentication(1, 126, &commit()[..97]), Failed::Sae(sae::Refused::Malformed)),
        // Without the newer way, a confirm before the commit, and no token where one is to be.
        (authentication(1, 0, &commit()), Failed::Malformed),
        (authentication(2, 0, &[0; 34]), Failed::Malformed),
        (authentication(1, 76, &[19, 0]), Failed::Malformed),
        (authentication(1, 1, &[]), Failed::Refused(1)),
    ];
    for (frame, why) in cases {
        let (mut joiner, _) = exchange();
        assert_eq!(sent(&mut joiner, frame), Err(why));
        assert!(!why.is_of_password());
        assert!(joiner.receive(Joining::Exchange(authentication(1, 126, &commit()))).is_none());
    }
    // Another kind of authentication.
    let mut open = authentication(1, 126, &commit());
    open[24] = 0;
    assert_eq!(sent(&mut exchange().0, open), Err(Failed::Malformed));
    // A second token.
    let (mut joiner, _) = exchange();
    assert!(sent(&mut joiner, authentication(1, 76, &token)).is_ok());
    assert_eq!(sent(&mut joiner, authentication(1, 76, &token)), Err(Failed::Refused(76)));
    // The handshake before its turn.
    let (mut joiner, _) = exchange();
    assert!(joiner.receive(Joining::Handshake { frame: vec![0; 99], nonce: [0; 32] }).is_none());
}

/// An access point that knows another password says so, or its confirm does.
#[test]
fn an_exchange_with_another_password_fails() {
    let theirs = their_commit(b"another password");
    let confirmed = || {
        let (mut joiner, first) = exchange();
        let confirm = sent(&mut joiner, authentication(1, 126, &theirs.message())).unwrap().unwrap();
        (joiner, first, confirm)
    };
    let (mut joiner, first, confirm) = confirmed();
    let confirmation = theirs.answer(&first[4..]).unwrap();
    assert!(confirmation.answer(&confirm[4..]).is_err());
    for frame in [authentication(2, 0, &confirmation.message()), authentication(2, 15, &[])] {
        let why = sent(&mut joiner, frame).unwrap_err();
        assert!(why.is_of_password(), "{why}");
        joiner = confirmed().0;
    }
}
