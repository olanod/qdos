//! Text as it is said: only words, spaces, and the marks that change how they are said.

use crate::numbers::{is_money, number};

/// The marks that follow a word without a space.
const CLOSE: [char; 9] = [',', ';', ':', '.', '!', '?', '…', ')', '”'];
/// Those that end a sentence.
const ENDS: [char; 4] = ['.', '!', '?', '…'];

const SYMBOLS: &[(char, &str)] =
    &[('&', "and"), ('%', "percent"), ('+', "plus"), ('=', "equals"), ('@', "at"), ('°', "degrees")];

/// What is written short, before its last point.
const SHORT: &[(&str, &str)] = &[
    ("mr", "mister"),
    ("mrs", "missus"),
    // Only so: 5 ms are no person.
    ("Ms", "miss"),
    ("dr", "doctor"),
    ("vs", "versus"),
    ("etc", "et cetera"),
    ("e.g", "for example"),
    ("i.e", "that is"),
];

/// The accents that change how a letter is said, as signs of their own after it, and those letters with them.
const ACCENTS: [(char, &str, &str); 7] = [
    ('\u{300}', "aeiouAEIOU", "àèìòùÀÈÌÒÙ"),
    ('\u{301}', "aeiouyAEIOUYcnszCNSZ", "áéíóúýÁÉÍÓÚÝćńśźĆŃŚŹ"),
    ('\u{303}', "nN", "ñÑ"),
    ('\u{306}', "gG", "ğĞ"),
    ('\u{307}', "zZ", "żŻ"),
    ('\u{30c}', "cnrszCNRSZ", "čňřšžČŇŘŠŽ"),
    ('\u{327}', "stST", "şţŞŢ"),
];

/// The sentences of `text`, with numbers, symbols and what is written short in words, and one sign for each mark:
/// `,;:.!?…—()“”`. A line is one too, and ends with a point if it has no mark there, as a title. What nobody
/// says is left out.
pub fn sentences(text: &str) -> Vec<String> {
    // All in capitals is no text of letters that are said by their names.
    let said = as_said(&composed(if text.contains(char::is_lowercase) { text.into() } else { text.to_lowercase() }));
    let mut sentences = vec![String::new()];
    let mut ended = false;
    for c in said.chars() {
        if let Some(sentence) = sentences.last_mut() {
            sentence.push(c);
        }
        ended = ENDS.contains(&c) || (ended && matches!(c, '”' | ')' | ' '));
        if c == '\n'
            && let Some(line) = sentences.last_mut()
            && line.trim_end().ends_with(char::is_alphanumeric)
        {
            line.insert(line.trim_end().len(), '.');
        }
        if c == '\n' || (ended && c == ' ') {
            sentences.push(String::new());
            ended = false;
        }
    }
    // A word made of a symbol has spaces around it, but there is none before a mark.
    let tidy = |sentence: &String| {
        let words = sentence.split_whitespace().collect::<Vec<_>>().join(" ");
        CLOSE.iter().fold(words, |words, mark| words.replace(&format!(" {mark}"), &mark.to_string()))
    };
    sentences.iter().map(tidy).filter(|sentence| sentence.contains(char::is_alphabetic)).collect()
}

/// The text with each letter and the accent after it as one, as far as the accent changes how that is said,
/// and without the other accents.
fn composed(text: String) -> String {
    let mut composed = String::new();
    for c in text.chars() {
        if !('\u{300}'..='\u{36f}').contains(&c) {
            composed.push(c);
        } else if let Some((_, plain, own)) = ACCENTS.iter().find(|(accent, ..)| *accent == c)
            && let Some((_, own)) = plain.chars().zip(own.chars()).find(|(plain, _)| composed.ends_with(*plain))
        {
            composed.pop();
            composed.push(own);
        }
    }
    composed
}

fn as_said(text: &str) -> String {
    let (mut said, mut rest, mut before) = (String::new(), text, ' ');
    while let Some(c) = rest.chars().next() {
        let after = rest.strip_prefix(c).unwrap_or_default();
        let next = after.chars().next().unwrap_or(' ');
        let word = |word: &str| format!(" {word} ");
        let (words, left) = if let Some((words, left)) = number(if is_money(c) { after } else { rest }, Some(c)) {
            // Apart from the letters around it, as in `5km`, but not from a mark.
            let gap = |is: bool| if is { " " } else { "" };
            (format!("{}{words}{}", gap(before.is_alphanumeric()), gap(left.starts_with(char::is_alphabetic))), left)
        } else if c.is_alphabetic() {
            written(rest)
        } else if let Some((_, symbol)) = SYMBOLS.iter().find(|(symbol, _)| *symbol == c) {
            (word(symbol), after)
        } else if c == '#' && next.is_ascii_digit() {
            (word("number"), after)
        } else if c == '-' && after.trim_start_matches(is_money).starts_with(|c: char| c.is_ascii_digit())
            && !before.is_alphanumeric()
        {
            (word("minus"), after)
        } else if c == '.' && before.is_alphanumeric() && next.is_alphanumeric() {
            (word("dot"), after)
        } else if c == '\n' {
            (c.into(), after)
        } else {
            // Many of the same are one.
            let mark = if c == '.' && next == '.' { '…' } else { mark(c, before, next).unwrap_or(' ') };
            (mark.into(), after.trim_start_matches(c))
        };
        said += &words;
        before = rest.strip_suffix(left).and_then(|taken| taken.chars().next_back()).unwrap_or(c);
        rest = left;
    }
    said
}

/// The word at the beginning of `text`, in full if it is written short, and what follows it.
fn written(text: &str) -> (String, &str) {
    let (word, after) = word(text);
    let (letters, after_letters) = letters(text);
    // `U.S.` or `a.m.`, or a word with a point: that is the sentence's, too, at the end of the line.
    let (short, after_point) = match letters.len() {
        0 | 1 => (&word, after.strip_prefix('.')),
        _ => (&letters, Some(after_letters)),
    };
    let long = SHORT.iter().find(|(own, _)| own == short || *own == short.to_lowercase());
    let long = long.map(|(_, long)| (*long).to_owned());
    let long = long.or_else(|| (letters.len() > 1).then(|| letters.replace('.', "").to_uppercase()));
    match (long, after_point) {
        (Some(long), Some(rest)) if rest.trim_start_matches(' ').starts_with('\n') || rest.trim().is_empty() => {
            (long + ".", rest)
        }
        (Some(long), Some(rest)) => (long, rest),
        _ => (word, after),
    }
}

/// The word at the beginning of `text`, with the apostrophes and hyphens in it, and what follows it.
fn word(text: &str) -> (String, &str) {
    let (mut word, mut rest) = (String::new(), text);
    while let Some(c) = rest.chars().next() {
        let after = rest.strip_prefix(c).unwrap_or_default();
        let in_word = after.starts_with(char::is_alphabetic);
        match c {
            '\'' | '’' if in_word => word.push('\''),
            '-' if in_word => word.push('-'),
            _ if c.is_alphabetic() => word.push(c),
            _ => break,
        }
        rest = after;
    }
    (word, rest)
}

/// The letters at the beginning of `text` that have a point each, with those between them, and what
/// follows the last. In `x.y.com` they are none.
fn letters(text: &str) -> (String, &str) {
    let (mut letters, mut rest) = (Vec::new(), text);
    while let Some(c) = rest.chars().next().filter(|c| c.is_alphabetic())
        && let Some(after) = rest.strip_prefix(c).and_then(|rest| rest.strip_prefix('.'))
    {
        letters.push(c.to_string());
        rest = after;
    }
    if word(rest).0.len() > 1 { (String::new(), text) } else { (letters.join("."), rest) }
}

/// The mark that is said for `c`, between these two.
fn mark(c: char, before: char, next: char) -> Option<char> {
    Some(match c {
        ',' | ';' | ':' | '.' | '!' | '?' | '…' | '(' | ')' | '“' | '”' | '—' => c,
        '–' => '—',
        '-' if before.is_whitespace() && next.is_whitespace() => '—',
        '"' if (before.is_whitespace() || before == '(') && !next.is_whitespace() => '“',
        '"' => '”',
        _ => return None,
    })
}

/// A letter without its accent, as the lists have it.
pub fn plain(c: char) -> char {
    match c {
        'à'..='å' => 'a',
        'ç' => 'c',
        'ñ' => 'n',
        'è'..='ë' => 'e',
        'ì'..='ï' => 'i',
        'ò'..='ö' | 'ø' => 'o',
        'ù'..='ü' => 'u',
        'ý' | 'ÿ' => 'y',
        'À'..='Å' => 'A',
        'Ç' => 'C',
        'Ñ' => 'N',
        'È'..='Ë' => 'E',
        'Ì'..='Ï' => 'I',
        'Ò'..='Ö' | 'Ø' => 'O',
        'Ù'..='Ü' => 'U',
        'Ý' => 'Y',
        _ => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_written_as_it_is_said() {
        let all = [
            ("It’s “fine”, isn't it?", "It's “fine”, isn't it?"),
            ("He said: \"go\" (now).", "He said: “go” (now)."),
            ("at 15%, or 5 & 6", "at fifteen percent, or five and six"),
            ("it is -5° in Zürich", "it is minus five degrees in Zürich"),
            ("Mr. Smith vs. Dr. Who", "mister Smith versus doctor Who"),
            ("Milk, eggs, etc.", "Milk, eggs, et cetera."),
            ("e.g. at 7:05 a.m. in the U.S.", "for example at seven oh five AM in the US."),
            ("see github.com/x #42", "see github dot com x number forty two"),
            ("5km of v2", "five km of v two"),
            ("yes - no – well-known", "yes — no — well-known"),
            ("wait...", "wait…"), ("no!!", "no!"),
            ("**bold** `code` <b>", "bold code b"),
            ("see x.y.com, in 5 ms.", "see x dot y dot com, in five ms."),
            ("from -$5 to $2.5 million", "from minus five dollars to two point five million dollars"),
            ("costs $5.50.", "costs five dollars and fifty cents."),
            ("Marti\u{301}n, N\u{303}usta, Z\u{307}aba and Zu\u{308}rich", "Martín, Ñusta, Żaba and Zurich"),
        ];
        for (text, said) in all {
            assert_eq!(sentences(text), [said], "{text}");
        }
    }

    #[test]
    fn sentences_are_apart() {
        assert_eq!(sentences("One. Two? \"Three!\" Four\nfive"), ["One.", "Two?", "“Three!”", "Four.", "five"]);
        assert_eq!(sentences("ALL IN CAPITALS."), ["all in capitals."]);
        assert!(sentences(" … \n - 🙂").is_empty());
    }
}
