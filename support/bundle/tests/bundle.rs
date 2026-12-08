use bundle::{
    Accept, BLOCK, Error, FileSlot, Keypair, MAGIC, MANIFEST_MAX, Manifest, SEEDS, SIGNATURE, SigningKey, Slot,
    VerifyingKey, check_image, holds, key_pair, read_header, secret_key, write, write_image,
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

/// What the device takes: bundles signed with `key()` for `BOARD`.
fn accept() -> Accept<'static> {
    static PUBLIC: LazyLock<VerifyingKey> = LazyLock::new(|| key().verifying_key());
    Accept { key: &PUBLIC, board: BOARD }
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

/// The manifest's bytes in `bundle`.
fn manifest_of(bundle: &[u8]) -> &[u8] {
    &bundle[10..10 + u16::from_le_bytes([bundle[8], bundle[9]]) as usize]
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

    /// Its first block is zeros: U-Boot finds no filesystem.
    fn wiped(&self) -> bool {
        self.bytes[..B].iter().all(|&b| b == 0)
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
    apply(bundle, &accept(), slot)
}

/// Images of one block, three, and as many as fill the slot.
#[test]
fn a_good_bundle_is_written_and_nothing_beyond_it() {
    for (blocks, version) in [(1, 1), (3, 5), (SLOT / B, 9)] {
        let image = image(blocks, version);
        let mut slot = MemSlot::new();
        let manifest = apply_to(&bundle_of(&image, version), &mut slot).unwrap();
        let len = image.len() as u64;
        assert_eq!((manifest.board.as_str(), manifest.version, manifest.image_len), (BOARD, version, len));
        assert_eq!(slot.bytes[..image.len()], image, "{blocks} blocks");
        assert!(slot.bytes[image.len()..].iter().all(|&b| b == OLD), "{blocks} blocks: bytes beyond the image changed");
    }
}

/// The order of "Writing a slot": the wipe is synced before the rest is written, the
/// rest is synced and read back before the first block is written, and that is synced.
#[test]
fn the_slot_is_written_in_order() {
    let image = image(2 * (1 << 20) / B + 3, 16); // three chunks after the first block
    let mut slot = MemSlot { bytes: vec![OLD; image.len()], ..MemSlot::new() };
    apply_to(&bundle_of(&image, 1), &mut slot).unwrap();
    let chunks = [B, B + (1 << 20), B + (2 << 20)];
    let mut expected = vec!["wipe 0".to_string(), "sync".into()];
    expected.extend(chunks.map(|at| format!("write {at}")));
    expected.push("sync".into());
    expected.extend(chunks.map(|at| format!("read {at}")));
    expected.extend(["write 0".into(), "sync".into()]);
    assert_eq!(slot.log, expected);
}

#[test]
fn a_file_slot_writes_its_range_only() {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("bundle-file-slot.img");
    let file = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
    file.write_all_at(&vec![OLD; 3 * SLOT], 0).unwrap();
    let image = image(5, 4);
    let range = SLOT as u64..2 * SLOT as u64;
    apply(&bundle_of(&image, 1), &accept(), &mut FileSlot::new(&file, range.clone())).unwrap();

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
    // Cut in the image: wiped; cut before it, nothing written.
    let in_image = [at, at + 100, at + B - 1, at + B, at + B + 1, at + image.len() / 2, bundle.len() - 1];
    let before = [0, 5, MAGIC.len() + 2, at - SIGNATURE, at - 1];
    let cuts = in_image.map(|cut| (cut, true)).into_iter().chain(before.map(|cut| (cut, false)));
    for (cut, in_image) in cuts {
        let mut slot = MemSlot::new();
        let result = apply_to(&bundle[..cut], &mut slot);
        assert!(matches!(result, Err(Error::Truncated)), "cut at {cut}: {result:?}");
        assert!(if in_image { slot.wiped() } else { slot.untouched() }, "cut at {cut}");
    }
}

/// Signs `manifest` as `write` would and appends `payload`: a bundle whose signature
/// holds whatever the manifest's bytes are.
fn signed(manifest: &[u8], payload: &[u8]) -> Vec<u8> {
    let signature = key().sign(&[&MAGIC[..], manifest].concat());
    let len = (manifest.len() as u16).to_le_bytes();
    [&MAGIC[..], &len, manifest, &signature.to_bytes(), payload].concat()
}

/// The layout of "Updates"; the identity is the hash of the signed message; and the
/// reader stops at the image's end, leaving the rest of a drive unread.
#[test]
fn the_format_is_as_documented() {
    let image = image(2, 17);
    let bundle = bundle_of(&image, 4);
    let manifest = manifest_of(&bundle);
    assert_eq!(bundle[..8], *b"QDSLOT02");
    assert_eq!(bundle.len(), 10 + manifest.len() + 29_792 + image.len());
    assert_eq!(signed(manifest, &image), bundle);
    assert_eq!(postcard::from_bytes::<Manifest>(manifest).unwrap().image_len, 2 * B as u64);

    let padded = [&bundle[..], &[0x55; 700]].concat();
    let mut rest = &padded[..];
    let verified = read_header(&mut rest, &accept()).unwrap();
    assert_eq!(verified.id, <[u8; 32]>::from(Sha256::digest([&MAGIC[..], manifest].concat())));
    assert_eq!(rest[..image.len()], image);
    let mut slot = MemSlot::new();
    write_image(&mut rest, &verified.manifest, &mut slot).unwrap();
    assert_eq!(slot.bytes[..image.len()], image);
    assert_eq!(rest, &[0x55; 700], "read past the image");

    let id = |bundle: Vec<u8>| read_header(&mut &bundle[..], &accept()).unwrap().id;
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

/// One byte changed in the manifest or the signature fails the signature, before any
/// write; in the image, the first block included, which is never written then, the
/// hash, with the slot left wiped.
#[test]
fn a_changed_byte_is_refused() {
    let image = image(3, 20);
    let bundle = bundle_of(&image, 1);
    let at = payload_at(&bundle, &image);
    let signature = at - SIGNATURE;
    let changes = [10, signature - 1, signature, at - SIGNATURE / 2, at - 1, at, at + B + 10, bundle.len() - 1];
    for i in changes {
        let mut changed = bundle.clone();
        changed[i] ^= 0x41;
        let mut slot = MemSlot::new();
        let result = apply_to(&changed, &mut slot);
        match i >= at {
            true => assert!(matches!(result, Err(Error::Hash)) && slot.wiped(), "image byte {i}: {result:?}"),
            false => assert!(matches!(result, Err(Error::Signature)) && slot.untouched(), "byte {i}: {result:?}"),
        }
    }
}

/// The image is read and checked without a slot: only the signed one passes, the
/// reader stops after it, and one too long for the slot is not read at all.
#[test]
fn an_image_is_checked_before_any_slot() {
    let image = image(3, 22);
    let mut bundle = bundle_of(&image, 1);
    let at = payload_at(&bundle, &image);
    let manifest = read_header(&mut &bundle[..], &accept()).unwrap().manifest;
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
    assert!(slot.wiped());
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
    for fail_at in 0..ops {
        let mut slot = slot(Some(fail_at));
        let result = apply_to(&bundle, &mut slot);
        assert!(matches!(result, Err(Error::Slot(_))), "failing op {fail_at}: {result:?}");
        match fail_at {
            0 => assert!(slot.bytes.iter().all(|&b| b == OLD), "the failed wipe changed the slot"),
            _ if fail_at == ops - 1 => assert_eq!(slot.bytes[..B], image[..B], "the last sync"),
            _ => assert!(slot.wiped(), "failing op {fail_at}: a first block"),
        }
    }
}

/// Each refusal of the header and the manifest, as its error's `Debug`.
#[test]
fn refusals_come_before_any_write() {
    let image = image(2, 10);
    let bundle = bundle_of(&image, 7);
    let other = key_pair(&[8; SEEDS]).verifying_key();
    let accept = accept();
    let mut cases = vec![
        (bundle.clone(), Accept { key: &other, ..accept }, "Signature".to_string()),
        (bundle.clone(), Accept { board: "librem5", ..accept }, format!("Board({BOARD:?})")),
        // Bytes after the manifest.
        (signed(&[manifest_of(&bundle), &[0]].concat(), &image), accept, "Manifest".into()),
        // No manifest follows: the length alone is refused.
        ([&MAGIC[..], &(MANIFEST_MAX as u16 + 1).to_le_bytes()].concat(), accept, "ManifestLength(1025)".into()),
    ];
    // Another tag, such as that of the format before, signed with Ed25519.
    for tag in [b"QDSLOT01", b"QDSLOT03"] {
        cases.push(([&tag[..], &bundle[MAGIC.len()..]].concat(), accept, "Magic".into()));
    }
    let mut big = vec![];
    write(&mut big, BOARD, 1, &self::image(SLOT / B + 1, 11), key()).unwrap();
    cases.push((big, accept, format!("ImageLength({})", SLOT + B)));
    // Signed manifests whose length is not whole blocks, or is none.
    for image_len in [0, 1, BLOCK - 1, BLOCK + 1, u64::MAX, u64::MAX - BLOCK + 1] {
        let manifest = Manifest { board: BOARD.into(), version: 1, image_len, image_sha256: [0; 32] };
        let manifest = postcard::to_allocvec(&manifest).unwrap();
        cases.push((signed(&manifest, &[1; B]), accept, format!("ImageLength({image_len})")));
    }
    for (bundle, accept, expected) in cases {
        let mut slot = MemSlot::new();
        let result = apply(&bundle, &accept, &mut slot).map(drop).map_err(|e| format!("{e:?}"));
        assert_eq!(result, Err(expected.clone()));
        assert!(slot.untouched(), "{expected}: the slot was written");
    }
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
    for bad in [&bytes[..bundle::SECRET_KEY - 1], &[&bytes[..], &[0]].concat(), &[]] {
        assert!(secret_key(bad).is_none(), "{} bytes", bad.len());
    }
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

    /// Fewer than `max` bytes.
    fn some(&mut self, max: usize) -> Vec<u8> {
        (0..self.below(max)).map(|_| self.byte()).collect()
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
            false => assert_ne!(slot.bytes[..B], image[..B], "a refused input left the first block"),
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
    assert_eq!(results.iter().filter(|&&accepted| accepted).count(), 1);
}

/// A well-formed manifest of any values.
fn any_manifest(rng: &mut Rng) -> Manifest {
    let board = if rng.below(2) == 0 { BOARD.to_string() } else { String::from_utf8_lossy(&rng.some(80)).into() };
    let image_len = match rng.below(3) {
        0 => rng.next(),
        1 => rng.below(4) as u64 * BLOCK,
        _ => rng.below(5 * B) as u64,
    };
    let version = rng.next();
    Manifest { board, version, image_len, image_sha256: std::array::from_fn(|_| rng.byte()) }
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
        assert!(slot.untouched() || slot.wiped(), "{manifest:?}: {result:?}");
    }
}
