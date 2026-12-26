use std::os::fd::AsFd;

use wpa2::Way;

use super::*;

/// The RSN element's body of an access point that offers the ciphers `to_all` and `to_one`
/// and the ways `proofs`, each the last byte of a suite of the standard.
fn rsn(to_all: u8, to_one: &[u8], proofs: &[u8]) -> Vec<u8> {
    let suite = |&kind: &u8| [0x00, 0x0f, 0xac, kind];
    let list = |kinds: &[u8]| {
        let count = u16::try_from(kinds.len()).unwrap().to_le_bytes();
        [&count[..], &kinds.iter().flat_map(suite).collect::<Vec<_>>()].concat()
    };
    [&[1, 0][..], &suite(&to_all), &list(to_one), &list(proofs), &[0, 0]].concat()
}

fn element(kind: u8, body: &[u8]) -> Vec<u8> {
    [&[kind, u8::try_from(body.len()).unwrap()], body].concat()
}

fn read(private: bool, elements: &[Vec<u8>]) -> Option<Network> {
    Entry { private, elements: elements.concat() }.read().0
}

fn network(name: &[u8], security: Security) -> Option<Network> {
    Some(Network { name: Name::try_from(name.to_vec()).unwrap(), security })
}

#[test]
fn a_network_is_known_by_its_name_and_how_it_is_secured() {
    use Security::{Open, Other, Wpa2};
    let name = element(SSID, b"home");
    let wpa1 = element(221, &[0x00, 0x50, 0xf2, 1, 1, 0]);
    let cases = [
        (false, vec![], Open),
        // WEP, and the first WPA, which has an element of its own.
        (true, vec![], Other),
        (true, vec![wpa1.clone()], Other),
        (true, vec![element(RSN, &rsn(4, &[4], &[2]))], Wpa2),
        // Mixed with WPA3, with WPA, or with accounts.
        (true, vec![element(RSN, &rsn(4, &[4], &[2, 8]))], Wpa2),
        (true, vec![wpa1, element(RSN, &rsn(4, &[2, 4], &[1, 2]))], Wpa2),
        // TKIP for all, or for one; accounts; WPA3 alone.
        (true, vec![element(RSN, &rsn(2, &[2, 4], &[2]))], Other),
        (true, vec![element(RSN, &rsn(4, &[2], &[2]))], Other),
        (true, vec![element(RSN, &rsn(4, &[4], &[1]))], Other),
        (true, vec![element(RSN, &rsn(4, &[4], &[8]))], Other),
        // An element for security that says it isn't private has it all the same.
        (false, vec![element(RSN, &rsn(4, &[4], &[2]))], Wpa2),
    ];
    for (private, others, security) in cases {
        let elements = [&[name.clone(), element(1, &[0x82, 0x84])], &others[..]].concat();
        assert_eq!(read(private, &elements), network(b"home", security), "{private} {others:02x?}");
    }
}

/// Bytes of a name are kept as they are, whatever they mean as text.
#[test]
fn a_name_is_any_bytes_but_not_none() {
    for name in [&b"a"[..], &[0xff, 0xc3, 0x28], b"\x1b[2J\r\n\0", "\u{202e}caf\u{e9}".as_bytes(), &[7; 32]] {
        assert_eq!(read(false, &[element(SSID, name)]), network(name, Security::Open), "{name:02x?}");
    }
    // Hidden: no name, or zeros in its place. And one too long.
    for name in [&[][..], &[0], &[0; 32], &[7; 33], &[7; 255]] {
        assert_eq!(read(false, &[element(SSID, name)]), None, "{name:02x?}");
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
        let read = Entry { private: true, elements: elements[..end].to_vec() }.read().0;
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
        system.send(&Entry { private: n % 3 == 0, elements }).unwrap();
        let answer = reader.recv().unwrap().read();
        reader.send(&answer).unwrap();
        assert_eq!(system.recv().unwrap(), answer);
        if n % 2 == 0 {
            assert_eq!(answer.0.map(|network| network.name), Name::try_from(name).ok());
        }
    }
}

/// The largest entry and the largest answer fit their limits, and what is larger doesn't go.
#[test]
fn the_limits_hold_what_they_say() {
    let (system, reader) = SystemEnd::pair().unwrap();
    system.send(&Entry { private: true, elements: vec![1; ELEMENTS_MAX] }).unwrap();
    assert!(system.send(&Entry { private: true, elements: vec![1; ELEMENTS_MAX + 1] }).is_err());
    let largest = Answer(network(&[7; NAME_MAX], Security::Other));
    reader.send(&largest).unwrap();
    assert_eq!(system.recv().unwrap(), largest);
}

/// A reader that somebody took over can't pass on a name that is none.
#[test]
fn an_answer_with_no_name_of_a_network_is_refused() {
    use conduits::Error;
    #[derive(Serialize, Deserialize)]
    struct Forged(Option<(Vec<u8>, Security)>);
    impl Message for Forged {
        const MAX_LEN: usize = 64;
    }
    for name in [vec![], vec![0; 4], vec![7; NAME_MAX + 1]] {
        let (forger, system) = Conduit::<Forged, Entry>::pair().unwrap();
        let system = SystemEnd::try_from(system.as_fd().try_clone_to_owned().unwrap()).unwrap();
        forger.send(&Forged(Some((name, Security::Open)))).unwrap();
        let refused = system.recv().unwrap_err();
        assert!(!matches!(refused, Error::Closed | Error::Io(_)), "{refused}");
    }
}

/// The longest messages are as long as they may be, and the handshake gets the elements that tell
/// how the network is secured whole.
#[test]
fn what_joining_needs_fits_its_messages() {
    let (system, joiner) = SystemJoinEnd::pair().unwrap();
    let joiner = JoinerEnd::try_from(joiner).unwrap();
    let key = || NetworkKey::new(b"only for tests", b"home").unwrap();
    let network = |elements| Join { key: key(), ours: [2; 6], theirs: [4; 6], elements, nonce: [0xff; 32] };
    system.send(&Joining::Network(network(vec![0xff; ELEMENTS_MAX]))).unwrap();
    let Joining::Network(join) = joiner.recv().unwrap() else { panic!("no network") };
    assert!(join.handshake().is_none());
    system.send(&Joining::Frame { frame: vec![0xff; FRAME_MAX], nonce: [0xff; 32] }).unwrap();
    assert!(matches!(joiner.recv().unwrap(), Joining::Frame { frame, .. } if frame.len() == FRAME_MAX));

    let group = || Some(GroupKey { index: 3, key: [0xff; 16], count: [0xff; 6] });
    let keys = wpa2::Keys { pair: Some([0xff; 16]), group: group(), orders: group() };
    let step = Step { answer: vec![0xff; wpa2::ANSWER_MAX], keys };
    joiner.send(&Reply(Ok(step))).unwrap();
    assert!(system.recv().unwrap().0.unwrap().keys.pair.is_some());

    // An access point's first frame is answered.
    let elements = [element(SSID, b"home"), element(RSN, &rsn(4, &[4], &[2]))].concat();
    let mut first = [0; 99];
    first[..7].copy_from_slice(&[2, 3, 0, 95, 2, 0, 0x8a]);
    let answer = network(elements).handshake().unwrap().receive(&first, [0; 32]).unwrap().answer;
    assert!(answer.ends_with(Way::Wpa2.elements()));
}
