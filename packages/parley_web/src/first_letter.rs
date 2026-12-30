//! The text that the CSS `::first-letter` pseudo-element applies to.
//!
//! <https://drafts.csswg.org/css-pseudo/#first-letter-pattern>

use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};
use icu_properties::{CodePointMapData, CodePointMapDataBorrowed};
use icu_segmenter::GraphemeClusterSegmenter;
use std::ops::Range;

const GENERAL_CATEGORY: CodePointMapDataBorrowed<'static, GeneralCategory> =
    CodePointMapData::<GeneralCategory>::new();

fn is_punctuation(c: char) -> bool {
    GeneralCategoryGroup::Punctuation.contains(GENERAL_CATEGORY.get(c))
}

/// Whether punctuation after the letter is part of the first letter: not if it opens something.
fn is_following_punctuation(c: char) -> bool {
    is_punctuation(c)
        && !matches!(
            GENERAL_CATEGORY.get(c),
            GeneralCategory::OpenPunctuation | GeneralCategory::DashPunctuation
        )
}

/// The byte range of the first letter of `text`, with the punctuation around it, or `None` if
/// there is no letter after the leading white space and punctuation.
pub fn first_letter_range(text: &str) -> Option<Range<usize>> {
    let start = text.find(|c: char| !c.is_whitespace())?;
    let letter = start + text[start..].find(|c| !is_punctuation(c))?;
    if text[letter..].starts_with(char::is_whitespace) {
        return None;
    }
    // Combining marks stay with their letter
    let letter_len = GraphemeClusterSegmenter::new()
        .segment_str(&text[letter..])
        .find(|&boundary| boundary > 0)?;
    let rest = &text[letter + letter_len..];
    let punctuation_len = rest
        .find(|c| !is_following_punctuation(c))
        .unwrap_or(rest.len());
    Some(start..letter + letter_len + punctuation_len)
}

#[cfg(test)]
mod tests {
    use super::first_letter_range;

    fn first_letter(text: &str) -> Option<&str> {
        first_letter_range(text).map(|range| &text[range])
    }

    #[test]
    fn takes_one_letter() {
        assert_eq!(first_letter("Long ago"), Some("L"));
        assert_eq!(first_letter("起初，神创造天地"), Some("起"));
        assert_eq!(first_letter("3 days"), Some("3"));
    }

    #[test]
    fn skips_leading_white_space() {
        assert_eq!(first_letter("\n  Long ago"), Some("L"));
        assert_eq!(first_letter("\u{3000}\u{3000}起初"), Some("起"));
    }

    #[test]
    fn includes_punctuation() {
        assert_eq!(first_letter("「要有光」"), Some("「要"));
        assert_eq!(first_letter("“A” is"), Some("“A”"));
        assert_eq!(first_letter("A (b)"), Some("A"));
        assert_eq!(first_letter("神（"), Some("神"));
    }

    #[test]
    fn keeps_combining_marks() {
        assert_eq!(first_letter("בְּרֵאשִׁית"), Some("בְּ"));
        assert_eq!(first_letter("e\u{301}t"), Some("e\u{301}"));
    }

    #[test]
    fn needs_a_letter() {
        assert_eq!(first_letter(""), None);
        assert_eq!(first_letter("  \n"), None);
        assert_eq!(first_letter("——"), None);
        assert_eq!(first_letter("— a"), None);
    }
}
