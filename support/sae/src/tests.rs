use super::*;

const OURS: Address = [2, 0, 0, 0, 0, 1];
const THEIRS: Address = [2, 0, 0, 0, 0, 2];

fn hex<const N: usize>(text: &str) -> [u8; N] {
    let digits: Vec<u8> = text.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
    let bytes = digits.chunks(2).map(|two| u8::from_str_radix(str::from_utf8(two).unwrap(), 16).unwrap());
    bytes.collect::<Vec<_>>().try_into().unwrap()
}

/// A number that is given, in place of a random one.
fn wide(number: [u8; 32]) -> [u8; 48] {
    [&[0; 16][..], &number].concat().try_into().unwrap()
}

/// Two random numbers that aren't.
fn random(seed: u8) -> [[u8; 48]; 2] {
    [[seed; 48], [seed + 1; 48]]
}

fn network(password: &str) -> NetworkKey {
    NetworkKey::new(password.as_bytes(), b"a network").unwrap()
}

/// Our commit and that of the access point, which knows `password`.
fn commits(password: &str) -> (Commit, Commit) {
    let ours = Commit::new(&network("the password"), &OURS, &THEIRS, random(1)).unwrap();
    (ours, Commit::new(&network(password), &THEIRS, &OURS, random(3)).unwrap())
}

/// IEEE 802.11-2020, J.10: a password, its identifier, which counts as its end, and a network's
/// name make the pair's point. With it p256's way from a number to a point is checked too.
#[test]
fn a_password_makes_the_standards_point() {
    let key = NetworkKey::new(b"mekmitasdigoatpsk4internet", b"byteme").unwrap();
    let addresses = [hex("00095b66ec1e"), hex("000b6bd90246")];
    let point = [
        hex("c93049b9e64000f848201649e999f2b5c22dea69b5632c9df4d633b8aa1f6c1e"),
        hex("73634e94b53d82e7383a8d258199d9dc1a5ee8269d060382ccbf33e614ff59a0"),
    ];
    for [one, other] in [addresses, [addresses[1], addresses[0]]] {
        assert_eq!(coordinates(&key.pair(&one, &other)), Some(point));
    }
    for wrong in ["", "seven!!", &"a".repeat(64), "p\u{e4}ssword", "tab\tted!"] {
        assert!(NetworkKey::new(wrong.as_bytes(), b"byteme").is_none(), "{wrong}");
    }
}

/// IEEE 802.11-2020, J.10: an exchange. Its point comes from the password in the older way, which
/// isn't here, so it is taken from the commit: that is the point times the mask, negated.
#[test]
fn an_exchange_gives_the_standards_key() {
    let secret = hex("992465fd3daa3c60aa6565b7f62a2a7f2e12dd12f198faf4fbed89d7ff1ace94");
    let mask = hex("9507a90f777a044d6a0830b91ea3d5dd70bece44e1acffb86983b5e1bf9fb322");
    let sent: [u8; 98] = hex("13002e2c0f0db52440ad146d967114ce005ce1eab0aa2c2e5c2871b774f6c2575c65\
        d5ad9e00829707aa36ba8b859738fc961d08243505f47c035376d7ac4bc8d7b95083bf43827d0fc31ed778dd3671fd21a46d\
        1091d64b6f9a1e1272621325dbe1");
    let received: [u8; 98] = hex("1300591b96f3397fb945100848e7b550543b6720d88337ee93fc49fd6df7e08b5223\
        e71b9bb048d3873f20556953a96c91536fd8ee6ca9b4a68a148b056a909be03e83ae208f60f8ef55378580\
        74db06687032399862999b511e0a1552a5fea317c2");

    let masked = PublicKey::from_sec1_bytes(&[&[4], &sent[34..]].concat()).unwrap().to_projective();
    let inverse = Scalar::from_repr(Array::from(mask)).unwrap().invert().unwrap();
    let commit = Commit::of(-(masked * inverse), Zeroizing::new([wide(secret), wide(mask)])).unwrap();
    assert_eq!(commit.message(), sent);
    let confirm = commit.answer(&received).unwrap();
    assert_eq!(confirm.keys[0], hex("1e733f6d9bd53256287304338831b09a39406d121017073a5c30db36f36cb81a"));
    assert_eq!(confirm.keys[1], hex("4e4dfab1a2dd8ac1a91790f953faaa452ae5c6873ab75b63605ba663f8a7fe59"));
    // The example has no confirms: these are openssl's, of its key and its commits.
    let ours = hex::<34>("0100b6dec375e4522d27520827d0933cdde7ad3caf3771e4b00702ba4332797fba59");
    let theirs = hex::<34>("0100e632b0ce42c22f54b2660b02d034ccb20f93246528f40f4f7fce40fd832166a7");
    assert_eq!(confirm.message(), ours);
    assert!(confirm.answer(&theirs).is_ok());
}

/// Modulo the order less 1, plus 1.
#[test]
fn a_hash_makes_a_number_from_1_on() {
    let order: [u8; 32] = hex("ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551");
    let near = |less: u8| {
        let mut number = order;
        number[31] -= less;
        number
    };
    let made = |number| <[u8; 32]>::from(from_1(number).to_repr());
    let small = |n| std::array::from_fn(|i| if i == 31 { n } else { 0 });
    assert_eq!(made([0; 32]), small(1));
    assert_eq!(made(near(2)), near(1));
    assert_eq!(made(near(1)), small(1));
    assert_eq!(made(order), small(2));
    assert_eq!(made([0xff; 32]), hex("00000000ffffffff00000000000000004319055258e8617b0c46353d039cdab0"));
}

#[test]
fn both_sides_get_one_key_and_know_it() {
    let (ours, theirs) = commits("the password");
    // What may follow the point, as hostapd sends some, changes nothing.
    let more = [&theirs.message()[..], &[255, 1, 93]].concat();
    let (ours, theirs) = (ours.answer(&more).unwrap(), theirs.answer(&ours.message()).unwrap());
    let (we, they) = (ours.answer(&theirs.message()).unwrap(), theirs.answer(&ours.message()).unwrap());
    assert_eq!(we.0, they.0);
    assert_eq!(format!("{we:?}"), "PairKey");
}

/// Neither side takes the other's confirm, nor its own back, nor one that was changed.
#[test]
fn only_who_knows_the_password_confirms() {
    let (ours, theirs) = commits("another one");
    let (ours, theirs) = (ours.answer(&theirs.message()).unwrap(), theirs.answer(&ours.message()).unwrap());
    assert_eq!(ours.answer(&theirs.message()).unwrap_err(), Refused::Unproven);
    assert_eq!(theirs.answer(&ours.message()).unwrap_err(), Refused::Unproven);

    let (ours, theirs) = commits("the password");
    let (ours, theirs) = (ours.answer(&theirs.message()).unwrap(), theirs.answer(&ours.message()).unwrap());
    assert_eq!(ours.answer(&ours.message()).unwrap_err(), Refused::Unproven);
    let good = theirs.message();
    for at in 0..good.len() {
        let mut changed = good.clone();
        changed[at] ^= 1;
        assert_eq!(ours.answer(&changed).unwrap_err(), Refused::Unproven, "{at}");
        assert_eq!(ours.answer(&good[..at]).unwrap_err(), Refused::Malformed, "{at}");
    }
    // What may follow isn't looked at.
    assert!(ours.answer(&[&good[..], &[0]].concat()).is_ok());
}

#[test]
fn a_commit_of_ours_or_with_what_cannot_be_is_refused() {
    let (ours, theirs) = commits("the password");
    let refused = |message: &[u8]| ours.answer(message).err();
    let good = theirs.message();
    assert_eq!(refused(&good), None);
    assert_eq!(refused(&ours.message()), Some(Refused::Reflected));
    for len in 0..good.len() {
        assert_eq!(refused(&good[..len]), Some(Refused::Malformed), "{len}");
    }
    // Another group.
    assert_eq!(refused(&[&[20, 0], &good[2..]].concat()), Some(Refused::Malformed));

    let with = |scalar: [u8; 32], point: &[u8]| refused(&[&GROUP[..], &scalar, point].concat());
    let (scalar, point) = good[2..].split_first_chunk().unwrap();
    let mut one = [0; 32];
    one[31] = 1;
    let mut last: [u8; 32] = hex("ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632550");
    assert_eq!(with(last, point), None);
    last[31] += 1;
    for scalar in [[0; 32], one, last, [0xff; 32]] {
        assert_eq!(with(scalar, point), Some(Refused::OutOfRange), "{scalar:?}");
    }

    // One that isn't on the curve, and the field's order in place of 0.
    let mut beside = point.to_vec();
    beside[63] ^= 1;
    let y = hex::<32>("66485c780e2f83d72433bd5d84a06bb6541c2af31dae871728bf856a174f93f4");
    let order = hex::<32>("ffffffff00000001000000000000000000000000ffffffffffffffffffffffff");
    assert_eq!(with(*scalar, &[[0; 32], y].concat()), None);
    for point in [beside, vec![0; 64], vec![0xff; 64], [order, y].concat()] {
        assert_eq!(with(*scalar, &point), Some(Refused::OutOfRange), "{point:?}");
    }

    // One that makes the shared point the one at infinity, for who knows the password.
    let number = Scalar::from_repr(Array::from(*scalar)).unwrap();
    let opposite = coordinates(&-(ours.pair * number)).unwrap();
    assert_eq!(with(*scalar, opposite.as_flattened()), Some(Refused::OutOfRange));
}

/// Numbers that would hide nothing aren't used.
#[test]
fn a_commit_needs_random_numbers() {
    let number = |n: u8| std::array::from_fn(|i| if i == 47 { n } else { 0 });
    let commit = |random| Commit::new(&network("the password"), &OURS, &THEIRS, random);
    for low in [0, 1] {
        assert!(commit([number(low), number(2)]).is_none());
        assert!(commit([number(2), number(low)]).is_none());
    }
    // Two that add up to 0, or to 1.
    let mut last = wide(hex::<32>("ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551"));
    last[47] -= 2;
    for other in [2, 3] {
        assert!(commit([number(other), last]).is_none(), "{other}");
    }
    assert!(commit([number(2), number(3)]).is_some());
}
