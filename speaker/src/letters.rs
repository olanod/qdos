//! How a word that is in no list is said, by its letters. It is most likely a name, of any language, so its
//! vowels are those of most of them, as in `Marea`, and its other letters mostly as in English.

/// Letters of some languages, as English would write them.
const ELSEWHERE: &[(&str, &str)] = &[
    ("āăą", "a"), ("ēĕėęě", "e"), ("īĭįı", "i"), ("ōŏőœ", "o"), ("ūŭůűų", "u"), ("æ", "e"), ("ß", "s"), ("ćč", "ch"),
    ("đď", "d"), ("ğ", ""), ("ł", "w"), ("ñńň", "ny"), ("ř", "r"), ("śšşș", "sh"), ("ťțţ", "t"),
    ("źżž", "zh"), ("'\u{307}", ""),
];

/// Letters and their phonemes, two before one.
const OTHERS: &[(&str, &str)] = &[
    ("ch", "ʧ"), ("ck", "k"), ("cz", "ʧ"), ("dh", "d"), ("gh", "ɡ"), ("kh", "k"), ("ng", "ŋ"), ("ph", "f"),
    ("qu", "kw"), ("rh", "ɹ"), ("sh", "ʃ"), ("sz", "ʃ"), ("th", "θ"), ("tz", "ts"), ("wh", "w"), ("zh", "ʒ"),
    ("b", "b"), ("c", "k"), ("d", "d"), ("f", "f"), ("g", "ɡ"), ("h", "h"), ("j", "ʤ"), ("k", "k"), ("l", "l"),
    ("m", "m"), ("n", "n"), ("p", "p"), ("q", "k"), ("r", "ɹ"), ("s", "s"), ("t", "t"), ("v", "v"), ("w", "w"),
    ("x", "ks"), ("y", "j"), ("z", "z"),
];

/// Two letters that are one vowel, and its phoneme.
const PAIRS: &[(&str, char)] = &[
    ("aa", 'ɑ'), ("ai", 'I'), ("ay", 'I'), ("au", 'W'), ("aw", 'W'), ("ee", 'i'), ("ei", 'A'), ("ey", 'A'), ("oi", 'Y'),
    ("oy", 'Y'), ("oo", 'u'), ("ou", 'u'), ("ow", 'O'),
];

/// An `e` at the end is silent after these, as in `Estelle` and `Solène`, but not in `Kwame`.
const SILENT_AFTER: [&str; 8] = ["ll", "nn", "tt", "ss", "c", "an", "en", "in"];

enum Sound {
    /// A phoneme, or the letter if that depends on where it is.
    Vowel(char),
    Other(&'static str),
}

/// The phonemes of a `word`. None if it has no vowel, or a letter that is not one of ours.
pub fn pronounced(word: &str) -> Option<String> {
    let written = |c: char| ELSEWHERE.iter().find(|(own, _)| own.contains(c)).map(|(_, ours)| (*ours).to_owned());
    let word: String = word.to_lowercase().chars().map(|c| written(c).unwrap_or_else(|| c.into())).collect();
    let sounds = sounds(&word)?;
    let vowels: Vec<_> = (0..).zip(&sounds).filter(|(_, sound)| matches!(sound, Sound::Vowel(_))).collect();
    let silent_e = word.ends_with('e') && matches!(sounds.last(), Some(Sound::Other(_)));
    // The last vowel but one has the stress, or that before an `i` there, as in `Emilio`; the last in `Solène`.
    let stress = match vowels.as_slice() {
        [.., (stress, _)] if silent_e => *stress,
        [.., (stress, _), (i, Sound::Vowel('i')), (last, _)] if i + 1 == *last => *stress,
        [.., (stress, _), _] | [(stress, _)] => *stress,
        [] => return None,
    };
    let first = vowels.first().map(|(at, _)| *at);
    let light = vowels.iter().filter(|(at, _)| *at < stress).count() > 1;
    let mut said = String::new();
    for (at, sound) in (0..).zip(&sounds) {
        let vowel = match sound {
            Sound::Vowel(vowel) => *vowel,
            Sound::Other(phonemes) => {
                said += phonemes;
                continue;
            }
        };
        let after = |n: usize| match sounds.get(at + n) {
            Some(Sound::Other(phonemes)) => *phonemes,
            _ => "",
        };
        // Whether the sound after it is a part of its syllable: not if a vowel follows that.
        let open = after(1).is_empty();
        let closed = !open && !matches!(sounds.get(at + 2), Some(Sound::Vowel(_)));
        let (r, full) = (closed && after(1) == "ɹ", at == stress || Some(at) == first);
        if at == stress {
            said.push('ˈ');
        } else if light && Some(at) == first {
            said.push('ˌ');
        }
        said.push(match vowel {
            'a' if full || r => 'ɑ',
            'a' => 'ə',
            'e' if r && at != stress => 'ə',
            'e' if open => 'A',
            'e' if full || closed => 'ɛ',
            'e' => 'ə',
            'i' if closed && !silent_e => 'ɪ',
            'o' if r => 'ɔ',
            'o' => 'O',
            'u' if r => 'ʊ',
            _ => vowel,
        });
    }
    Some(said)
}

fn sounds(word: &str) -> Option<Vec<Sound>> {
    let is_vowel = |c: char| "aeiou".contains(c);
    let before_e = word.strip_suffix('e').unwrap_or_default();
    let (mut sounds, mut rest) = (Vec::new(), word);
    while let Some(c) = rest.chars().next() {
        let after = rest.strip_prefix(c)?;
        let next = after.chars().next();
        let to_vowel = next.is_some_and(is_vowel);
        let (sound, left) = if is_vowel(c) || c == 'y' && !to_vowel {
            let pair = PAIRS.iter().find_map(|(pair, said)| Some((*said, rest.strip_prefix(pair)?)));
            // But the `y` in `Maya` is the next one's.
            let pair = pair.filter(|(_, left)| !(left.starts_with(is_vowel) && matches!(next, Some('y' | 'w'))));
            match (c, after) {
                ('e', "") if SILENT_AFTER.iter().any(|end| before_e.ends_with(end)) => break,
                ('i', "e") => (Sound::Vowel('i'), ""),
                ('y', _) => (Sound::Vowel('i'), after),
                _ => pair.map_or((Sound::Vowel(c), after), |(said, left)| (Sound::Vowel(said), left)),
            }
        } else {
            let (said, left) = OTHERS.iter().find_map(|(own, said)| Some((*said, rest.strip_prefix(own)?)))?;
            let said = match c {
                // One of two.
                _ if next == Some(c) => "",
                'c' if said == "k" && matches!(next, Some('e' | 'i' | 'y')) => "s",
                'h' if !to_vowel && next != Some('y') => "",
                'j' if !to_vowel && next != Some('y') => "j",
                'n' if next == Some('k') => "ŋ",
                'n' if said == "ŋ" && left.starts_with(is_vowel) => "ŋɡ",
                'x' if sounds.is_empty() => "z",
                _ => said,
            };
            (Sound::Other(said), if next == Some(c) { after } else { left })
        };
        if !matches!(sound, Sound::Other("")) {
            sounds.push(sound);
        }
        rest = left;
    }
    Some(sounds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_said_as_they_are_written() {
        let all = [
            ("Marea", "mɑɹˈAə"), ("Zuri", "zˈuɹi"), ("Kio", "kˈiO"), ("Ilaria", "ilˈɑɹiə"), ("Kwame", "kwˈɑmA"),
            ("Solene", "sOlˈɛn"), ("Maya", "mˈɑjə"), ("Lautaro", "lWtˈɑɹO"), ("Yerai", "jˈɛɹI"),
            ("Oluwaseun", "ˌOluwəsˈAun"),
            ("Niccolo", "nikˈOlO"), ("Siddharth", "sˈidɑɹθ"), ("Wojtek", "wˈOjtɛk"), ("Meiling", "mˈAlɪŋ"),
            ("Ngozi", "ŋɡˈOzi"), ("Imke", "ˈɪmkA"), ("Nuño", "nˈunjO"), ("Ayşe", "ˈIʃA"), ("İpek", "ˈipɛk"),
            ("Małgorzata", "mˌWɡɔɹzˈɑtə"),
        ];
        for (name, phonemes) in all {
            assert_eq!(pronounced(name).as_deref(), Some(phonemes), "{name}");
        }
        for none in ["", "PDF", "Kio中", "Ὀδυσσεύς"] {
            assert_eq!(pronounced(none), None, "{none}");
        }
    }
}
