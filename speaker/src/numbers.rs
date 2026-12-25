//! Numbers as they are said: 1999, 12,500, 3.14, 10:30, 21st, $5.50.

const ONES: [&str; 20] = [
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve",
    "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen",
];
const TENS: [&str; 10] = ["", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];
const LARGE: [(u64, &str); 4] =
    [(1_000_000_000, "billion"), (1_000_000, "million"), (1000, "thousand"), (100, "hundred")];
/// The ordinals that are not the word with a `th`, by the end of the word.
const ORDINALS: [(&str, &str); 8] = [
    ("one", "first"),
    ("two", "second"),
    ("three", "third"),
    ("five", "fifth"),
    ("eight", "eighth"),
    ("nine", "ninth"),
    ("twelve", "twelfth"),
    ("y", "ieth"),
];
/// Each currency: one of it, many, and one and many of its hundredths.
const MONEY: [(char, [&str; 4]); 3] = [
    ('$', ["dollar", "dollars", "cent", "cents"]),
    ('€', ["euro", "euros", "cent", "cents"]),
    ('£', ["pound", "pounds", "penny", "pence"]),
];
/// A number with more digits is said digit by digit, as one that begins with a zero is.
const DIGITS_MAX: usize = 12;

/// Whether an amount of money begins with this sign.
pub fn is_money(sign: char) -> bool {
    MONEY.iter().any(|(own, _)| *own == sign)
}

/// The number at the beginning of `text`, in words, and what follows it. `money` is the sign right
/// before it. There is none if `text` begins with no digit.
pub fn number(text: &str, money: Option<char>) -> Option<(String, &str)> {
    let (first, mut rest) = digits(text)?;
    let mut whole = first.to_owned();
    // 12,500: each group after the first has three digits.
    while let Some((group, after)) = after(rest, ',').filter(|(group, _)| group.len() == 3) {
        whole += group;
        rest = after;
    }
    if let Some((_, [one, many, cent, cents])) = money.and_then(|sign| MONEY.iter().find(|(own, _)| *own == sign)) {
        let (part, left) = after(rest, '.').unwrap_or(("", rest));
        let large = LARGE.iter().find_map(|(_, large)| {
            let (word, left) = left.strip_prefix(' ')?.split_at_checked(large.len())?;
            word.eq_ignore_ascii_case(large).then_some((large, left))
        });
        let large = large.filter(|(_, left)| !left.starts_with(char::is_alphabetic));
        // $2.5 or $2 million has its unit at the end.
        if large.is_some() || !matches!(part.len(), 0 | 2) {
            let point = if part.is_empty() { String::new() } else { format!(" point {}", one_by_one(part)) };
            let (large, left) = large.map_or((String::new(), left), |(large, left)| (format!(" {large}"), left));
            return Some((format!("{}{point}{large} {many}", value(&whole)), left));
        }
        let mut words = format!("{} {}", value(&whole), if whole == "1" { one } else { many });
        if !matches!(part, "" | "00") {
            let part = part.trim_start_matches('0');
            words += &format!(" and {} {}", value(part), if part == "1" { cent } else { cents });
        }
        return Some((words, left));
    }
    if whole.len() == first.len() {
        if let Some((time, rest)) = time(first, rest) {
            return Some((time, rest));
        }
        if let Some(year) = year(first).filter(|_| after(rest, '.').is_none()) {
            return Some((year, rest));
        }
    }
    let mut words = value(&whole);
    let ending = rest.split(|c: char| !c.is_alphanumeric()).next().unwrap_or_default();
    if ["st", "nd", "rd", "th"].iter().any(|own| ending.eq_ignore_ascii_case(own)) {
        return Some((ordinal(words), rest.trim_start_matches(ending)));
    }
    // 3.14, or a version such as 1.2.10.
    while let Some((part, after)) = after(rest, '.') {
        words += &format!(" point {}", one_by_one(part));
        rest = after;
    }
    Some((words, rest))
}

/// The digits that `text` begins with, and what follows them.
fn digits(text: &str) -> Option<(&str, &str)> {
    let end = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    text.split_at_checked(end).filter(|(digits, _)| !digits.is_empty())
}

/// The same, after this `sign`.
fn after(text: &str, sign: char) -> Option<(&str, &str)> {
    text.strip_prefix(sign).and_then(digits)
}

fn value(digits: &str) -> String {
    match digits.parse() {
        Ok(number) if digits == "0" || (!digits.starts_with('0') && digits.len() <= DIGITS_MAX) => cardinal(number),
        _ => one_by_one(digits),
    }
}

fn one_by_one(digits: &str) -> String {
    let words = digits.chars().filter_map(|digit| ONES.get(digit.to_digit(10)? as usize).copied());
    words.collect::<Vec<_>>().join(" ")
}

fn cardinal(number: u64) -> String {
    if let Some(word) = usize::try_from(number).ok().and_then(|number| ONES.get(number)) {
        return (*word).into();
    }
    let (words, rest) = match LARGE.iter().find(|(size, _)| number >= *size) {
        Some((size, name)) => (format!("{} {name}", cardinal(number / size)), number % size),
        None => (TENS.get(number as usize / 10).copied().unwrap_or_default().into(), number % 10),
    };
    if rest == 0 { words } else { format!("{words} {}", cardinal(rest)) }
}

fn ordinal(words: String) -> String {
    let own = ORDINALS.iter().find_map(|(word, own)| Some(format!("{}{own}", words.strip_suffix(word)?)));
    own.unwrap_or_else(|| words + "th")
}

/// 10:30, 10:05 or 22:00, and what follows it, if that and this `hour` before it are a time.
fn time<'a>(hour: &str, rest: &'a str) -> Option<(String, &'a str)> {
    let (minutes, rest) = after(rest, ':')?;
    let (hours, past): (u64, u64) = (hour.parse().ok()?, minutes.parse().ok()?);
    if hours > 24 || past > 59 || minutes.len() != 2 {
        return None;
    }
    let past = match past {
        0 if (1..13).contains(&hours) => "o'clock".into(),
        0 => "hundred".into(),
        1..10 => format!("oh {}", cardinal(past)),
        _ => cardinal(past),
    };
    Some((format!("{} {past}", cardinal(hours)), rest))
}

/// 1999 and 2026 are two numbers, but not 2005.
fn year(digits: &str) -> Option<String> {
    let year: u64 = digits.parse().ok().filter(|_| digits.len() == 4)?;
    let century = cardinal(year / 100);
    match (year, year % 100) {
        (1100..2000, 0) => Some(format!("{century} hundred")),
        (1100..2000, past @ 1..10) => Some(format!("{century} oh {}", cardinal(past))),
        (1100..2000 | 2010..2100, past) => Some(format!("{century} {}", cardinal(past))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_said_as_people_do() {
        let all = [
            ("0", "zero"),
            ("7,", "seven"),
            ("42", "forty two"),
            ("110", "one hundred ten"),
            ("12,500 a", "twelve thousand five hundred"),
            ("1,000,001", "one million one"),
            ("007", "zero zero seven"),
            ("1234567890123", "one two three four five six seven eight nine zero one two three"),
            ("3.14.", "three point one four"),
            ("1.2.10", "one point two point one zero"),
            ("1999", "nineteen ninety nine"),
            ("1905", "nineteen oh five"),
            ("1900", "nineteen hundred"),
            ("2005", "two thousand five"),
            ("2026", "twenty twenty six"),
            ("2,026", "two thousand twenty six"),
            ("10:30", "ten thirty"),
            ("9:05", "nine oh five"),
            ("8:00", "eight o'clock"),
            ("22:00", "twenty two hundred"),
            ("99:99", "ninety nine"),
            ("1st", "first"),
            ("20th", "twentieth"),
            ("43RD,", "forty third"),
            ("112th", "one hundred twelfth"),
            ("100th", "one hundredth"),
            ("3things", "three"),
        ];
        for (text, words) in all {
            assert_eq!(number(text, None).unwrap().0, words, "{text}");
        }
        assert_eq!(number("x1", None), None);
        assert_eq!(number("12,50 and", None).unwrap().1, ",50 and");
        assert_eq!(number("5th.", None).unwrap().1, ".");
    }

    #[test]
    fn money_has_its_unit() {
        let all = [
            ("$1", "one dollar"),
            ("$2,000", "two thousand dollars"),
            ("€5.50", "five euros and fifty cents"),
            ("£3.01", "three pounds and one penny"),
            ("$1999.00", "one thousand nine hundred ninety nine dollars"),
            ("$1.5", "one point five dollars"),
            ("$2.5 million", "two point five million dollars"),
            ("€1 Million", "one million euros"),
            ("$2.", "two dollars"),
            ("$2 millionaire", "two dollars"),
        ];
        for (text, words) in all {
            let sign = text.chars().next().unwrap();
            assert_eq!(number(&text[sign.len_utf8()..], Some(sign)).unwrap().0, words, "{text}");
        }
    }
}
