//! Pointer selection in plain text: which word a double-click selects.

use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// The byte range of the word under `offset`.
///
/// `offset` is a caret index at a word boundary, so a click at the end of a
/// word still selects that word. A click in whitespace or punctuation selects
/// the nearest word before it; when there is none the range is empty.
pub fn word_range_at(text: &str, offset: usize) -> Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    let offset = offset.min(text.len());
    let mut previous = None;
    for (start, word) in text.unicode_word_indices() {
        if offset < start {
            break;
        }
        let end = start + word.len();
        if offset <= end {
            return start..end;
        }
        previous = Some(start..end);
    }
    previous.unwrap_or(offset..offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_is_selected_wherever_the_pointer_lands_inside_it() {
        let text = "hello world";
        assert_eq!(word_range_at(text, 0), 0..5);
        assert_eq!(word_range_at(text, 2), 0..5);
        assert_eq!(word_range_at(text, 5), 0..5);
        assert_eq!(word_range_at(text, 6), 6..11);
        assert_eq!(word_range_at(text, 11), 6..11);
    }

    #[test]
    fn punctuation_and_whitespace_do_not_swallow_the_neighbouring_word() {
        assert_eq!(word_range_at("hello, world", 6), 0..5);
        assert_eq!(word_range_at("hello, world", 8), 7..12);
        assert_eq!(word_range_at("hello-world", 8), 6..11);
        assert_eq!(word_range_at("hello-world", 4), 0..5);
    }

    #[test]
    fn unicode_words_stay_whole() {
        assert_eq!(word_range_at("café au lait", 2), 0..5);
        assert_eq!(word_range_at("naïve", 1), 0..6);
    }

    #[test]
    fn empty_text_and_offsets_past_the_end_are_safe() {
        assert_eq!(word_range_at("", 0), 0..0);
        assert_eq!(word_range_at("hi", 99), 0..2);
        assert_eq!(word_range_at("   ", 1), 1..1);
    }
}
