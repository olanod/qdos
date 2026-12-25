//! English text to the phonemes that the model was taught: those of `misaki`
//! (<https://github.com/hexgrad/misaki>, Apache-2.0), by its list of words, and by the CMU Pronouncing
//! Dictionary for what is not in it. The rules for endings and for short words that change with the next
//! one are misaki's, too. It knows what kind of word each is; ours go by the word before.

use std::{collections::HashMap, io, iter};

use serde::Deserialize;

use crate::{
    letters::pronounced,
    text::{plain, sentences},
};

/// The phonemes of a piece that the model says in one go, at most: about 10 s of speech.
const PIECE: usize = 160;

/// A sentence with fewer is said in one go with the next: alone it would be slow and stiff.
const SHORT: usize = 30;

const STRESS: [char; 2] = ['ˈ', 'ˌ'];
const VOWELS: &str = "AIOQWYaiuæɑɒɔəɛɜɪʊʌᵻ";
/// After one of them a `t` before an ending with a vowel is a flap, as in `waiting`.
const FLAPS: &str = "AIOWYiuæɑəɛɪɹʊʌ";

/// The letters of a word that others are made of, at least: `red` is no `re` with a `d`.
const STEM: usize = 3;

/// So many capitals at most are short for something, as `HDMI` is, and so many small letters, as `ui`.
const CAPITALS: usize = 4;
const SMALL: usize = 2;
/// And so many small ones as of the capitals, if they begin with two consonants as no word does, for in a line
/// that is all in capitals they are small here. These are what words and names begin with.
const BEGINNINGS: &str = "bh bl br ch cl cr cz dh dr dw dz fl fr gh gl gn gr gw kh kl kn kr kw ll ng ph pl pr ps qu \
    rh sc sh sk sl sm sn sp sr st sv sw sz th tr ts tw tz vl wh wr zh";

/// The words before one that is a verb, if it is said in another way then: a record, but to record.
const BEFORE_VERB: &[&str] = &[
    "to", "will", "would", "can", "could", "should", "may", "might", "must", "shall", "don't", "doesn't", "didn't",
    "can't", "won't", "let's", "please", "i", "you", "we", "they", "i'll", "you'll", "we'll", "they'll", "who",
];

/// Words, and the phonemes of each.
type Words = HashMap<String, String>;

pub struct English {
    words: Words,
    /// For what is not in the first.
    more: Words,
    /// How some are said as a verb.
    verbs: Words,
    /// And some at the end of a phrase.
    last: Words,
}

/// A word in the first list: one way to say it, or some by its kind.
#[derive(Deserialize)]
#[serde(untagged)]
enum Said {
    One(String),
    ByKind(HashMap<String, Option<String>>),
}

impl English {
    /// Reads the two lists, of which the first goes before.
    pub fn new(words: &[u8], more: &[u8]) -> io::Result<Self> {
        let list: HashMap<String, Said> = serde_json::from_slice(words)?;
        let (words, verbs, last) = (Words::new(), Words::new(), Words::new());
        let mut english = Self { words, more: serde_json::from_slice(more)?, verbs, last };
        let mut letters = Vec::new();
        for (word, said) in list {
            let mut kinds = match said {
                Said::One(said) => HashMap::from([("DEFAULT".into(), Some(said))]),
                Said::ByKind(kinds) => kinds,
            };
            // In capitals and as a noun, such as `IT`, it is letters: two are taken for that.
            if kinds.get("NOUN").is_some_and(Option::is_none) && word.len() == 2 {
                letters.push(word);
                continue;
            }
            // The model knows only these signs for the two.
            let mut kind = |name| kinds.remove(name).flatten().map(|said| said.replace('ɾ', "T").replace('ʔ', "t"));
            english.verbs.extend(kind("VERB").map(|said| (word.clone(), said)));
            english.last.extend(kind("None").map(|said| (word.clone(), said)));
            english.words.extend(kind("DEFAULT").map(|said| (word, said)));
        }
        let letters: Vec<_> = letters.into_iter().map(|word| (english.spelled(&word), word)).collect();
        english.words.extend(letters.into_iter().map(|(said, word)| (word, said)));
        Ok(english)
    }

    /// The phonemes of the text, in pieces to be said one after the other: its sentences, and parts of
    /// those that are long. None if there is nothing to say in it.
    pub fn pieces(&self, text: &str) -> Vec<String> {
        let mut whole: Vec<String> = Vec::new();
        for sentence in sentences(text) {
            let sentence = self.sentence(&sentence);
            let length = |text: &str| text.chars().count();
            match whole.last_mut() {
                Some(last) if length(last) < SHORT && length(last) + length(&sentence) < PIECE => {
                    *last += &format!(" {sentence}");
                }
                _ => whole.push(sentence),
            }
        }
        let mut pieces = Vec::new();
        for whole in &whole {
            let mut rest = whole.as_str();
            while let Some((piece, after)) = cut(rest) {
                pieces.push(piece.into());
                rest = after;
            }
            pieces.push(rest.into());
        }
        // Letters of another script have no phonemes.
        pieces.retain(|piece: &String| piece.contains(|c: char| c.is_alphabetic() && !STRESS.contains(&c)));
        pieces
    }

    /// All that there are in the lists.
    #[cfg(test)]
    pub fn phonemes(&self) -> impl Iterator<Item = char> {
        let lists = [&self.words, &self.more, &self.verbs, &self.last];
        lists.into_iter().flat_map(|list| list.values()).flat_map(|said| said.chars())
    }

    fn sentence(&self, sentence: &str) -> String {
        let tokens: Vec<_> = tokens(sentence).collect();
        // From the end, as a word may depend on the next.
        let (mut said, mut next) = (Vec::new(), None);
        let mut rest = tokens.iter().rev();
        while let Some(token) = rest.next() {
            if !token.starts_with(char::is_alphabetic) {
                if !matches!(*token, " " | "“" | "”" | "(" | ")") {
                    next = None;
                }
                said.push((*token).to_owned());
                continue;
            }
            let before = rest.clone().find(|token| **token != " ").copied().unwrap_or_default();
            let sound = self.word(token, before, next);
            next = sound.chars().find(|c| !STRESS.contains(c)).map(|c| VOWELS.contains(c));
            said.push(sound);
        }
        said.reverse();
        said.concat()
    }

    /// How `word` is said after the word or mark `before`. `next` is whether the next one begins with a
    /// vowel, and none at the end of a phrase.
    fn word(&self, word: &str, before: &str, next: Option<bool>) -> String {
        let (name, word) = (word, &*word.chars().map(plain).collect::<String>());
        let small = word.to_lowercase();
        let own = match (&*small, next) {
            ("a", Some(_)) => "ɐ",
            ("an", _) => "ɐn",
            ("the", Some(true)) => "ði",
            ("the", _) => "ðə",
            ("to", Some(true)) => "tʊ",
            ("to", Some(false)) => "tə",
            ("in", Some(_)) => "ɪn",
            ("in", None) => "ˈɪn",
            ("i", _) => "ˌI",
            _ => "",
        };
        if !own.is_empty() {
            return own.into();
        }
        let verb = BEFORE_VERB.contains(&&*before.to_lowercase()).then(|| self.verbs.get(&small)).flatten();
        let last = || self.last.get(&small).filter(|_| next.is_none());
        let said = verb.or_else(last).cloned();
        let said = said.or_else(|| self.known(&self.words, word)).or_else(|| self.known(&self.more, word));
        let said = said.filter(|said| means(said, name));
        let said = said.unwrap_or_else(|| self.unknown(name));
        // One with a capital is never without any stress.
        if small == word { said } else { stressed(said) }
    }

    /// The word if it is in the list, or only its stem without an `s`, `ed` or `ing`.
    fn known(&self, list: &Words, word: &str) -> Option<String> {
        let small = &word.to_lowercase();
        let whole = list.get(word).or_else(|| list.get(small)).cloned();
        whole.or_else(|| self.with_ending(list, word)).or_else(|| self.with_ending(list, small))
    }

    fn with_ending(&self, list: &Words, word: &str) -> Option<String> {
        let listed = |stem: &str| list.get(stem).filter(|_| stem.len() >= STEM).cloned();
        let stem = |ending: &str, then: &str| listed(&format!("{}{then}", word.strip_suffix(ending)?));
        // With its last letter doubled, as in `running`.
        let doubled = |ending: &str| {
            let stem = word.strip_suffix(ending)?;
            let last = stem.chars().next_back()?;
            listed(stem.strip_suffix(last)?).filter(|_| stem.ends_with(&format!("{last}{last}")))
        };
        // Letters, as in `PDFs`.
        let letters = |ending: &str| {
            let stem = word.strip_suffix(ending).filter(|stem| stem.len() > 1 && stem.chars().all(char::is_uppercase));
            stem.map(|stem| self.spelled(stem))
        };
        let s = stem("'s", "").or_else(|| stem("s", "")).or_else(|| stem("es", "")).or_else(|| stem("ies", "y"));
        if let Some(said) = s.or_else(|| letters("'s")).or_else(|| letters("s")) {
            return Some(with_s(said));
        }
        let ed = stem("d", "").or_else(|| stem("ed", "")).or_else(|| stem("ied", "y"));
        if let Some(said) = ed.or_else(|| doubled("ed")) {
            return Some(match said.chars().next_back()? {
                'p' | 'k' | 'f' | 'θ' | 'ʃ' | 's' | 'ʧ' => said + "t",
                'd' => said + "ᵻd",
                't' => flapped(said) + "ᵻd",
                _ => said + "d",
            });
        }
        let ing = stem("ing", "").or_else(|| stem("ing", "e")).or_else(|| doubled("ing"));
        ing.map(|said| stressed(flapped(said) + "ɪŋ"))
    }

    /// A word with hyphens by its parts, one of two known words by these, and any other by its letters: as
    /// a name that one reads for the first time, or each by its own if one can't, or it is short for something.
    fn unknown(&self, word: &str) -> String {
        if word.contains('-') {
            return word.split('-').map(|part| self.word(part, "", Some(false))).collect::<Vec<_>>().join(" ");
        }
        if let Some(name) = word.strip_suffix("'s") {
            return with_s(self.word(name, "", Some(false)));
        }
        let (name, word) = (word, &*word.chars().map(plain).collect::<String>());
        // Of two of three letters each it is rather a name, such as `Ayelet`.
        let two = (STEM..word.len()).rev().filter(|_| word.len() > 2 * STEM).filter_map(|at| word.split_at_checked(at));
        let two = two.filter(|(_, other)| other.len() >= STEM).find_map(|(one, other)| {
            let other = self.known(&self.words, other)?;
            Some(self.known(&self.words, one)? + &other.replace('ˈ', "ˌ"))
        });
        let (small, length) = (word.chars().all(char::is_lowercase), word.len());
        let short = length <= CAPITALS && (word.chars().all(char::is_uppercase) || small && begins_oddly(word))
            || length <= SMALL && small;
        two.or_else(|| pronounced(name).filter(|_| !short)).unwrap_or_else(|| self.spelled(word))
    }

    /// The letters by their names, with the stress on the last.
    fn spelled(&self, letters: &str) -> String {
        let names = letters.chars().filter_map(|c| self.words.get(&c.to_uppercase().to_string()));
        let said = names.map(|name| name.replace('ˈ', "ˌ")).collect::<String>();
        match said.rsplit_once('ˌ') {
            Some((before, last)) => format!("{before}ˈ{last}"),
            None => said,
        }
    }
}

/// Whether a word in small letters begins with two consonants as none does.
fn begins_oddly(word: &str) -> bool {
    let two = word.get(..2).filter(|two| two.is_ascii() && !two.contains(['a', 'e', 'i', 'o', 'u', 'y']));
    two.is_some_and(|two| !BEGINNINGS.split(' ').any(|own| own == two))
}

/// Whether what is `said` for a word without accents is this `name`, too: `Nicolás` is not `Nicolas`, as its
/// accent tells where the stress is. An `é` does only as the last vowel: not in `Céline`.
fn means(said: &str, name: &str) -> bool {
    let small = name.to_lowercase();
    let last = small.rsplit_once('é').is_some_and(|(_, end)| !end.contains(|c| "aeiouy".contains(plain(c))));
    let marked = name.starts_with(char::is_uppercase) && (last || small.contains(['á', 'í', 'ó', 'ú', 'ñ']));
    // Whether the first vowel has the stress, and how many follow the one that has.
    let place = |said: &str| {
        let is_vowel = |c| VOWELS.contains(c) || c == 'ᵊ';
        let (before, after) = said.split_once('ˈ')?;
        Some((!before.contains(is_vowel), after.chars().filter(|c| is_vowel(*c)).count()))
    };
    let own = pronounced(name).filter(|_| marked);
    own.is_none_or(|own| place(said) == place(&own) && (!small.contains('ñ') || said.contains("nj")))
}

/// Of more than one, or of whose something is.
fn with_s(said: String) -> String {
    let ending = match said.chars().next_back() {
        Some('p' | 't' | 'k' | 'f' | 'θ') => "s",
        Some('s' | 'z' | 'ʃ' | 'ʒ' | 'ʧ' | 'ʤ') => "ᵻz",
        _ => "z",
    };
    said + ending
}

/// Before an ending with a vowel.
fn flapped(said: String) -> String {
    let flap = said.strip_suffix('t').filter(|stem| stem.ends_with(|c| FLAPS.contains(c)));
    flap.map(|stem| format!("{stem}T")).unwrap_or(said)
}

/// With a light stress if there is none.
fn stressed(said: String) -> String {
    match said.find(|c| VOWELS.contains(c)).and_then(|at| said.split_at_checked(at)) {
        Some((before, rest)) if !said.contains(STRESS) => format!("{before}ˌ{rest}"),
        _ => said,
    }
}

/// The words of a sentence, and one by one all else in it.
fn tokens(sentence: &str) -> impl Iterator<Item = &str> {
    let mut rest = sentence;
    iter::from_fn(move || {
        let in_word = |c: char| c.is_alphabetic() || matches!(c, '\'' | '-');
        let first = rest.chars().next()?;
        let end = if in_word(first) { rest.find(|c| !in_word(c)).unwrap_or(rest.len()) } else { first.len_utf8() };
        let (token, after) = rest.split_at_checked(end)?;
        rest = after;
        Some(token)
    })
}

/// The first piece of a sentence that is too long, and what follows it: up to its last mark, if that is
/// not near the beginning, or else to its last space.
fn cut(sentence: &str) -> Option<(&str, &str)> {
    let (end, _) = sentence.char_indices().nth(PIECE)?;
    let (most, _) = sentence.split_at_checked(end)?;
    let mark = most.rfind([',', ';', ':', '—', ')']).filter(|at| *at > end / 4);
    let at = mark.map(|at| sentence.ceil_char_boundary(at + 1)).or_else(|| most.rfind(' ')).unwrap_or(end);
    let (piece, rest) = sentence.split_at_checked(at)?;
    Some((piece.trim(), rest.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lists as the real ones, of a few words.
    fn english() -> English {
        let words = r#"{
            "A": "ˈA", "D": "dˈi", "F": "ˈɛf", "I": "ˈI", "P": "pˈi", "S": "ˈɛs", "T": "tˈi", "U": "jˈu",
            "IT": { "DEFAULT": "ɪt", "NOUN": null }, "it": "ɪt", "and": "ænd", "Mia": "mˈiə", "for": "fɔɹ",
            "record": { "DEFAULT": "ɹˈɛkəɹd", "VERB": "ɹəkˈɔɹd" }, "by": { "DEFAULT": "bI", "None": "bˈI" },
            "wait": "wˈAt", "run": "ɹˈʌn", "use": "jˈuz", "box": "bˈɑks", "city": "sˈɪɾi", "go": "ɡˌO", "hour": "ˈWəɹ",
            "nicolas": "nˈɪkləs", "sofia": "sOfˈiə",
            "carry": "kˈæɹi", "day": "dˈA", "light": "lˈIt", "to": "tu", "stop": "stˈɑp", "end": "ˈɛnd"
        }"#;
        English::new(words.as_bytes(), r#"{ "olga": "ˈOlɡə", "days": "no" }"#.as_bytes()).unwrap()
    }

    fn said(text: &str) -> String {
        english().pieces(text).join("|")
    }

    #[test]
    fn words_are_as_in_the_lists() {
        assert_eq!(said("Mia and Olga."), "mˈiə ænd ˈOlɡə.");
        assert_eq!(said("city"), "sˈɪTi", "the model has another sign for it");
        assert_eq!(said("And"), "ˌænd", "a capital has a stress");
    }

    #[test]
    fn endings_are_added() {
        let all = [
            ("waits", "wˈAts"), ("runs", "ɹˈʌnz"), ("boxes", "bˈɑksᵻz"), ("cities", "sˈɪTiz"), ("Olga's", "ˈOlɡəz"),
            ("used", "jˈuzd"), ("waited", "wˈATᵻd"), ("stopped", "stˈɑpt"), ("carried", "kˈæɹid"),
            ("waiting", "wˈATɪŋ"), ("using", "jˈuzɪŋ"), ("running", "ɹˈʌnɪŋ"), ("days", "dˈAz"),
        ];
        for (word, phonemes) in all {
            assert_eq!(said(word), phonemes, "{word}");
        }
    }

    #[test]
    fn short_words_go_by_the_next() {
        assert_eq!(said("a day"), "ɐ dˈA");
        assert_eq!(said("the day, the hour, the “end”"), "ðə dˈA, ði ˈWəɹ, ði “ˈɛnd”");
        assert_eq!(said("to run to it, to"), "tə ɹˈʌn tʊ ɪt, tu");
        assert_eq!(said("in it. it in"), "ɪn ɪt. ɪt ˈɪn");
        assert_eq!(said("by day by"), "bI dˈA bˈI");
        assert_eq!(said("a record to record"), "ɐ ɹˈɛkəɹd tə ɹəkˈɔɹd");
    }

    #[test]
    fn what_is_in_no_list_is_said_all_the_same() {
        assert_eq!(said("PDFs and it"), "pˌidˌiˈɛfs ænd ɪt");
        assert_eq!(said("IT and it"), "ˌItˈi ænd ɪt");
        assert_eq!(said("AND IT"), "ænd ɪt", "all in capitals");
        assert_eq!(said("daylight"), "dˈAlˌIt");
        assert_eq!(said("day-light"), "dˈA lˈIt");
        assert_eq!(said("pfft"), "pˌiˌɛfˌɛftˈi");
        assert_eq!(said("PITU and Pitu"), "pˌiˌItˌijˈu ænd pˈitu", "by its letters if it is short for something");
        assert_eq!(said("spud tipu fudi"), "spˈud tˈipu fˈudi");
        assert_eq!(said("şef"), "ʃˈɛf", "its first letter is one, of two bytes");
        assert_eq!(said("TPUD AND IT"), "tˌipˌijˌudˈi ænd ɪt", "small there, and no beginning of a word");
        assert_eq!(said("Nicolas and Nicolás and Sofía"), "nˈɪkləs ænd nˌikOlˈɑs ænd sOfˈiə");
        assert_eq!(said("Nuño's and Stoplight"), "nˈunjOz ænd stˈɑplˌIt");
    }

    #[test]
    fn sentences_are_said_one_by_one_but_short_ones() {
        let day = "day and day and day and day.";
        assert_eq!(english().pieces(&format!("{day} Day. {day}")).len(), 2);
    }

    #[test]
    fn a_long_sentence_is_cut() {
        let day = "day and ";
        let pieces = english().pieces(&format!("{}day, {}day.", day.repeat(8), day.repeat(40)));
        assert!(pieces.iter().all(|piece| piece.chars().count() <= PIECE), "{pieces:?}");
        assert!(pieces[0].ends_with("dˈA,"), "at its mark: {}", pieces[0]);
        assert_eq!(pieces.join(" "), said(&format!("{}day, {}day.", day.repeat(8), day.repeat(40))).replace('|', " "));
        let word = english().pieces(&"pft".repeat(300));
        assert!(word.iter().all(|piece| piece.chars().count() <= PIECE));
    }

    /// Whatever an app sends.
    #[test]
    fn no_text_makes_it_fail() {
        let signs = [
            "", " ", "\n", ".", "…", "'", "’", "-", "a", "É", "ß",
            "İ", "ŉ", "中", "🙂", "\u{301}", "\0", "$", "9", "ñ", "ł", ",", ":", "th", "“", "IT",
        ];
        let english = english();
        let mut seed = 1u64;
        for _ in 0..20_000 {
            let text: String = (0..12).map(|_| {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                signs[(seed >> 33) as usize % signs.len()]
            }).collect();
            for piece in english.pieces(&text) {
                assert!(!piece.contains('\n') && piece.chars().count() <= PIECE, "{text:?}: {piece:?}");
            }
        }
        assert!(english.pieces(" 🙂 … 中!").is_empty());
    }
}
