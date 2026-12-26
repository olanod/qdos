use super::*;

const OURS: Address = [2, 0, 0, 0, 0, 1];
const THEIRS: Address = [2, 0, 0, 0, 0, 2];

fn hex<const N: usize>(text: &str) -> [u8; N] {
    let digits: Vec<u8> = text.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
    let bytes = digits.chunks(2).map(|two| u8::from_str_radix(str::from_utf8(two).unwrap(), 16).unwrap());
    bytes.collect::<Vec<_>>().try_into().unwrap()
}

/// IEEE 802.11, J.4.2: the test vectors for a password.
#[test]
fn a_password_makes_the_standards_key() {
    let vectors = [
        ("password", "IEEE", "f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e"),
        ("ThisIsAPassword", "ThisIsASSID", "0dc0d6eb90555ed6419756b9a15ec3e3209b63df707dd508d14581f8982721af"),
        (&"a".repeat(32), &"Z".repeat(32), "becb93866bb8c3832cb777c2f559807c8c59afcb6eae734885001300a981cc62"),
    ];
    for (password, name, key) in vectors {
        assert!(NetworkKey::new(password.as_bytes(), name.as_bytes()).unwrap().0 == hex(key), "{password}");
    }
    for wrong in ["", "seven!!", &"a".repeat(64), "p\u{e4}ssword", "tab\tted!"] {
        assert!(NetworkKey::new(wrong.as_bytes(), b"IEEE").is_none(), "{wrong}");
    }
}

/// IEEE 802.11, J.3.2: the first test vector for the PRF, whose key is 20 bytes long.
#[test]
fn the_prf_is_the_standards() {
    let mut key = [0; 32];
    key[..20].fill(0x0b);
    let mut out = [0; 64];
    expand(&key, b"prefix", b"Hi There", &mut out);
    let wanted = "bcd4c650b30b9684951829e0d75f9d54b862175ed9f00606e17d8da35402ffee
                  75df78c3d31e0f889f012120c0862beb67753e7439ae242edb8373698356cf5a";
    assert_eq!(out, hex(wanted));
}

/// IEEE 802.11, J.7.1: the test vector for the keys of a pair.
#[test]
fn a_pairs_keys_are_the_standards() {
    let network = NetworkKey(hex("0dc0d6eb90555ed6419756b9a15ec3e3209b63df707dd508d14581f8982721af"));
    let addresses: [Address; 2] = [hex("a0a1a1a3a4a5"), hex("b0b1b2b3b4b5")];
    let nonces: [Nonce; 2] = [
        hex("c0c1c2c3c4c5c6c7c8c9d0d1d2d3d4d5d6d7d8d9dadbdcdddedfe0e1e2e3e4e5"),
        hex("e0e1e2e3e4e5e6e7e8e9f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff000102030405"),
    ];
    for turned in [false, true] {
        let ([a, b], [c, d]) = (&addresses, &nonces);
        let pair = if turned { Pair::new(&network, [b, a], [d, c]) } else { Pair::new(&network, [a, b], [c, d]) };
        assert_eq!(pair.confirms, hex("379f9852d0199236b94e407ce4c00ec8"));
        assert_eq!(pair.wraps, hex("47c9edc01c2c6e5b4910caddfb3e51a7"));
        assert_eq!(pair.data, hex("b2360c79e9710fdd58bea93deaf06599"));
    }
}

/// A handshake that `hostapd` had with us in a VM, and the first new key of its frames to all.
/// It took our answers, and its frames could be read with the keys.
#[test]
fn a_recorded_handshake_gives_its_keys() {
    let network = NetworkKey::new(b"only for tests", b"qdos-test").unwrap();
    let nonce = hex("1ffe8f5d0f7fbef312dc752060a245832acbf139ca21c39cd961c6d955ada701");
    let (ours, theirs) = ([2, 0, 0, 0, 0, 0], [2, 0, 0, 0, 1, 0]);
    let mut station = Handshake::new(network, ours, theirs, RSN.to_vec(), nonce);
    let mut exchange = |frame: &[u8], answer: &[u8]| {
        let step = station.receive(frame, [0x51; 32]).unwrap();
        assert_eq!(step.answer, answer);
        (step.keys.pair, step.keys.group.as_ref().map(|group| (group.index, group.key)))
    };
    let keys = exchange(
        &hex::<99>("\
            0203005f02008a001000000000000000013ada8d9708ea51affec1cb5873993c892fe215d7d2dbd50c669a55440a1dc7\
            620000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
            000000"),
        &hex::<121>("\
            0103007502010a000000000000000000011ffe8f5d0f7fbef312dc752060a245832acbf139ca21c39cd961c6d955ada7\
            0100000000000000000000000000000000000000000000000000000000000000003b11325f02d82153149eae859e0031\
            b1001630140100000fac040100000fac040100000fac020000"),
    );
    assert_eq!(keys, (None, None));
    let keys = exchange(
        &hex::<155>("\
            020300970213ca001000000000000000023ada8d9708ea51affec1cb5873993c892fe215d7d2dbd50c669a55440a1dc7\
            6200000000000000000000000000000000000000000000000000000000000000007d6041947bab42da713cea8b5ad537\
            67003829452b8303e19d934c036f1a60444b0137ed37e8e97c3ed44a9947d74dc1d86610317e1df752565743e8d11047\
            e99c20e55e101f3316c9ea"),
        &hex::<99>("\
            0103005f02030a0000000000000000000200000000000000000000000000000000000000000000000000000000000000\
            000000000000000000000000000000000000000000000000000000000000000000aa65afe1a124622b7685f6f49653b4\
            be0000"),
    );
    let pair = hex("bd6c2ee4e20430bd68210636e719a4e6");
    assert_eq!(keys, (Some(pair), Some((2, hex("11dd48b027e4008556ef4764a19aabae")))));
    let keys = exchange(
        &hex::<131>("\
            0203007f0213820000000000000000000300000000000000000000000000000000000000000000000000000000000000\
            0000000000000000000000000000000000000000000000000000000000000000005b6c9d2ba2f99c7ef2345f4da24497\
            8900202bfd3a873771f7613990ff1bc95921db6e9357fb3a1660d0675630faffb967c5"),
        &hex::<99>("\
            0103005f0203020000000000000000000300000000000000000000000000000000000000000000000000000000000000\
            000000000000000000000000000000000000000000000000000000000000000000b4b36e4f2392443470cf26171ae439\
            d40000"),
    );
    assert_eq!(keys, (None, Some((1, hex("5227536e010103164494fbf97f16284f")))));
}

/// The access point's side.
struct AccessPoint {
    network: NetworkKey,
    count: u64,
    nonce: Nonce,
    /// Once our answer to the first frame came.
    pair: Option<Pair>,
}

impl AccessPoint {
    fn new() -> Self {
        Self { network: network(), count: 0, nonce: [0xa0; 32], pair: None }
    }

    /// A frame with the next count, with a MIC if `info` says so, its data encrypted then.
    fn frame(&mut self, info: u16, nonce: Nonce, data: &[u8]) -> Vec<u8> {
        self.count += 1;
        let pair = self.pair.as_ref().filter(|_| info & MIC != 0);
        let data = match pair {
            Some(pair) => {
                let mut filled = data.to_vec();
                if filled.len() < 16 || !filled.len().is_multiple_of(8) {
                    filled.push(0xdd);
                }
                filled.resize(filled.len().next_multiple_of(8).max(16), 0);
                let mut wrapped = vec![0; filled.len() + 8];
                KwAes128::new(&pair.wraps.into()).wrap_key(&filled, &mut wrapped).unwrap();
                wrapped
            }
            None => data.to_vec(),
        };
        let mic = |mic: [u8; 16]| {
            let len = data.len() as u16;
            let body = [
                &[2][..],
                &(info | 2).to_be_bytes(),
                &16u16.to_be_bytes(),
                &self.count.to_be_bytes(),
                &nonce,
                &[0; 16],
                &[9, 8, 7, 6, 5, 4, 0, 0],
                &[0; 8],
                &mic,
                &len.to_be_bytes(),
                &data,
            ];
            let body = body.concat();
            [&[2, 3][..], &(body.len() as u16).to_be_bytes(), &body].concat()
        };
        let made = pair.map(|pair| hmac(&pair.confirms).chain_update(mic([0; 16])).finalize().into_bytes());
        mic(made.map_or([0; 16], |made| made[..16].try_into().unwrap()))
    }

    fn first(&mut self) -> Vec<u8> {
        self.frame(PAIRWISE | ACK, self.nonce, &[])
    }

    /// Takes our answer to the first frame, which is to say `info`.
    fn second(&mut self, answer: &[u8], info: u16) {
        let frame = Frame::read(answer).unwrap();
        assert_eq!((frame.info, frame.count, frame.data), (info, self.count, &RSN[..]));
        let pair = Pair::new(&self.network, [&THEIRS, &OURS], [&self.nonce, frame.nonce]);
        assert!(pair.confirms(&frame));
        self.pair = Some(pair);
    }

    /// Sends the first frame, and takes the answer.
    fn ask(&mut self, station: &mut Handshake) {
        let first = self.first();
        self.second(&station.receive(&first, [0x51; 32]).unwrap().answer, SECOND);
    }

    fn third(&mut self, key: Key) -> Vec<u8> {
        self.frame(THIRD, self.nonce, &[&announced()[..], &group_element(1, key)].concat())
    }

    /// Checks our answer to the third or to a frame with a key.
    fn done(&self, answer: &[u8], info: u16) {
        let frame = Frame::read(answer).unwrap();
        assert_eq!((frame.info, frame.count, frame.data, frame.nonce), (info, self.count, &[][..], &[0; 32]));
        assert!(self.pair.as_ref().unwrap().confirms(&frame));
    }
}

const SECOND: u16 = PAIRWISE | MIC;
const THIRD: u16 = PAIRWISE | ACK | MIC | INSTALL | SECURE | ENCRYPTED;
const GROUP: u16 = ACK | MIC | SECURE | ENCRYPTED;
const FOURTH: u16 = PAIRWISE | MIC | SECURE;
const GROUP_ANSWER: u16 = MIC | SECURE;

fn network() -> NetworkKey {
    NetworkKey::new(b"only for tests", b"qdos-test").unwrap()
}

/// The access point's RSN element, not the same as ours: it has 16 counters for replays.
fn announced() -> Vec<u8> {
    let mut rsn = RSN.to_vec();
    rsn[20] = 0x0c;
    rsn
}

fn group_element(index: u8, key: Key) -> Vec<u8> {
    [&[0xdd, 22, 0x00, 0x0f, 0xac, 1, index, 0][..], &key].concat()
}

fn station() -> Handshake {
    Handshake::new(network(), OURS, THEIRS, announced(), [0x50; 32])
}

/// Both sides after the first frame and our answer.
fn begun() -> (AccessPoint, Handshake) {
    let (mut ap, mut station) = (AccessPoint::new(), station());
    ap.ask(&mut station);
    (ap, station)
}

/// Both sides after a handshake, with the pair's key and the first group key given out.
fn connected() -> (AccessPoint, Handshake) {
    let (mut ap, mut station) = begun();
    let step = station.receive(&ap.third([1; 16]), [0x52; 32]).unwrap();
    ap.done(&step.answer, FOURTH);
    assert!(step.keys.pair == Some(ap.pair.as_ref().unwrap().data));
    let group = step.keys.group.as_ref().unwrap();
    assert!((group.index, group.key, group.count) == (1, [1; 16], [9, 8, 7, 6, 5, 4]));
    (ap, station)
}

#[test]
fn a_handshake_gives_each_key_once() {
    let (mut ap, mut station) = connected();
    // Our answer was lost: the third comes again, with a new count.
    for _ in 0..3 {
        let step = station.receive(&ap.third([1; 16]), [0x53; 32]).unwrap();
        ap.done(&step.answer, FOURTH);
        assert_eq!(step.keys, Keys::default());
    }
    // So with a new group key: once, and then its frame again.
    for (first, key) in [(true, [2; 16]), (false, [2; 16]), (true, [3; 16]), (false, [3; 16]), (false, [2; 16])] {
        let step = station.receive(&ap.frame(GROUP, [0; 32], &group_element(2 + key[0] % 2, key)), [0x53; 32]).unwrap();
        ap.done(&step.answer, GROUP_ANSWER);
        assert_eq!(step.keys.pair, None);
        assert_eq!(step.keys.group.is_some(), first, "{key:?}");
    }
    // Nor does a key come again at another index, or in the third frame.
    for frame in [ap.frame(GROUP, [0; 32], &group_element(1, [3; 16])), ap.third([3; 16])] {
        assert_eq!(station.receive(&frame, [0x53; 32]).unwrap().keys, Keys::default());
    }
}

/// The access point may lose our first answer, and start over.
#[test]
fn a_first_frame_that_comes_again_gets_the_same_answer() {
    let (mut ap, mut station) = (AccessPoint::new(), station());
    let nonces: Vec<Nonce> = (0..3)
        .map(|_| {
            let answer = station.receive(&ap.first(), [0x51; 32]).unwrap().answer;
            ap.second(&answer, SECOND);
            *Frame::read(&answer).unwrap().nonce
        })
        .collect();
    assert_eq!(nonces, [[0x50; 32]; 3]);
    assert!(station.receive(&ap.third([1; 16]), [0x52; 32]).unwrap().keys.pair.is_some());
}

/// The access point makes new keys while we are connected: they are others, as our nonce is.
#[test]
fn new_keys_of_a_pair_are_given_out_once_too() {
    let (mut ap, mut station) = connected();
    let old_key = ap.pair.as_ref().unwrap().data;
    // Even if it takes the same nonce again.
    let first = ap.frame(PAIRWISE | ACK | SECURE, ap.nonce, &[]);
    let answer = station.receive(&first, [0x53; 32]).unwrap().answer;
    assert_eq!(*Frame::read(&answer).unwrap().nonce, [0x52; 32]);
    // Until the third comes, the keys in use still count.
    let old = ap.pair.take();
    ap.second(&answer, SECOND | SECURE);
    let new = std::mem::replace(&mut ap.pair, old);
    let step = station.receive(&ap.frame(GROUP, [0; 32], &group_element(2, [2; 16])), [0x53; 32]).unwrap();
    assert!(step.keys.group.is_some());
    ap.pair = new;
    let step = station.receive(&ap.third([2; 16]), [0x54; 32]).unwrap();
    ap.done(&step.answer, FOURTH);
    let new = step.keys.pair.unwrap();
    assert!(new == ap.pair.as_ref().unwrap().data && new != old_key);
    let step = station.receive(&ap.third([2; 16]), [0x55; 32]).unwrap();
    assert_eq!(step.keys, Keys::default());
}

/// Every frame that was taken is refused if it is sent again, and so are those before it.
#[test]
fn a_replayed_frame_is_refused() {
    let (mut ap, mut station) = (AccessPoint::new(), station());
    let mut sent = vec![ap.first()];
    ap.second(&station.receive(&sent[0], [0x51; 32]).unwrap().answer, SECOND);
    for frame in [ap.third([1; 16]), ap.frame(GROUP, [0; 32], &group_element(2, [2; 16]))] {
        station.receive(&frame, [0x52; 32]).unwrap();
        sent.push(frame);
        for frame in &sent {
            assert_eq!(station.receive(frame, [0x53; 32]), Err(Refused::Replayed));
        }
    }
}

/// Only what is made with the keys in use brings a key of the frames to all.
#[test]
fn a_changed_group_frame_is_refused() {
    let (mut ap, mut station) = connected();
    let frame = ap.frame(GROUP, [0; 32], &group_element(2, [2; 16]));
    // The last byte of its count, a byte of the count of the frames sent with the key, and the MIC.
    for at in [16, 65, 81] {
        let mut changed = frame.clone();
        changed[at] ^= 0x40;
        assert_eq!(station.receive(&changed, [0x53; 32]), Err(Refused::Unproven), "{at}");
    }
    assert!(station.receive(&frame, [0x53; 32]).unwrap().keys.group.is_some());
}

/// The kind in the header, that of the key, the version of its codes, an error and a request.
#[test]
fn only_an_access_points_frames_of_wpa2_are_read() {
    let first = AccessPoint::new().first();
    assert!(station().receive(&first, [0x51; 32]).is_ok());
    for (at, bits) in [(1, 1), (4, 4), (6, 3), (5, 4), (5, 8)] {
        let mut changed = first.clone();
        changed[at] ^= bits;
        assert_eq!(station().receive(&changed, [0x51; 32]), Err(Refused::Malformed), "{at} {bits}");
    }
    // A third frame that doesn't say that its keys are to be installed.
    let (mut ap, mut station) = begun();
    let frame = ap.frame(THIRD & !INSTALL, ap.nonce, &[&announced()[..], &group_element(1, [1; 16])].concat());
    assert_eq!(station.receive(&frame, [0x52; 32]), Err(Refused::Malformed));
}

#[test]
fn frames_out_of_their_order_are_refused() {
    let (mut ap, _) = connected();
    let mut fresh = Handshake::new(network(), OURS, THEIRS, announced(), [0x60; 32]);
    // A third or a group frame before the first.
    assert_eq!(fresh.receive(&ap.third([1; 16]), [0x51; 32]), Err(Refused::Unproven));
    let group = ap.frame(GROUP, [0; 32], &group_element(2, [2; 16]));
    assert_eq!(fresh.receive(&group, [0x51; 32]), Err(Refused::Unproven));
    // Neither stands in the way of the handshake.
    let mut ap = AccessPoint::new();
    ap.ask(&mut fresh);
    // A group frame between the first and the third.
    let group = ap.frame(GROUP, [0; 32], &group_element(2, [2; 16]));
    assert_eq!(fresh.receive(&group, [0x51; 32]), Err(Refused::Unproven));
    assert!(fresh.receive(&ap.third([1; 16]), [0x52; 32]).unwrap().keys.pair.is_some());
}

/// Anyone can send a first frame. It neither breaks a handshake nor a connection.
#[test]
fn a_forged_first_frame_changes_nothing() {
    let (mut ap, mut station) = begun();
    let mut forger = AccessPoint { nonce: [0xf0; 32], count: 1000, ..AccessPoint::new() };
    station.receive(&forger.first(), [0x51; 32]).unwrap();
    let step = station.receive(&ap.third([1; 16]), [0x52; 32]).unwrap();
    assert!(step.keys.pair == Some(ap.pair.as_ref().unwrap().data));
    station.receive(&forger.first(), [0x53; 32]).unwrap();
    let step = station.receive(&ap.third([1; 16]), [0x53; 32]).unwrap();
    assert_eq!(step.keys, Keys::default());
}

#[test]
fn an_access_point_without_the_password_is_refused() {
    let mut station = station();
    let mut ap = AccessPoint { network: NetworkKey::new(b"another password", b"qdos-test").unwrap(), ..AccessPoint::new() };
    let answer = station.receive(&ap.first(), [0x51; 32]).unwrap().answer;
    let frame = Frame::read(&answer).unwrap();
    ap.pair = Some(Pair::new(&ap.network, [&THEIRS, &OURS], [&ap.nonce, frame.nonce]));
    assert!(!ap.pair.as_ref().unwrap().confirms(&frame));
    assert_eq!(station.receive(&ap.third([1; 16]), [0x52; 32]), Err(Refused::Unproven));
}

/// Any byte changed or missing: the frame is refused, or, if it was a first one, brings no key.
#[test]
fn a_changed_or_shortened_frame_brings_no_key() {
    let (mut ap, mut station) = (AccessPoint::new(), station());
    let first = ap.first();
    ap.second(&station.receive(&first, [0x51; 32]).unwrap().answer, SECOND);
    let third = ap.third([1; 16]);
    for frame in [&first, &third] {
        for at in 0..frame.len() {
            assert_eq!(station.receive(&frame[..at], [0x52; 32]), Err(Refused::Malformed), "{at}");
            for bit in 0..8 {
                let mut changed = frame.clone();
                changed[at] ^= 1 << bit;
                // The header's version isn't read, but the MIC is over it.
                match station.receive(&changed, [0x52; 32]) {
                    Ok(step) => assert!(frame == &first && step.keys == Keys::default(), "{at} {bit}"),
                    Err(e) => assert_ne!(e, Refused::Downgraded, "{at} {bit}"),
                }
            }
        }
    }
    // What is behind the frame isn't part of it.
    let step = station.receive(&[&third[..], &[0; 40]].concat(), [0x52; 32]).unwrap();
    assert!(step.keys.pair.is_some());
    for (at, wrong) in [(0, vec![]), (1, vec![0; 1]), (2, vec![0xff; 4096])] {
        assert_eq!(station.receive(&wrong, [0x52; 32]), Err(Refused::Malformed), "{at}");
    }
}

/// Proven frames whose data is wrong change nothing, so the right one is still taken.
#[test]
fn a_proven_frame_that_makes_no_sense_changes_nothing() {
    let (mut ap, mut station) = begun();
    let (rsn, key) = (announced(), group_element(1, [1; 16]));
    let (mut others, mut cut) = (key.clone(), key.clone());
    others[4] = 0xad;
    cut[1] = 21;
    cut.pop();
    let cases = [
        // No RSN element, another one, and one that is cut short.
        (key.clone(), Refused::Downgraded),
        ([&RSN[..], &key].concat(), Refused::Downgraded),
        // The right one is not the first.
        ([&RSN[..], &rsn, &key].concat(), Refused::Downgraded),
        (rsn[..12].to_vec(), Refused::Downgraded),
        // No key, somebody else's element, one at the index 0, and one that is cut short.
        (rsn.clone(), Refused::Senseless),
        ([&rsn[..], &others].concat(), Refused::Senseless),
        ([&rsn[..], &group_element(0, [1; 16])].concat(), Refused::Senseless),
        ([&rsn[..], &cut].concat(), Refused::Senseless),
    ];
    for (data, refused) in cases {
        let frame = ap.frame(THIRD, ap.nonce, &data);
        assert_eq!(station.receive(&frame, [0x52; 32]), Err(refused), "{data:02x?}");
        // All have the same count, and so has the right one.
        ap.count -= 1;
    }
    // The bit beside the index says that the key is for sending too.
    let right = ap.frame(THIRD, ap.nonce, &[&rsn[..], &group_element(1 | 4, [1; 16])].concat());
    let step = station.receive(&right, [0x52; 32]).unwrap();
    assert!(step.keys.pair.is_some() && step.keys.group.as_ref().unwrap().index == 1);
}

#[test]
fn nothing_secret_is_shown() {
    let (mut ap, mut station) = begun();
    let step = station.receive(&ap.third([1; 16]), [0x52; 32]).unwrap();
    assert_eq!(format!("{:?} {:?}", network(), step.keys), "NetworkKey Keys { pair: true, group: Some(1) }");
}
