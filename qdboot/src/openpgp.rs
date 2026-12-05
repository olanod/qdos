//! The part of OpenPGP (RFC 4880) a Debian repository's `InRelease` needs: a
//! cleartext-signed text, v4 RSA signatures over it with SHA-256 or SHA-512, and v4
//! RSA keys. Everything else is refused. Written on `rsa`, which qdboot already has:
//! the OpenPGP crates bring every cipher and curve of the standard along.

use base64ct::{Base64, Encoding};
use rsa::{BoxedUint, Pkcs1v15Sign, PublicKey, traits::PublicKeyParts};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};
use std::{
    fmt::Write,
    io,
    time::{SystemTime, UNIX_EPOCH},
};

const SIGNATURE: u8 = 2;
const PUBLIC_KEY: u8 = 6;
const USER_ID: u8 = 13;
const PUBLIC_SUBKEY: u8 = 14;
const RSA: u8 = 1;
/// A signature over a text with its line endings made CRLF.
const CANONICAL_TEXT: u8 = 0x01;
/// The certifications of a user ID by the key itself.
const CERTIFICATIONS: std::ops::RangeInclusive<u8> = 0x10..=0x13;
const SHA256: u8 = 8;
const SHA512: u8 = 10;
// Signature subpackets.
const CREATED: u8 = 2;
const SIGNATURE_EXPIRES: u8 = 3;
const KEY_EXPIRES: u8 = 9;
const ISSUER: u8 = 16;
const ISSUER_FINGERPRINT: u8 = 33;
const CRITICAL: u8 = 0x80;

fn error(why: impl Into<String>) -> io::Error {
    io::Error::other(why.into())
}

/// A v4 RSA key, and until when it may sign.
pub struct Key {
    fingerprint: [u8; 20],
    key: PublicKey,
    /// Seconds since the epoch, from the key's latest self-signature.
    expires: Option<u64>,
}

impl Key {
    /// A key file as `gpg --export` writes it: the primary key, then user IDs with
    /// their self-signatures, and maybe subkeys, which are ignored. The self-signatures
    /// are not checked: a key file is trusted as a whole, pinned by its hash.
    pub fn parse(file: &[u8]) -> io::Result<Key> {
        let packets = packets(file)?;
        let Some(&(PUBLIC_KEY, body)) = packets.first() else {
            return Err(error("not a public key"));
        };
        let mut r = Reader(body);
        let (version, created, algorithm) = (r.u8()?, r.u32()?, r.u8()?);
        if version != 4 || algorithm != RSA {
            return Err(error(format!("a version {version} key of algorithm {algorithm}, not a v4 RSA key")));
        }
        let (n, e) = (r.mpi()?, r.mpi()?);
        r.end()?;
        let uint = |bytes: &[u8]| match bytes.is_empty() {
            true => Err(error("an RSA key with an empty number")),
            false => BoxedUint::from_be_slice(bytes, bytes.len() as u32 * 8).map_err(|_| error("a malformed RSA key")),
        };
        let key = PublicKey::new(uint(n)?, uint(e)?).map_err(|e| error(format!("an unusable RSA key: {e}")))?;
        let mut hash = Sha1::new();
        hash.update([0x99]);
        hash.update((body.len() as u16).to_be_bytes());
        hash.update(body);
        let fingerprint = hash.finalize().into();

        // The expiry the latest self-signature on a user ID gives.
        let mut latest = None;
        let mut after_user_id = false;
        for &(tag, body) in &packets[1..] {
            match tag {
                USER_ID => after_user_id = true,
                PUBLIC_SUBKEY => break,
                SIGNATURE if after_user_id => {
                    let s = Signature::parse(body)?;
                    if CERTIFICATIONS.contains(&s.kind) && s.issued_by(&fingerprint) {
                        let created = s.created()?;
                        if latest.is_none_or(|(at, _)| created >= at) {
                            latest = Some((created, s.subpacket(KEY_EXPIRES).map(u32_be).transpose()?));
                        }
                    }
                }
                _ => {}
            }
        }
        let (_, valid_for) = latest.ok_or_else(|| error("the key has no self-signature on a user ID"))?;
        let expires = valid_for.filter(|&s| s != 0).map(|s| u64::from(created) + u64::from(s));
        Ok(Key { fingerprint, key, expires })
    }

    /// Upper-case hex, as `gpg --fingerprint` prints it without the spaces.
    pub fn fingerprint(&self) -> String {
        hex(&self.fingerprint)
    }
}

/// The text of a cleartext-signed `message` as signed, its lines without trailing
/// white space and ending in LF, if a signature in it by one of `keys` verifies.
/// Signatures by other keys, or that cannot be read, are passed over. Nothing may come
/// before or after the signed message.
pub fn verify_cleartext(message: &[u8], keys: &[Key]) -> io::Result<String> {
    let message = std::str::from_utf8(message).map_err(|_| error("not UTF-8 text"))?;
    let (lines, signatures) = cleartext(message)?;
    // Trailing white space is not signed (RFC 4880, 7.1).
    let lines: Vec<&str> = lines.iter().map(|l| l.trim_end_matches([' ', '\t'])).collect();
    let text = lines.join("\r\n");
    let mut refused = Vec::new();
    for (tag, body) in packets(&signatures)? {
        if tag != SIGNATURE {
            return Err(error(format!("a packet of type {tag} among the signatures")));
        }
        let signature = match Signature::parse(body) {
            Ok(signature) => signature,
            Err(e) => {
                refused.push(format!("a signature: {e}"));
                continue;
            }
        };
        let Some(key) = keys.iter().find(|k| signature.issued_by(&k.fingerprint)) else {
            refused.push(format!("{}: not pinned", signature.issuer()));
            continue;
        };
        match signature.verify(text.as_bytes(), key) {
            Ok(()) => return Ok(lines.iter().flat_map(|l| [l, "\n"]).collect()),
            Err(e) => refused.push(format!("{}: {e}", key.fingerprint())),
        }
    }
    match refused.is_empty() {
        true => Err(error("no signature")),
        false => Err(error(format!("no signature by a pinned key verifies ({})", refused.join("; ")))),
    }
}

/// The dash-unescaped lines of a cleartext-signed message and its signature packets.
/// Armor headers are not signed, so only `Hash` is allowed and none is read.
fn cleartext(message: &str) -> io::Result<(Vec<&str>, Vec<u8>)> {
    let mut lines = message.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l));
    if lines.next() != Some("-----BEGIN PGP SIGNED MESSAGE-----") {
        return Err(error("does not start with a signed message"));
    }
    loop {
        match lines.next() {
            Some("") => break,
            Some(header) if header.starts_with("Hash: ") => {}
            _ => return Err(error("a bad header in the signed message")),
        }
    }
    let mut text = Vec::new();
    loop {
        match lines.next() {
            Some("-----BEGIN PGP SIGNATURE-----") => break,
            Some(line) if line.starts_with("- ") => text.push(&line[2..]),
            Some(line) if line.starts_with('-') => return Err(error("a dash line in the signed text")),
            Some(line) => text.push(line),
            None => return Err(error("no signature")),
        }
    }
    loop {
        match lines.next() {
            Some("") => break,
            Some(header) if header.contains(": ") => {}
            _ => return Err(error("a bad header in the signature")),
        }
    }
    let mut base64 = String::new();
    loop {
        match lines.next() {
            Some("-----END PGP SIGNATURE-----") => break,
            // The armor's checksum, which the signature makes redundant.
            Some(line) if line.starts_with('=') => {}
            Some(line) => base64.push_str(line.trim_end()),
            None => return Err(error("the signature does not end")),
        }
    }
    if lines.any(|l| !l.trim().is_empty()) {
        return Err(error("more after the signature"));
    }
    let signatures = Base64::decode_vec(&base64).map_err(|_| error("the signature is not base64"))?;
    Ok((text, signatures))
}

/// A v4 signature packet.
struct Signature<'a> {
    kind: u8,
    algorithm: u8,
    hash: u8,
    /// What the signature hashes after the data: version to hashed subpackets.
    hashed: &'a [u8],
    hashed_subpackets: Vec<(u8, &'a [u8])>,
    unhashed_subpackets: Vec<(u8, &'a [u8])>,
    left16: &'a [u8],
    value: &'a [u8],
}

impl<'a> Signature<'a> {
    fn parse(body: &'a [u8]) -> io::Result<Self> {
        let mut r = Reader(body);
        let version = r.u8()?;
        if version != 4 {
            return Err(error(format!("a version {version} signature")));
        }
        let (kind, algorithm, hash) = (r.u8()?, r.u8()?, r.u8()?);
        let len = r.u16()?;
        let hashed_subpackets = subpackets(r.take(len.into())?)?;
        let hashed = &body[..body.len() - r.0.len()];
        let len = r.u16()?;
        let unhashed_subpackets = subpackets(r.take(len.into())?)?;
        let left16 = r.take(2)?;
        // An RSA signature is one number; another algorithm's is refused when verified.
        let value = match algorithm {
            RSA => r.mpi()?,
            _ => std::mem::take(&mut r.0),
        };
        r.end()?;
        Ok(Signature { kind, algorithm, hash, hashed, hashed_subpackets, unhashed_subpackets, left16, value })
    }

    fn subpacket(&self, kind: u8) -> Option<&'a [u8]> {
        self.hashed_subpackets.iter().find(|(k, _)| k & !CRITICAL == kind).map(|(_, data)| *data)
    }

    fn created(&self) -> io::Result<u32> {
        self.subpacket(CREATED).map(u32_be).ok_or_else(|| error("a signature without its time"))?
    }

    /// Whether it names `fingerprint` as its issuer: the issuer fingerprint, or the key
    /// ID (its last 8 bytes) where it has none. Unhashed, so a hint only.
    fn issued_by(&self, fingerprint: &[u8; 20]) -> bool {
        match (self.subpacket(ISSUER_FINGERPRINT), self.key_id()) {
            (Some(issuer), _) => issuer.get(1..) == Some(&fingerprint[..]),
            (None, Some(id)) => id == &fingerprint[12..],
            (None, None) => false,
        }
    }

    fn key_id(&self) -> Option<&'a [u8]> {
        let mut all = self.hashed_subpackets.iter().chain(&self.unhashed_subpackets);
        all.find(|(k, _)| k & !CRITICAL == ISSUER).map(|(_, id)| *id)
    }

    fn issuer(&self) -> String {
        match (self.subpacket(ISSUER_FINGERPRINT), self.key_id()) {
            (Some(issuer), _) => hex(issuer.get(1..).unwrap_or_default()),
            (None, Some(id)) => hex(id),
            (None, None) => "no issuer".into(),
        }
    }

    fn verify(&self, text: &[u8], key: &Key) -> io::Result<()> {
        if self.kind != CANONICAL_TEXT || self.algorithm != RSA {
            return Err(error(format!("a signature of type {} by algorithm {}", self.kind, self.algorithm)));
        }
        if let Some((kind, _)) = self.hashed_subpackets.iter().find(|(k, _)| {
            k & CRITICAL != 0 && ![CREATED, SIGNATURE_EXPIRES, ISSUER, ISSUER_FINGERPRINT].contains(&(k & !CRITICAL))
        }) {
            return Err(error(format!("a critical subpacket of type {}", kind & !CRITICAL)));
        }
        let created = u64::from(self.created()?);
        if let Some(expires) = key.expires.filter(|&at| created > at) {
            return Err(error(format!("made at {created}, after the key expired at {expires}")));
        }
        if let Some(valid_for) = self.subpacket(SIGNATURE_EXPIRES).map(u32_be).transpose()?.filter(|&s| s != 0) {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
            if created + u64::from(valid_for) < now {
                return Err(error("the signature has expired"));
            }
        }
        // RFC 4880, 5.2.4: the data, the hashed part, then its length in a trailer.
        let parts = [text, self.hashed, &[4, 0xff], &(self.hashed.len() as u32).to_be_bytes()];
        let (digest, scheme) = match self.hash {
            SHA256 => (digest::<Sha256>(&parts), Pkcs1v15Sign::new::<Sha256>()),
            SHA512 => (digest::<Sha512>(&parts), Pkcs1v15Sign::new::<Sha512>()),
            other => return Err(error(format!("hash algorithm {other}, not SHA-256 or SHA-512"))),
        };
        if digest.get(..2) != Some(self.left16) {
            return Err(error("does not verify"));
        }
        // The number may be shorter than the modulus; PKCS #1 wants it padded.
        let padded = [&vec![0; key.key.size().saturating_sub(self.value.len())][..], self.value].concat();
        key.key.verify(scheme, &digest, &padded).map_err(|_| error("does not verify"))
    }
}

fn digest<D: Digest>(parts: &[&[u8]]) -> Vec<u8> {
    parts.iter().fold(D::new(), |hash, part| hash.chain_update(part)).finalize().to_vec()
}

/// The packets in `bytes`, as (tag, body). Partial and indeterminate lengths, which
/// none of the packets read here uses, are refused.
fn packets(bytes: &[u8]) -> io::Result<Vec<(u8, &[u8])>> {
    let mut r = Reader(bytes);
    let mut packets = Vec::new();
    while !r.0.is_empty() {
        let header = r.u8()?;
        let (tag, len) = match header {
            h if h & 0xc0 == 0xc0 => {
                let len = match r.u8()? {
                    l @ 0..192 => l.into(),
                    l @ 192..224 => ((usize::from(l) - 192) << 8) + usize::from(r.u8()?) + 192,
                    255 => r.u32()? as usize,
                    _ => return Err(error("a packet of partial length")),
                };
                (h & 0x3f, len)
            }
            h if h & 0x80 != 0 => {
                let len = match h & 3 {
                    0 => r.u8()?.into(),
                    1 => r.u16()?.into(),
                    2 => r.u32()? as usize,
                    _ => return Err(error("a packet of indeterminate length")),
                };
                ((h >> 2) & 0xf, len)
            }
            _ => return Err(error("not an OpenPGP packet")),
        };
        packets.push((tag, r.take(len)?));
    }
    Ok(packets)
}

/// Signature subpackets as (type with its critical bit, data).
fn subpackets(bytes: &[u8]) -> io::Result<Vec<(u8, &[u8])>> {
    let mut r = Reader(bytes);
    let mut subpackets = Vec::new();
    while !r.0.is_empty() {
        let len = match r.u8()? {
            l @ 0..192 => l.into(),
            l @ 192..255 => ((usize::from(l) - 192) << 8) + usize::from(r.u8()?) + 192,
            255 => r.u32()? as usize,
        };
        let body = r.take(len)?;
        let (&kind, data) = body.split_first().ok_or_else(|| error("an empty subpacket"))?;
        subpackets.push((kind, data));
    }
    Ok(subpackets)
}

fn u32_be(bytes: &[u8]) -> io::Result<u32> {
    bytes.try_into().map(u32::from_be_bytes).map_err(|_| error("a time that is not 4 bytes"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02X}");
        s
    })
}

/// Bounds-checked reads from the front of a slice.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if n > self.0.len() {
            return Err(error("truncated"));
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }

    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> io::Result<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().expect("2 bytes")))
    }

    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().expect("4 bytes")))
    }

    /// A multiprecision integer: its length in bits, then its bytes.
    fn mpi(&mut self) -> io::Result<&'a [u8]> {
        let bits = self.u16()?;
        self.take(usize::from(bits).div_ceil(8))
    }

    fn end(&self) -> io::Result<()> {
        match self.0.is_empty() {
            true => Ok(()),
            false => Err(error("bytes after the end")),
        }
    }
}

/// Keys and signatures made the way GnuPG makes them, for tests.
#[cfg(test)]
pub mod testing {
    use super::*;
    use rsa::PrivateKey;

    /// A new key; its file, as `gpg --export` writes one, expires `expires` seconds
    /// after `created` (never if 0).
    pub fn key(created: u32, expires: u32) -> (PrivateKey, Vec<u8>, [u8; 20]) {
        let private = PrivateKey::new(&mut getrandom_04::SysRng, 1024).unwrap();
        let public = private.to_public_key();
        let body = [&[4][..], &created.to_be_bytes(), &[RSA], &mpi(&public.n().to_be_bytes()), &mpi(&public.e().to_be_bytes())].concat();
        let mut hash = Sha1::new();
        hash.update([0x99]);
        hash.update((body.len() as u16).to_be_bytes());
        hash.update(&body);
        let fingerprint: [u8; 20] = hash.finalize().into();
        let uid = b"Test <test@example.com>";
        let mut subpackets = vec![(CREATED, created.to_be_bytes().to_vec())];
        if expires != 0 {
            subpackets.push((KEY_EXPIRES, expires.to_be_bytes().to_vec()));
        }
        // The certification is not checked when a key is read: any value will do.
        let certification = signature(0x13, SHA256, &issuer(&fingerprint, subpackets), &[0; 2], b"\x00\x08\xff");
        let file = [packet(PUBLIC_KEY, &body), packet(USER_ID, uid), packet(SIGNATURE, &certification)].concat();
        (private, file, fingerprint)
    }

    /// The hashed subpackets of a signature by `fingerprint`.
    pub fn issuer(fingerprint: &[u8; 20], mut subpackets: Vec<(u8, Vec<u8>)>) -> Vec<(u8, Vec<u8>)> {
        subpackets.insert(0, (ISSUER_FINGERPRINT, [&[4][..], fingerprint].concat()));
        subpackets
    }

    /// `text` clearsigned by each of `signers` with SHA-512, signed at `created`.
    pub fn clearsign(text: &str, signers: &[(&PrivateKey, [u8; 20])], created: u32) -> String {
        let signatures: Vec<u8> = signers
            .iter()
            .flat_map(|(key, fingerprint)| {
                let subpackets = issuer(fingerprint, vec![(CREATED, created.to_be_bytes().to_vec())]);
                packet(SIGNATURE, &sign(text, key, &subpackets))
            })
            .collect();
        armor(text, &signatures)
    }

    /// `text` and the packets `signatures` as a cleartext-signed message.
    pub fn armor(text: &str, signatures: &[u8]) -> String {
        let escaped: String = text.lines().map(|l| if l.starts_with('-') { format!("- {l}\n") } else { format!("{l}\n") }).collect();
        let base64 = Base64::encode_string(signatures);
        let wrapped: Vec<_> = base64.as_bytes().chunks(64).map(|c| std::str::from_utf8(c).unwrap()).collect();
        format!(
            "-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA512\n\n{escaped}-----BEGIN PGP SIGNATURE-----\n\n{}\n=AAAA\n-----END PGP SIGNATURE-----\n",
            wrapped.join("\n")
        )
    }

    /// The body of a canonical-text signature of `text` (lines ending in LF).
    pub fn sign(text: &str, key: &PrivateKey, subpackets: &[(u8, Vec<u8>)]) -> Vec<u8> {
        let canonical = text.lines().map(|l| l.trim_end_matches([' ', '\t'])).collect::<Vec<_>>().join("\r\n");
        let unsigned = signature(CANONICAL_TEXT, SHA512, subpackets, &[0; 2], &[]);
        let hashed_len = 6 + u16::from_be_bytes([unsigned[4], unsigned[5]]) as usize;
        let hashed = &unsigned[..hashed_len];
        let digest = Sha512::new()
            .chain_update(canonical.as_bytes())
            .chain_update(hashed)
            .chain_update([4, 0xff])
            .chain_update((hashed.len() as u32).to_be_bytes())
            .finalize();
        let value = key.sign(Pkcs1v15Sign::new::<Sha512>(), &digest).unwrap();
        signature(CANONICAL_TEXT, SHA512, subpackets, &digest[..2], &mpi(&value))
    }

    fn signature(kind: u8, hash: u8, hashed: &[(u8, Vec<u8>)], left16: &[u8], value: &[u8]) -> Vec<u8> {
        let hashed: Vec<u8> = hashed.iter().flat_map(|(k, d)| [&[d.len() as u8 + 1, *k][..], d].concat()).collect();
        [&[4, kind, RSA, hash][..], &(hashed.len() as u16).to_be_bytes(), &hashed, &[0, 0], left16, value].concat()
    }

    /// A new-format packet.
    pub fn packet(tag: u8, body: &[u8]) -> Vec<u8> {
        let len = body.len() as u32;
        [&[0xc0 | tag, 255][..], &len.to_be_bytes(), body].concat()
    }

    fn mpi(bytes: &[u8]) -> Vec<u8> {
        let bytes = &bytes[bytes.iter().take_while(|&&b| b == 0).count()..];
        let bits = (bytes.len() * 8) as u16 - bytes.first().map_or(8, |b| b.leading_zeros() as u16);
        [&bits.to_be_bytes()[..], bytes].concat()
    }
}

#[cfg(test)]
mod tests {
    use super::{testing::*, *};

    /// Radxa's `InRelease` for `a733-trixie` as fetched on 2026-12-05: signed by an
    /// unknown key, then by the 2024 key.
    const INRELEASE: &[u8] = include_bytes!("../testdata/a733-trixie-InRelease");
    const RADXA_2024: &[u8] = include_bytes!("../../keys/radxa-archive-2024.gpg");
    const RADXA_2025: &[u8] = include_bytes!("../../keys/radxa-archive-2025.gpg");

    fn error<T>(result: io::Result<T>) -> String {
        result.err().expect("verification should fail").to_string()
    }

    #[test]
    fn radxas_key() {
        let key = Key::parse(RADXA_2024).unwrap();
        assert_eq!(key.fingerprint(), "EF181314AFE1834694A34CC65D93177D0752732A");
        // Created 2024-03-22, for five years.
        assert_eq!(key.expires, Some(0x65fd3caf + 0x09671891));
    }

    #[test]
    fn radxas_inrelease_verifies() {
        let text = verify_cleartext(INRELEASE, &[Key::parse(RADXA_2024).unwrap()]).unwrap();
        assert!(text.starts_with("Origin: a733-trixie\n"), "{text}");
        assert!(text.contains(" d27bb2a6b6e27e4ac06680574d34d773e2648cb458e2b0d1356089c5cff24191   164663 main/binary-arm64/Packages\n"));
        assert!(!text.contains("PGP"));
    }

    #[test]
    fn its_first_signature_verifies_on_its_own() {
        let text = verify_cleartext(INRELEASE, &[Key::parse(RADXA_2025).unwrap()]).unwrap();
        assert_eq!(text, verify_cleartext(INRELEASE, &[Key::parse(RADXA_2024).unwrap()]).unwrap());
    }

    #[test]
    fn a_flipped_byte_does_not_verify() {
        let key = Key::parse(RADXA_2024).unwrap();
        let mut message = INRELEASE.to_vec();
        let at = message.windows(7).position(|w| w == b"164663 ").unwrap();
        message[at] = b'2';
        let err = error(verify_cleartext(&message, &[key]));
        assert!(err.contains("EF181314AFE1834694A34CC65D93177D0752732A: does not verify"), "{err}");
    }

    #[test]
    fn a_key_not_pinned_is_passed_over() {
        let (_, file, _) = key(1, 0);
        let err = error(verify_cleartext(INRELEASE, &[Key::parse(&file).unwrap()]));
        assert!(err.contains("4AEC337235A97EDD397E3DCD67A474DD40402951: not pinned"), "{err}");
        assert!(err.contains("EF181314AFE1834694A34CC65D93177D0752732A: not pinned"), "{err}");
    }

    const TEXT: &str = "Suite: test\n-dash\ntrailing  \n\nSHA256:\n abc 1 main/binary-arm64/Packages\n";

    #[test]
    fn signed_here() {
        let (pinned, file, fingerprint) = key(1000, 0);
        let (other, _, other_fingerprint) = key(1000, 0);
        let key = Key::parse(&file).unwrap();
        for signers in [&[(&pinned, fingerprint)][..], &[(&other, other_fingerprint), (&pinned, fingerprint)]] {
            let text = verify_cleartext(clearsign(TEXT, signers, 2000).as_bytes(), std::slice::from_ref(&key)).unwrap();
            // As signed: without the trailing white space.
            assert_eq!(text, TEXT.replace("trailing  ", "trailing"));
        }
        // A signature that cannot be read, such as a v5 one, is passed over.
        let created = issuer(&fingerprint, vec![(CREATED, 2000u32.to_be_bytes().to_vec())]);
        let signatures = [packet(SIGNATURE, &[5, 1, 1, 10]), packet(SIGNATURE, &sign(TEXT, &pinned, &created))].concat();
        verify_cleartext(armor(TEXT, &signatures).as_bytes(), std::slice::from_ref(&key)).unwrap();
        let err = error(verify_cleartext(armor(TEXT, &signatures[..10]).as_bytes(), std::slice::from_ref(&key)));
        assert!(err.contains("a signature: a version 5 signature"), "{err}");
        let err = error(verify_cleartext(clearsign(TEXT, &[(&other, other_fingerprint)], 2000).as_bytes(), &[key]));
        assert!(err.contains("not pinned") && !err.contains("does not verify"), "{err}");
    }

    #[test]
    fn signed_by_one_key_in_the_name_of_another() {
        let (_, file, fingerprint) = key(1000, 0);
        let (other, _, _) = key(1000, 0);
        let err = error(verify_cleartext(clearsign(TEXT, &[(&other, fingerprint)], 2000).as_bytes(), &[Key::parse(&file).unwrap()]));
        assert!(err.contains("does not verify"), "{err}");
    }

    #[test]
    fn a_key_signs_until_it_expires() {
        let (private, file, fingerprint) = key(1000, 500);
        let key = Key::parse(&file).unwrap();
        verify_cleartext(clearsign(TEXT, &[(&private, fingerprint)], 1500).as_bytes(), std::slice::from_ref(&key)).unwrap();
        let err = error(verify_cleartext(clearsign(TEXT, &[(&private, fingerprint)], 1501).as_bytes(), &[key]));
        assert!(err.contains("after the key expired"), "{err}");
    }

    #[test]
    fn only_the_signed_message() {
        let (private, file, fingerprint) = key(1000, 0);
        let key = Key::parse(&file).unwrap();
        let signed = clearsign(TEXT, &[(&private, fingerprint)], 2000);
        let refusals = [
            (format!("Suite: evil\n{signed}"), "does not start with a signed message"),
            (format!("{signed}Suite: evil\n"), "more after the signature"),
            (signed.replace("Hash: SHA512", "Hash: SHA512\nSuite: evil"), "a bad header"),
            (signed.replace("- -dash", "-dash"), "a dash line"),
            (signed.replace("Suite: test", "Suite: evil"), "does not verify"),
        ];
        for (message, expected) in refusals {
            let err = error(verify_cleartext(message.as_bytes(), std::slice::from_ref(&key)));
            assert!(err.contains(expected), "{expected}: {err}");
        }
        // Trailing white space and line endings are not signed.
        let crlf = signed.replace("trailing  \n", "trailing\n").replace('\n', "\r\n");
        verify_cleartext(crlf.as_bytes(), &[key]).unwrap();
    }

    #[test]
    fn other_kinds_of_signature_are_refused() {
        let (private, file, fingerprint) = key(1000, 0);
        let key = Key::parse(&file).unwrap();
        let created = (CREATED, 2000u32.to_be_bytes().to_vec());
        let critical = (CRITICAL | 20, b"notation".to_vec());
        let body = sign(TEXT, &private, &issuer(&fingerprint, vec![created, critical]));
        let signature = Signature::parse(&body).unwrap();
        let err = error(signature.verify(b"", &key));
        assert!(err.contains("a critical subpacket of type 20"), "{err}");
        for (at, value, expected) in [(1, 0x00, "a signature of type 0"), (3, 2, "hash algorithm 2")] {
            let mut body = sign(TEXT, &private, &issuer(&fingerprint, vec![(CREATED, 2000u32.to_be_bytes().to_vec())]));
            body[at] = value;
            let err = error(Signature::parse(&body).unwrap().verify(b"", &key));
            assert!(err.contains(expected), "{err}");
        }
    }

    #[test]
    fn malformed_packets() {
        for bad in [&[0x00][..], &[0xc2, 0xe1], &[0x8b], &[0xc2, 10, 1, 2]] {
            assert!(packets(bad).is_err(), "{bad:?}");
        }
        assert!(Key::parse(&packet(USER_ID, b"x")).is_err());
    }
}
