//! Finds rooms and friends by a part of the name.

use std::ops::Range;

/// Where the query is in the name. Case does not matter, and neither does "ё".
pub fn find(name: &str, query: &str) -> Option<Range<usize>> {
    let query: Vec<char> = query.trim().chars().map(plain).collect();
    let letters: Vec<(usize, char)> = name.char_indices().collect();
    let same = |part: &[(usize, char)]| {
        let mut pairs = part.iter().zip(&query);
        pairs.all(|((_, letter), wanted)| plain(*letter) == *wanted)
    };
    if query.is_empty() {
        return None;
    }
    let found = letters.windows(query.len()).find(|part| same(part))?;
    let (last, letter) = found[found.len() - 1];
    Some(found[0].0..last + letter.len_utf8())
}

fn plain(letter: char) -> char {
    match letter.to_lowercase().next() {
        Some('ё') => 'е',
        lower => lower.unwrap_or(letter),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_of_the_name_is_enough() {
        let found = |name: &'static str, query| find(name, query).map(|part| &name[part]);
        assert_eq!(found("Александра Королёва", " КО "), Some("Ко"));
        assert_eq!(found("Королёва", "лев"), Some("лёв"));
        assert_eq!(found("Елка", "ёл"), Some("Ел"));
        assert_eq!(found("xXx_Killer", "killer"), Some("Killer"));
        assert_eq!(found("Аня", "аня "), Some("Аня"));
        assert_eq!(found("Аня", "анята"), None);
        assert_eq!(found("Аня", " "), None);
        assert_eq!(found("", "а"), None);
    }
}
