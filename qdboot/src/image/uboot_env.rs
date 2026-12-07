//! `uboot.env`, the environment file a U-Boot built with `ENV_IS_IN_FAT` loads: its
//! default environment, taken from its binary, with some variables changed or left out.
//! A file that loads replaces the default whole, so it must hold all of it.
//!
//! The file is the environment's `size` bytes: the little-endian CRC-32 of the rest,
//! then `name=value\0` entries, one more `\0` and zeros. This is the layout without a
//! redundant environment, whose header has a flag byte after the CRC.

use std::io;

use crate::board::UbootEnv;

/// The environment file for `env`, from the default environment in `firmware`.
pub fn build(firmware: &[u8], env: &UbootEnv) -> io::Result<Vec<u8>> {
    let entries = default_env(firmware)?;
    let error = |e: String| Err(io::Error::other(e));
    for name in env.set.keys().chain(&env.remove) {
        if !entries.iter().any(|(n, _)| n == name) {
            return error(format!("`{name}` is not in U-Boot's default environment"));
        }
    }
    if let Some(name) = env.remove.iter().find(|n| env.set.contains_key(*n)) {
        return error(format!("`{name}` is both set and removed"));
    }
    if let Some((name, value)) = env.set.iter().find(|(_, v)| !is_value(v.as_bytes())) {
        return error(format!("{value:?} for `{name}`: a value is printable ASCII without `\\`"));
    }

    let mut data = vec![0; 4];
    for (name, value) in entries {
        if env.remove.iter().any(|n| n == name) {
            continue;
        }
        let value = env.set.get(name).map_or(value, |v| v.as_bytes());
        data.extend([name.as_bytes(), b"=", value, b"\0"].concat());
    }
    data.push(0);
    if data.len() > env.size {
        return error(format!("the environment takes {} bytes, more than its size, {}", data.len(), env.size));
    }
    data.resize(env.size, 0);
    let crc = crc32fast::hash(&data[4..]);
    data[..4].copy_from_slice(&crc.to_le_bytes());
    Ok(data)
}

/// The default environment in a U-Boot binary, as `(name, value)` pairs in its order: the
/// one run of `name=value\0` strings that has `bootdelay`, which U-Boot's default always
/// has, ends in a second `\0`, and starts after a `\0\0` or at the start. Anything else,
/// none or more than one, is an error rather than a guess.
fn default_env(firmware: &[u8]) -> io::Result<Vec<(&str, &[u8])>> {
    // Each run ending in "\0\0": where it starts, whether a "\0\0" is before it, and its
    // entries.
    let mut found = Vec::new();
    let (mut start, mut clean, mut run) = (0, true, Vec::new());
    let (mut at, mut after_empty) = (0, true);
    // The last piece has no `\0` after it.
    for piece in firmware.split_inclusive(|&b| b == 0).filter_map(|s| s.strip_suffix(b"\0")) {
        if piece.is_empty() {
            if run.iter().any(|&(name, _)| name == "bootdelay") {
                found.push((start, clean, std::mem::take(&mut run)));
            }
            run.clear();
        } else if let Some(pair) = entry(piece) {
            if run.is_empty() {
                (start, clean) = (at, after_empty);
            }
            run.push(pair);
        } else {
            run.clear();
        }
        after_empty = piece.is_empty();
        at += piece.len() + 1;
    }
    match found.len() {
        0 => Err(io::Error::other("no default U-Boot environment: no run of name=value strings with bootdelay, ending in a double NUL")),
        1 => match found.remove(0) {
            (_, true, run) => Ok(run),
            (start, false, _) => Err(io::Error::other(format!(
                "the default U-Boot environment at {start:#x} follows other data, not a double NUL: where it starts is unclear"
            ))),
        },
        n => {
            let at: Vec<_> = found.iter().map(|(start, _, _)| format!("{start:#x}")).collect();
            Err(io::Error::other(format!("{n} default U-Boot environments, at {}: which one is unclear", at.join(", "))))
        }
    }
}

/// A `name=value` string: a name of printable ASCII, a value of printable ASCII or none.
fn entry(s: &[u8]) -> Option<(&str, &[u8])> {
    let eq = s.iter().position(|&b| b == b'=')?;
    let name = str::from_utf8(&s[..eq]).ok().filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_graphic()))?;
    let value = &s[eq + 1..];
    value.iter().all(|&b| b.is_ascii_graphic() || b == b' ').then_some((name, value))
}

/// A value written as given: U-Boot's import reads `\` as an escape.
fn is_value(value: &[u8]) -> bool {
    value.iter().all(|&b| (b.is_ascii_graphic() || b == b' ') && b != b'\\')
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENV: &[u8] = b"bootcmd=run distro_bootcmd\0bootdelay=3\0preboot=usb start\0mtdids=\0boot=if test -e ${x}; then run \"a\"; fi\0\0";

    fn blob(env: &[u8]) -> Vec<u8> {
        [&b"\x7fELF\x01\x02cyclic list - list cyclic functions\n\0\x09\x04\x01\0\0\x0a\0\0\0"[..], env, b"\0Removing MTD %s\0"].concat()
    }

    fn a7z() -> UbootEnv {
        toml::from_str("size = 0x10000\nset = { bootdelay = \"0\" }\nremove = [\"preboot\"]\n").unwrap()
    }

    #[test]
    fn the_default_with_changes() {
        let file = build(&blob(ENV), &a7z()).unwrap();
        assert_eq!(file.len(), 0x10000);
        assert_eq!(file[..4], crc32fast::hash(&file[4..]).to_le_bytes());
        let data = b"bootcmd=run distro_bootcmd\0bootdelay=0\0mtdids=\0boot=if test -e ${x}; then run \"a\"; fi\0\0";
        assert_eq!(&file[4..4 + data.len()], data);
        assert!(file[4 + data.len()..].iter().all(|&b| b == 0));
    }

    #[test]
    fn the_default_unchanged() {
        let env: UbootEnv = toml::from_str("size = 0x2000\n").unwrap();
        let file = build(&blob(ENV), &env).unwrap();
        assert_eq!(file.len(), 0x2000);
        assert_eq!(&file[4..4 + ENV.len()], ENV);
        assert_eq!(file[..4], crc32fast::hash(&file[4..]).to_le_bytes());
    }

    #[test]
    fn found_once_or_an_error() {
        // At the start of the binary.
        assert_eq!(default_env(ENV).unwrap().len(), 5);
        for (firmware, expected) in [
            (blob(b"bootcmd=run distro_bootcmd\0baudrate=115200\0\0"), "no default U-Boot environment"),
            // No second NUL: other data, or the end of the binary.
            ([&b"\0\0"[..], &ENV[..ENV.len() - 1], b"Removing MTD\0"].concat(), "no default U-Boot environment"),
            (ENV[..ENV.len() - 1].to_vec(), "no default U-Boot environment"),
            (blob(b"bootcmd=x\0bootdelay=3\0a\tb=c\0\0"), "no default U-Boot environment"),
            ([&blob(ENV)[..], b"\0\0", ENV].concat(), "2 default U-Boot environments, at 0x"),
            ([&b"Removing MTD\0"[..], ENV].concat(), "at 0xd follows other data"),
        ] {
            let err = default_env(&firmware).err().unwrap().to_string();
            assert!(err.contains(expected), "{err}");
        }
    }

    #[test]
    fn changes_must_fit_the_default() {
        for (env, expected) in [
            ("size = 0x10000\nset = { bootdelay = \"0\", bootdlay = \"0\" }\n", "`bootdlay` is not in U-Boot's default environment"),
            ("size = 0x10000\nremove = [\"serial#\"]\n", "`serial#` is not in U-Boot's default environment"),
            ("size = 0x10000\nset = { preboot = \"\" }\nremove = [\"preboot\"]\n", "`preboot` is both set and removed"),
            ("size = 0x10000\nset = { bootdelay = \"0\\\\n\" }\n", "\"0\\\\n\" for `bootdelay`: a value is printable ASCII"),
            ("size = 0x10000\nset = { bootdelay = \"0\\n\" }\n", "\"0\\n\" for `bootdelay`: a value is printable ASCII"),
            ("size = 0x40\n", "the environment takes 109 bytes, more than its size, 64"),
        ] {
            let err = build(&blob(ENV), &toml::from_str(env).unwrap()).err().unwrap().to_string();
            assert!(err.contains(expected), "{err}");
        }
    }
}
