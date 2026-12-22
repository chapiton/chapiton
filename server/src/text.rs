//! Three forms of a text: to search it, to sort it and to compare it.

use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

/// Left out at the start of a title when sorting. Only words that are articles
/// in every language they exist in: "A" is also "À la recherche…" in French.
const ARTICLES: [&str; 7] = ["the ", "le ", "la ", "les ", "l'", "un ", "une "];

/// Longer numbers than this are not volumes, and sort as they are.
const DIGITS: usize = 8;

/// Without case or accents: what the search index holds and what is looked up.
pub fn fold(text: &str) -> String {
    let mut folded = String::with_capacity(text.len());
    for c in text.nfkd().filter(|c| !is_combining_mark(*c)).flat_map(char::to_lowercase) {
        match c {
            'œ' => folded.push_str("oe"),
            'æ' => folded.push_str("ae"),
            'ß' => folded.push_str("ss"),
            'ø' => folded.push('o'),
            'ł' => folded.push('l'),
            'đ' | 'ð' => folded.push('d'),
            '’' | '‘' | 'ʼ' => folded.push('\''),
            c => folded.push(c),
        }
    }
    folded
}

/// Volume 2 before volume 10, "Le Nom du vent" at N, "Émile" next to "Emile".
pub fn sort_key(text: &str) -> String {
    let folded = fold(text);
    let mut rest = folded.trim_start_matches(|c: char| !c.is_alphanumeric());
    for article in ARTICLES {
        if let Some(after) = rest.strip_prefix(article) {
            // "Un" or "The" alone is a title, not an article.
            if after.contains(char::is_alphanumeric) {
                rest = after.trim_start();
            }
            break;
        }
    }
    let mut key = pad(rest);
    key.truncate(key.trim_end().len());
    key
}

/// The order that people expect of file names: 2 before 10, whatever the case.
pub fn natural(text: &str) -> String {
    pad(&fold(text))
}

/// Writes every number with as many digits.
fn pad(mut rest: &str) -> String {
    let mut key = String::with_capacity(rest.len() + DIGITS);
    while let Some(start) = rest.find(|c: char| c.is_ascii_digit()) {
        let (before, number) = rest.split_at(start);
        let end = number.find(|c: char| !c.is_ascii_digit()).unwrap_or(number.len());
        let (number, after) = number.split_at(end);
        let value = number.trim_start_matches('0');
        key.push_str(before);
        key.extend(std::iter::repeat_n('0', DIGITS.saturating_sub(value.len())));
        key.push_str(value);
        rest = after;
    }
    key.push_str(rest);
    key
}

/// Only the words. Two texts with the same key name the same thing.
pub fn key(text: &str) -> String {
    let folded = fold(text);
    let words: Vec<_> =
        folded.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).collect();
    // A name made of signs only still needs a key of its own.
    if words.is_empty() { folded.trim().to_owned() } else { words.join(" ") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volumes_sort_by_number() {
        let mut titles = ["Saga, tome 10", "Saga, tome 2", "Saga, tome 1", "Saga, tome 02.5"];
        titles.sort_by_key(|title| sort_key(title));
        assert_eq!(titles, ["Saga, tome 1", "Saga, tome 2", "Saga, tome 02.5", "Saga, tome 10"]);
        assert!(sort_key("123456789 jours") > sort_key("12345678 jours"));
    }

    #[test]
    fn articles_and_accents_do_not_move_a_title() {
        for (title, key) in [
            ("L’Étranger", "etranger"),
            ("Le  Nom", "nom"),
            ("« Les Nuits »", "nuits »"),
            ("The", "the"),
            ("Un", "un"),
            ("À la recherche", "a la recherche"),
            ("Lestat", "lestat"),
            ("Cœur", "coeur"),
        ] {
            assert_eq!(sort_key(title), key, "{title}");
        }
    }

    #[test]
    fn a_key_ignores_how_a_name_is_typed() {
        assert_eq!(key("Saint-Éxupéry, A."), key("saint exupery a"));
        assert_ne!(key("?!"), key("..."));
        assert_ne!(key("Tome 1"), key("Tome 11"));
    }
}
