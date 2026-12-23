//! How well a title answers a query, and how misspelt words are matched.
//! Pure functions over text: no archive, no index (docs/SEARCH.md).
//!
//! Xapian's relevance alone ranks "Climate change in the Americas" far above
//! "Climate change" for `climate change`: short stubs that repeat the words
//! beat the long article about them. What the reader typed is usually a title,
//! so the title decides first and the text second.

use crate::fts::fold_accents;

/// The words of a query or a title, folded so that case, accents and
/// punctuation don't matter. `+` and `#` stay: `C++`, `C#`.
pub fn words(s: &str) -> Vec<String> {
    fold_accents(&s.to_lowercase())
        .replace(['\'', '’'], "")
        .split(|c: char| !(c.is_alphanumeric() || matches!(c, '+' | '#')))
        .filter(|w| w.contains(char::is_alphanumeric))
        .map(String::from)
        .collect()
}

/// The title is the query.
pub const EXACT: u32 = 400;
/// The same words, up to an ending: `glaciers` / Glacier.
const SAME_WORDS: u32 = 320;
/// The same words in another order: `gore al`.
const REORDERED: u32 = 300;
/// From here on, every query word is in the title.
pub const ALL_WORDS: u32 = 60;

/// How well `title` answers `query` (from [`words`]), `0..=EXACT`. With
/// `typing`, the last word may be the start of a longer one.
pub fn closeness(query: &[String], title: &str, typing: bool) -> u32 {
    let full = one_title(query, &words(title), typing);
    // Sites append their name (`Torrenting • freemediaheckyeah`), and
    // encyclopedias a qualifier (`Wade (film)`).
    let short = [" • ", " | ", " — ", " - ", " ("]
        .iter()
        .filter_map(|sep| title.split_once(sep))
        .map(|(head, _)| head)
        .min_by_key(|head| head.len());
    match short {
        // Just under the title that needed no trimming.
        Some(head) => full.max(one_title(query, &words(head), typing).saturating_sub(5)),
        None => full,
    }
}

fn one_title(query: &[String], title: &[String], typing: bool) -> u32 {
    if query.is_empty() || title.is_empty() {
        return 0;
    }
    if query == title {
        return EXACT;
    }
    let last = query.len() - 1;
    let fits = |i: usize, t: &String| {
        let q = &query[i];
        same_word(q, t) || (typing && i == last && t.starts_with(q.as_str())) || cjk_in(q, t)
    };
    if query.len() == title.len() {
        if (0..=last).all(|i| same_word(&query[i], &title[i])) {
            return SAME_WORDS;
        }
        if (0..=last).all(|i| title.iter().any(|t| same_word(&query[i], t))) {
            return REORDERED;
        }
    }
    let found = (0..=last)
        .filter(|&i| title.iter().any(|t| fits(i, t)))
        .count();
    let coverage = found.min(title.len()) as f32 / title.len() as f32;
    if found == query.len() {
        let starts = title.iter().zip(0..=last).all(|(t, i)| fits(i, t));
        ALL_WORDS + (140.0 * coverage) as u32 + if starts { 30 } else { 0 }
    } else {
        let share = found as f32 / query.len() as f32;
        ((ALL_WORDS - 1) as f32 * share * coverage.sqrt()) as u32
    }
}

/// Equal, or one is the other plus a short ending. Works for any language with
/// endings, unlike a stemmer, and is only used to compare titles.
fn same_word(a: &str, b: &str) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    long.strip_prefix(short).is_some_and(|end| {
        end.is_empty() || (short.chars().count() >= 4 && end.chars().count() <= 2)
    })
}

/// Chinese and Japanese don't put spaces between words.
fn cjk_in(q: &str, title_word: &str) -> bool {
    q.chars()
        .all(|c| matches!(c, '\u{3040}'..='\u{30FF}' | '\u{3400}'..='\u{9FFF}'))
        && title_word.contains(q)
}

/// Typing mistakes forgiven in a word of this many letters. Short words have
/// too many neighbours: `cat` is not a misspelt `car`.
pub fn mistakes_allowed(letters: usize) -> usize {
    match letters {
        0..=3 => 0,
        4..=5 => 1,
        _ => 2,
    }
}

/// Typing mistakes between two words: letters added, missing, wrong, or two
/// neighbours swapped (optimal string alignment).
pub fn mistakes(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut before: Vec<usize> = Vec::new();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let wrong = usize::from(a[i - 1] != b[j - 1]);
            let mut d = (prev[j] + 1).min(row[j - 1] + 1).min(prev[j - 1] + wrong);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(before[j - 2] + 1);
            }
            row.push(d);
        }
        before = std::mem::replace(&mut prev, row);
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(q: &str, t: &str) -> u32 {
        closeness(&words(q), t, false)
    }

    #[test]
    fn title_order() {
        assert_eq!(c("climate change", "Climate change"), EXACT);
        assert_eq!(c("corinne le quere", "Corinne Le Quéré"), EXACT);
        assert_eq!(c("c++", "C++"), EXACT);
        assert!(c("c++", "C") < ALL_WORDS);
        // Best to worst for the same query.
        let titles = [
            "Glacier",
            "Glacier mass balance",
            "Retreat of glaciers since 1850",
            "Sea level",
        ];
        let scores: Vec<u32> = titles.iter().map(|t| c("glaciers", t)).collect();
        assert!(scores.windows(2).all(|w| w[0] > w[1]), "{scores:?}");
        assert!(c("torrenting", "Torrenting • freemediaheckyeah") > SAME_WORDS);
        assert_eq!(c("gore al", "Al Gore"), REORDERED);
        assert!(c("al gore", "All gore") < SAME_WORDS);
        assert_eq!(c("", "x"), 0);
        assert_eq!(c("x", "—"), 0);
    }

    #[test]
    fn unfinished_word() {
        let q = words("climate cha");
        assert!(closeness(&q, "Climate change", true) > ALL_WORDS);
        assert!(closeness(&q, "Climate change", false) < ALL_WORDS);
        assert!(closeness(&words("氣候"), "氣候變化", false) >= ALL_WORDS);
    }

    #[test]
    fn typing_mistakes() {
        assert_eq!(mistakes("permafost", "permafrost"), 1);
        assert_eq!(mistakes("thunburg", "thunberg"), 1);
        assert_eq!(mistakes("cliamte", "climate"), 1);
        assert_eq!(mistakes("", "abc"), 3);
        assert_eq!(mistakes("кухня", "кухна"), 1);
    }
}
