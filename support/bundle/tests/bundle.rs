use bundle::{
    Accept, BLOCK, Error, FileSlot, Keypair, MAGIC, MANIFEST_MAX, Manifest, SEEDS, SIGNATURE, SigningKey, Slot,
    check_image, holds, key_pair, read_header, secret_key, write, write_image,
};
use sha2::{Digest, Sha256};
use slh_dsa::signature::Signer;
use std::{
    fs::{File, OpenOptions},
    io,
    os::unix::fs::FileExt,
    path::Path,
    sync::LazyLock,
    thread,
};

const BOARD: &str = "qemu-aarch64";
const SLOT: usize = 64 << 10;
/// What the slot held before: neither zeros nor the new image.
const OLD: u8 = 0xaa;
/// A block, as a length.
const B: usize = BLOCK as usize;

fn key() -> &'static SigningKey {
    static KEY: LazyLock<SigningKey> = LazyLock::new(|| key_pair(&[7; SEEDS]));
    &KEY
}

/// An image of `blocks` blocks with no zero byte, different for each `seed`.
fn image(blocks: usize, seed: u64) -> Vec<u8> {
    let mut rng = Rng(seed);
    (0..blocks * B).map(|_| rng.byte() | 1).collect()
}

fn bundle_of(image: &[u8], version: u64) -> Vec<u8> {
    let mut out = vec![];
    write(&mut out, BOARD, version, image, key()).unwrap();
    out
}

/// Where the image starts in a bundle of it.
fn payload_at(bundle: &[u8], image: &[u8]) -> usize {
    bundle.len() - image.len()
}

/// A slot in memory that logs its operations, fails the `fail_at`th (from 0), and can
/// corrupt what it reads back.
struct MemSlot {
    bytes: Vec<u8>,
    /// `wipe <offset>` (a write of zeros), `write <offset>`, `read <offset>`, `sync`.
    log: Vec<String>,
    fail_at: Option<usize>,
    corrupt_reads: bool,
}

impl MemSlot {
    fn new() -> Self {
        Self { bytes: vec![OLD; SLOT], log: vec![], fail_at: None, corrupt_reads: false }
    }

    fn op(&mut self, what: String) -> io::Result<()> {
        self.log.push(what);
        match self.fail_at == Some(self.log.len() - 1) {
            true => Err(io::Error::other("injected")),
            false => Ok(()),
        }
    }

    fn first_block(&self) -> &[u8] {
        &self.bytes[..B]
    }

    fn untouched(&self) -> bool {
        !self.log.iter().any(|op| op.starts_with('w')) && self.bytes.iter().all(|&b| b == OLD)
    }
}

impl Slot for MemSlot {
    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn write_at(&mut self, buf: &[u8], offset: u64) -> io::Result<()> {
        let kind = if buf.iter().all(|&b| b == 0) { "wipe" } else { "write" };
        self.op(format!("{kind} {offset}"))?;
        self.bytes[offset as usize..][..buf.len()].copy_from_slice(buf);
        Ok(())
    }

    fn read_back(&mut self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        self.op(format!("read {offset}"))?;
        buf.copy_from_slice(&self.bytes[offset as usize..][..buf.len()]);
        if self.corrupt_reads {
            buf[0] ^= 1;
        }
        Ok(())
    }

    fn sync(&mut self) -> io::Result<()> {
        self.op("sync".into())
    }
}

/// The header read and checked, then the image written, as the updater does after its check of the image.
fn apply(mut bundle: &[u8], accept: &Accept, slot: &mut impl Slot) -> Result<Manifest, Error> {
    let verified = read_header(&mut bundle, accept)?;
    write_image(&mut bundle, &verified.manifest, slot)?;
    Ok(verified.manifest)
}

fn apply_to(bundle: &[u8], slot: &mut MemSlot) -> Result<Manifest, Error> {
    let key = key().verifying_key();
    apply(bundle, &Accept { key: &key, board: BOARD }, slot)
}

#[test]
fn a_good_bundle_is_written_and_nothing_beyond_it() {
    let image = image(3, 1);
    let mut slot = MemSlot::new();
    let manifest = apply_to(&bundle_of(&image, 5), &mut slot).unwrap();
    assert_eq!((manifest.board.as_str(), manifest.version, manifest.image_len), (BOARD, 5, image.len() as u64));
    assert_eq!(slot.bytes[..image.len()], image);
    assert!(slot.bytes[image.len()..].iter().all(|&b| b == OLD), "bytes beyond the image changed");
}

/// The order of "Writing a slot": the wipe is synced before the rest is written, the
/// rest is synced and read back before the first block is written, and that is synced.
#[test]
fn the_slot_is_written_in_order() {
    let image = image(2 * (1 << 20) / B + 3, 16); // three chunks after the first block
    let mut slot = MemSlot { bytes: vec![OLD; image.len()], ..MemSlot::new() };
    apply_to(&bundle_of(&image, 1), &mut slot).unwrap();
    let (b, c) = (B, B + (1 << 20));
    let d = c + (1 << 20);
    let expected = [
        "wipe 0".to_string(),
        "sync".into(),
        format!("write {b}"),
        format!("write {c}"),
        format!("write {d}"),
        "sync".into(),
        format!("read {b}"),
        format!("read {c}"),
        format!("read {d}"),
        "write 0".into(),
        "sync".into(),
    ];
    assert_eq!(slot.log, expected);
}

#[test]
fn an_image_of_one_block() {
    let image = image(1, 2);
    let mut slot = MemSlot::new();
    apply_to(&bundle_of(&image, 1), &mut slot).unwrap();
    assert_eq!(slot.bytes[..B], image);
    assert!(slot.bytes[B..].iter().all(|&b| b == OLD));
}

#[test]
fn an_image_that_fills_the_slot() {
    let image = image(SLOT / B, 3);
    let mut slot = MemSlot::new();
    apply_to(&bundle_of(&image, 1), &mut slot).unwrap();
    assert_eq!(slot.bytes, image);
}

#[test]
fn a_file_slot_writes_its_range_only() {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("bundle-file-slot.img");
    let file = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
    file.write_all_at(&vec![OLD; 3 * SLOT], 0).unwrap();
    let image = image(5, 4);
    let range = SLOT as u64..2 * SLOT as u64;
    let key = key().verifying_key();
    let accept = Accept { key: &key, board: BOARD };
    apply(&bundle_of(&image, 1), &accept, &mut FileSlot::new(&file, range.clone())).unwrap();

    let mut disk = vec![0; 3 * SLOT];
    File::open(&path).unwrap().read_exact_at(&mut disk, 0).unwrap();
    assert_eq!(disk[SLOT..][..image.len()], image);
    let others = [&disk[..SLOT], &disk[SLOT + image.len()..]];
    assert!(others.iter().all(|r| r.iter().all(|&b| b == OLD)), "bytes outside the image changed");

    // A slot refuses what lies outside it, whatever asks.
    let mut slot = FileSlot::new(&file, range);
    assert_eq!(slot.write_at(&[1], SLOT as u64).unwrap_err().kind(), io::ErrorKind::InvalidInput);
    assert_eq!(slot.read_back(&mut [0; 2], SLOT as u64 - 1).unwrap_err().kind(), io::ErrorKind::InvalidInput);
    assert!(slot.write_at(&[1], u64::MAX).is_err());
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn a_cut_stream_leaves_no_first_block() {
    let image = image(3, 5);
    let bundle = bundle_of(&image, 1);
    let at = payload_at(&bundle, &image);
    for cut in [at, at + 100, at + B - 1, at + B, at + B + 1, at + image.len() / 2, bundle.len() - 1] {
        let mut slot = MemSlot::new();
        let result = apply_to(&bundle[..cut], &mut slot);
        assert!(matches!(result, Err(Error::Truncated)), "cut at {cut}: {result:?}");
        assert!(slot.first_block().iter().all(|&b| b == 0), "cut at {cut}: a first block");
    }
    // Cut before the image: nothing is written.
    for cut in [0, 5, MAGIC.len() + 2, at - SIGNATURE, at - 1] {
        let mut slot = MemSlot::new();
        assert!(matches!(apply_to(&bundle[..cut], &mut slot), Err(Error::Truncated)), "cut at {cut}");
        assert!(slot.untouched(), "cut at {cut}: written");
    }
}

/// A drive holding a bundle is longer than it: what follows the image is left unread.
#[test]
fn bytes_after_the_image_are_not_read() {
    let image = image(2, 6);
    let bundle = bundle_of(&image, 1);
    let padded = [&bundle[..], &[0x55; 700]].concat();
    let key = key().verifying_key();
    let accept = Accept { key: &key, board: BOARD };
    let mut rest = &padded[..];
    let verified = read_header(&mut rest, &accept).unwrap();
    let mut slot = MemSlot::new();
    write_image(&mut rest, &verified.manifest, &mut slot).unwrap();
    assert_eq!(slot.bytes[..image.len()], image);
    assert_eq!(rest, &[0x55; 700], "read past the image");
}

/// The identity is the hash of the signed message, and the reader stops at the image.
#[test]
fn the_header_names_the_bundle() {
    let image = image(1, 17);
    let bundle = bundle_of(&image, 4);
    let key = key().verifying_key();
    let accept = Accept { key: &key, board: BOARD };
    let mut rest = &bundle[..];
    let verified = read_header(&mut rest, &accept).unwrap();
    let len = u16::from_le_bytes([bundle[8], bundle[9]]) as usize;
    let message = [&MAGIC[..], &bundle[10..10 + len]].concat();
    assert_eq!(verified.id, <[u8; 32]>::from(Sha256::digest(&message)));
    assert_eq!(rest, &image[..]);
    let id = |bundle: Vec<u8>| read_header(&mut &bundle[..], &accept).unwrap().id;
    assert_ne!(id(bundle_of(&image, 5)), verified.id, "another version, the same id");
    assert_ne!(id(bundle_of(&self::image(1, 18), 4)), verified.id, "another image, the same id");
}

#[test]
fn holds_checks_the_whole_image() {
    let image = image(3, 19);
    let mut slot = MemSlot::new();
    let manifest = apply_to(&bundle_of(&image, 1), &mut slot).unwrap();
    let (len, sha) = (manifest.image_len, manifest.image_sha256);
    assert!(holds(&mut slot, len, &sha).unwrap());
    assert!(!holds(&mut slot, len - BLOCK, &sha).unwrap());
    assert!(!holds(&mut slot, SLOT as u64 + BLOCK, &sha).unwrap(), "longer than the slot");
    for at in [0, B, image.len() - 1] {
        slot.bytes[at] ^= 1;
        assert!(!holds(&mut slot, len, &sha).unwrap(), "changed at {at}");
        slot.bytes[at] ^= 1;
    }
}

#[test]
fn another_image_than_the_signed_one_is_an_error() {
    let image = image(3, 7);
    let mut bundle = bundle_of(&image, 1);
    let at = payload_at(&bundle, &image);
    // In the first block, which is never written then, and in the body.
    for corrupt in [at, at + B + 10, bundle.len() - 1] {
        bundle[corrupt] ^= 0x40;
        let mut slot = MemSlot::new();
        assert!(matches!(apply_to(&bundle, &mut slot), Err(Error::Hash)), "corrupt at {corrupt}");
        assert!(slot.first_block().iter().all(|&b| b == 0), "corrupt at {corrupt}");
        bundle[corrupt] ^= 0x40;
    }
}

/// The image is read and checked without a slot: only the signed one passes, the
/// reader stops after it, and one too long for the slot is not read at all.
#[test]
fn an_image_is_checked_before_any_slot() {
    let image = image(3, 22);
    let mut bundle = bundle_of(&image, 1);
    let at = payload_at(&bundle, &image);
    let key = key().verifying_key();
    let accept = Accept { key: &key, board: BOARD };
    let manifest = read_header(&mut &bundle[..], &accept).unwrap().manifest;
    let check = |bundle: &[u8], slot_size| check_image(&mut &bundle[at..], &manifest, slot_size);

    let padded = [&bundle[..], &[0x55; 700]].concat();
    let mut rest = &padded[at..];
    check_image(&mut rest, &manifest, SLOT as u64).unwrap();
    assert_eq!(rest, &[0x55; 700], "read past the image");
    assert!(check(&bundle, image.len() as u64).is_ok(), "an image that fills the slot");

    for corrupt in [at, at + B + 10, bundle.len() - 1] {
        bundle[corrupt] ^= 0x40;
        assert!(matches!(check(&bundle, SLOT as u64), Err(Error::Hash)), "corrupt at {corrupt}");
        bundle[corrupt] ^= 0x40;
    }
    for cut in [at, at + B - 1, at + B + 1, bundle.len() - 1] {
        assert!(matches!(check(&bundle[..cut], SLOT as u64), Err(Error::Truncated)), "cut at {cut}");
    }
    let small = image.len() as u64 - BLOCK;
    assert!(matches!(check(&bundle[..at], small), Err(Error::ImageLength(n)) if n == image.len() as u64));
}

#[test]
fn a_bad_read_back_leaves_no_first_block() {
    let image = image(3, 8);
    let mut slot = MemSlot { corrupt_reads: true, ..MemSlot::new() };
    assert!(matches!(apply_to(&bundle_of(&image, 1), &mut slot), Err(Error::ReadBack)));
    assert!(slot.first_block().iter().all(|&b| b == 0));
    assert_eq!(slot.bytes[B..image.len()], image[B..]);
}

/// Each write, read and sync of the slot fails in turn. Only a failure of the last
/// sync can leave the new first block, which was then written without being synced.
#[test]
fn a_failing_slot_never_ends_with_the_first_block() {
    let image = image(3 * (1 << 20) / B + 1, 9); // more than one chunk
    let bundle = bundle_of(&image, 1);
    let slot = |fail_at| MemSlot { fail_at, bytes: vec![OLD; image.len() + B], ..MemSlot::new() };
    let mut good = slot(None);
    apply_to(&bundle, &mut good).unwrap();
    let ops = good.log.len();
    println!("{ops} operations");
    for fail_at in 0..ops {
        let mut slot = slot(Some(fail_at));
        let result = apply_to(&bundle, &mut slot);
        assert!(matches!(result, Err(Error::Slot(_))), "failing op {fail_at}: {result:?}");
        let first = slot.first_block();
        match fail_at {
            0 => assert!(slot.bytes.iter().all(|&b| b == OLD), "the failed wipe changed the slot"),
            _ if fail_at == ops - 1 => assert_eq!(first, &image[..B], "the last sync"),
            _ => assert!(first.iter().all(|&b| b == 0), "failing op {fail_at}: a first block"),
        }
    }
}

#[test]
fn refusals_come_before_any_write() {
    let image = image(2, 10);
    let other = key_pair(&[8; SEEDS]);
    let check = |bundle: &[u8], key: &SigningKey, board: &str, expected: fn(&Error) -> bool| {
        let mut slot = MemSlot::new();
        let key = key.verifying_key();
        let result = apply(bundle, &Accept { key: &key, board }, &mut slot);
        assert!(result.as_ref().is_err_and(expected), "{result:?}");
        assert!(slot.untouched(), "{result:?}: the slot was written");
    };
    let bundle = bundle_of(&image, 7);
    check(&bundle, &other, BOARD, |e| matches!(e, Error::Signature));
    check(&bundle, key(), "librem5", |e| matches!(e, Error::Board(b) if b == BOARD));
    // Another tag, such as that of the format before, signed with Ed25519.
    for tag in [b"QDSLOT01", b"QDSLOT03"] {
        check(&[&tag[..], &bundle[MAGIC.len()..]].concat(), key(), BOARD, |e| matches!(e, Error::Magic));
    }
    let mut big = vec![];
    write(&mut big, BOARD, 1, &self::image(SLOT / B + 1, 11), key()).unwrap();
    check(&big, key(), BOARD, |e| matches!(e, Error::ImageLength(n) if *n == SLOT as u64 + BLOCK));

    apply_to(&bundle, &mut MemSlot::new()).unwrap();
}

#[test]
fn write_refuses_what_a_reader_would() {
    let mut out = vec![];
    let key = key();
    assert!(write(&mut out, BOARD, 1, &[], key).is_err());
    assert!(write(&mut out, BOARD, 1, &[1; B + 1], key).is_err());
    assert!(write(&mut out, &"x".repeat(bundle::BOARD_MAX + 1), 1, &[1; B], key).is_err());
    assert!(out.is_empty());
    write(&mut out, &"x".repeat(bundle::BOARD_MAX), 1, &[1; B], key).unwrap();
}

/// Signs `manifest` as `write` would and appends `payload`: a bundle whose signature
/// holds whatever the manifest's bytes are.
fn signed(manifest: &[u8], payload: &[u8]) -> Vec<u8> {
    let signature = key().sign(&[&MAGIC[..], manifest].concat());
    let len = (manifest.len() as u16).to_le_bytes();
    [&MAGIC[..], &len, manifest, &signature.to_bytes(), payload].concat()
}

/// `f` of each item, in order, made on all cores.
fn on_all_cores<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = thread::available_parallelism().map_or(1, |n| n.get());
    thread::scope(|s| {
        let workers: Vec<_> = items
            .chunks(items.len().div_ceil(threads).max(1))
            .map(|items| s.spawn(|| items.iter().map(&f).collect::<Vec<_>>()))
            .collect();
        workers.into_iter().flat_map(|worker| worker.join().unwrap()).collect()
    })
}

#[test]
fn the_format_is_as_documented() {
    let image = image(1, 12);
    let bundle = bundle_of(&image, 3);
    let len = u16::from_le_bytes([bundle[8], bundle[9]]) as usize;
    let manifest = &bundle[10..10 + len];
    assert_eq!(bundle[..8], *b"QDSLOT02");
    assert_eq!(bundle.len(), 10 + len + 29_792 + image.len());
    assert_eq!(signed(manifest, &image), bundle);
    let decoded: Manifest = postcard::from_bytes(manifest).unwrap();
    assert_eq!(decoded.image_len, B as u64);
}

/// One byte changed in the manifest or the signature fails the signature; in the
/// image, the hash.
#[test]
fn a_changed_byte_is_refused() {
    let image = image(2, 20);
    let bundle = bundle_of(&image, 1);
    let at = payload_at(&bundle, &image);
    let signature = at - SIGNATURE;
    let changes = [(10, "manifest"), (signature - 1, "manifest"), (signature, "signature"), (at - SIGNATURE / 2, "signature")];
    let changes = changes.into_iter().chain([(at - 1, "signature"), (at, "image"), (bundle.len() - 1, "image")]);
    for (i, what) in changes {
        let mut changed = bundle.clone();
        changed[i] ^= 1;
        let mut slot = MemSlot::new();
        let result = apply_to(&changed, &mut slot);
        match what {
            "image" => assert!(matches!(result, Err(Error::Hash)), "{what} byte {i}: {result:?}"),
            _ => assert!(matches!(result, Err(Error::Signature)) && slot.untouched(), "{what} byte {i}: {result:?}"),
        }
    }
    apply_to(&bundle, &mut MemSlot::new()).unwrap();
}

/// A secret key is its seeds, SK.seed, SK.prf and PK.seed, then PK.root: it is
/// refused when PK.root is not the one the seeds give, or with another length.
#[test]
fn a_secret_key_is_checked_against_its_seeds() {
    let bytes = key().to_bytes();
    assert_eq!(bytes.len(), bundle::SECRET_KEY);
    assert_eq!(bytes[bundle::SECRET_KEY - bundle::PUBLIC_KEY..], key().verifying_key().to_bytes()[..]);
    assert_eq!(secret_key(&bytes).as_ref(), Some(key()));
    // SK.seed, PK.seed, PK.root. SK.prf does not make the public key.
    for i in [0, SEEDS - 1, bundle::SECRET_KEY - 1] {
        let mut changed = bytes.to_vec();
        changed[i] ^= 1;
        assert!(secret_key(&changed).is_none(), "byte {i} changed");
    }
    assert!(secret_key(&bytes[..bundle::SECRET_KEY - 1]).is_none());
    assert!(secret_key(&[&bytes[..], &[0]].concat()).is_none());
    assert!(secret_key(&[]).is_none());
}

#[test]
fn a_manifest_with_bytes_after_it_is_refused() {
    let image = image(1, 13);
    let bundle = bundle_of(&image, 3);
    let len = u16::from_le_bytes([bundle[8], bundle[9]]) as usize;
    let manifest = [&bundle[10..10 + len], &[0]].concat();
    let mut slot = MemSlot::new();
    assert!(matches!(apply_to(&signed(&manifest, &image), &mut slot), Err(Error::Manifest)));
    assert!(slot.untouched());
}

#[test]
fn a_signed_manifest_with_a_bad_length_is_refused() {
    for image_len in [0, 1, BLOCK - 1, BLOCK + 1, u64::MAX, u64::MAX - BLOCK + 1] {
        let manifest = Manifest { board: BOARD.into(), version: 1, image_len, image_sha256: [0; 32] };
        let manifest = postcard::to_allocvec(&manifest).unwrap();
        let mut slot = MemSlot::new();
        let result = apply_to(&signed(&manifest, &[1; B]), &mut slot);
        assert!(matches!(result, Err(Error::ImageLength(n)) if n == image_len), "{image_len}: {result:?}");
        assert!(slot.untouched());
    }
}

#[test]
fn a_manifest_too_long_is_refused_unread() {
    let mut bundle = MAGIC.to_vec();
    bundle.extend_from_slice(&(bundle::MANIFEST_MAX as u16 + 1).to_le_bytes());
    let mut slot = MemSlot::new();
    // No manifest follows: the length alone is refused.
    assert!(matches!(apply_to(&bundle, &mut slot), Err(Error::ManifestLength(1025))));
    assert!(slot.untouched());
}

/// splitmix64.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn byte(&mut self) -> u8 {
        self.next() as u8
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.byte()).collect()
    }

    /// Fewer than `max` bytes.
    fn some(&mut self, max: usize) -> Vec<u8> {
        let n = self.below(max);
        self.bytes(n)
    }
}

/// Arbitrary input reaches every check: the reader must not panic, must accept only
/// the untouched original, and must never leave the new first block after a refusal.
#[test]
fn only_the_original_is_accepted() {
    let image = image(2, 14);
    let original = bundle_of(&image, 3);
    let at = payload_at(&original, &image);
    let mut rng = Rng(15);
    // Whether `input` was accepted. Checks are made on all cores: each that reaches
    // the signature takes half a millisecond.
    let check = |input: &[u8]| {
        let mut slot = MemSlot::new();
        let accepted = apply_to(input, &mut slot).is_ok();
        match accepted {
            true => assert_eq!(input, &original[..], "another input was accepted"),
            false => assert_ne!(slot.first_block(), &image[..B], "a refused input left the first block"),
        }
        accepted
    };
    let mut results = vec![check(&original)];

    // Any bytes; most stop at the tag.
    let mut inputs: Vec<_> = (0..5000).map(|_| rng.some(300)).collect();
    // The tag and any length, then any bytes; most stop at the length.
    inputs.extend((0..2000).map(|_| [&MAGIC[..], &rng.some(1200)].concat()));
    // The tag and a length a reader takes, then any bytes: those long enough reach the
    // signature.
    inputs.extend((0..2000).map(|_| {
        let len = (rng.below(MANIFEST_MAX + 1) as u16).to_le_bytes();
        [&MAGIC[..], &len, &rng.some(MANIFEST_MAX + SIGNATURE + 3 * B)].concat()
    }));
    // Signed, with any payload: any manifest bytes, which reach the decoder and the
    // checks after it, and well-formed manifests of any values. A signature takes a
    // third of a second, so 50 and 50 where Ed25519 allowed 2000 and 1000;
    // past the signature, the decoder's unit test takes 4000 inputs and
    // `a_manifest_of_any_values_is_never_written` 1000 manifests to the write.
    let mut unsigned: Vec<_> = (0..50).map(|_| (rng.some(200), rng.some(3 * B))).collect();
    unsigned.extend((0..50).map(|_| (postcard::to_allocvec(&any_manifest(&mut rng)).unwrap(), rng.some(5 * B))));
    inputs.extend(on_all_cores(&unsigned, |(manifest, payload)| signed(manifest, payload)));
    results.extend(on_all_cores(&inputs, |input| check(input)));
    // Every prefix.
    let prefixes: Vec<_> = (0..original.len()).collect();
    results.extend(on_all_cores(&prefixes, |&n| check(&original[..n])));
    // Every single-byte change of the header and the manifest. Of the signature, one
    // change of each byte, by 1 to 255 in turn along it: all 255 of each would take
    // 7.6 million checks.
    let mut changes: Vec<_> = (0..at - SIGNATURE).flat_map(|i| (1..=255).map(move |flip| (i, flip))).collect();
    changes.extend((at - SIGNATURE..at).map(|i| (i, (i % 255 + 1) as u8)));
    results.extend(on_all_cores(&changes, |&(i, flip)| {
        let mut input = original.clone();
        input[i] ^= flip;
        check(&input)
    }));
    let accepted = results.iter().filter(|&&accepted| accepted).count();
    println!("{} inputs, {accepted} accepted", results.len());
    assert_eq!(accepted, 1);
}

/// A well-formed manifest of any values.
fn any_manifest(rng: &mut Rng) -> Manifest {
    let board = if rng.below(2) == 0 { BOARD.to_string() } else { String::from_utf8_lossy(&rng.some(80)).into() };
    let image_len = match rng.below(3) {
        0 => rng.next(),
        1 => rng.below(4) as u64 * BLOCK,
        _ => rng.below(5 * B) as u64,
    };
    Manifest { board, version: rng.next(), image_len, image_sha256: rng.bytes(32).try_into().unwrap() }
}

/// Past the signature, a manifest of any values with any payload is never written
/// whole: the slot is left untouched or without its first block.
#[test]
fn a_manifest_of_any_values_is_never_written() {
    let mut rng = Rng(21);
    for _ in 0..1000 {
        let manifest = any_manifest(&mut rng);
        let payload = rng.some(5 * B);
        let mut slot = MemSlot::new();
        let result = write_image(&mut &payload[..], &manifest, &mut slot);
        assert!(result.is_err(), "{manifest:?}");
        assert!(slot.untouched() || slot.first_block().iter().all(|&b| b == 0), "{manifest:?}: {result:?}");
    }
}
