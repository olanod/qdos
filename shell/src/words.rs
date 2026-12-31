//! The words that complete what the user typed so far: about 10,000 of Android's English list,
//! the commonest first, under Apache 2.0 (`words/NOTICE.txt`). `just words` makes them, and says
//! what is left out. Nothing is learned from what is typed.

/// A word a line, the commonest first.
const WORDS: &str = include_str!("../words/en.txt");

/// The word that `typed` ends in, as far as it goes.
pub fn last(typed: &str) -> &str {
    let apart = |c: char| !c.is_alphanumeric() && c != '\'';
    typed.rsplit(apart).next().unwrap_or_default().trim_start_matches('\'')
}

/// What is left to type of each word that `start` begins, however it is written, the
/// commonest first.
pub fn rests(start: &str) -> impl Iterator<Item = &'static str> {
    let begins =
        |word: &&str| word.as_bytes().get(..start.len()).is_some_and(|b| b.eq_ignore_ascii_case(start.as_bytes()));
    let words = WORDS.lines().filter(|_| !start.is_empty()).filter(begins);
    words.filter_map(|word| word.get(start.len()..)).filter(|rest| !rest.is_empty())
}

/// Whether an English `word` has a capital in the middle of a sentence too, as a name does; none if the list doesn't
/// have it. After an apostrophe it may have what the list hasn't.
pub fn is_name(word: &str) -> Option<bool> {
    let stem = word.split(['\'', '’']).next().unwrap_or_default();
    let has = |word: &str| WORDS.lines().any(|known| known == word);
    if stem == "I" || has(stem) {
        return Some(stem.starts_with(char::is_uppercase));
    }
    (stem.len() == 1 || [word, stem].iter().any(|word| has(&word.to_lowercase()))).then_some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_commonest_words_come_first() {
        let words = |start: &str| rests(start).take(3).map(|rest| [start, rest].concat()).collect::<Vec<_>>();
        assert_eq!(words("t"), ["the", "to", "this"]);
        assert_eq!(words("Gre"), ["Great", "Greater", "Grew"]);
        assert_eq!(words("greenhous"), ["greenhouse"]);
        assert!(words("").is_empty() && words("greenhouse").is_empty() && words("née").is_empty());
        // The last are as common as each other, and in the order of the alphabet: all are there.
        assert!(["abdom", "ki", "luck", "youth"].iter().all(|start| rests(start).next().is_some()));
        let ends = ["", "the ", "it's", "two-ta", "'ta", "a1", "né"].map(last);
        assert_eq!(ends, ["", "", "it's", "ta", "ta", "a1", "né"]);
    }

    #[test]
    fn names_have_a_capital() {
        for (word, is) in [
            ("I I'm I’ll Monday Tuesday Peter Peter's English", Some(true)),
            ("A Beans The It's Don't He’d Wall's beans", Some(false)),
            ("Priya Priya's Lettuce lettuce monday", None),
        ] {
            assert!(word.split(' ').all(|word| is_name(word) == is), "{word}");
        }
    }

    #[test]
    fn the_list_is_plain_words() {
        assert!((9_000..11_000).contains(&WORDS.lines().count()));
        for word in WORDS.lines() {
            assert!(word.len() > 1 && word.chars().all(|c| c.is_ascii_alphabetic() || c == '\''), "{word}");
        }
    }
}
