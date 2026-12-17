//! Text helpers shared by the overlays.

/// `text` cut to `width` characters, ending in `…` when it was cut. Counts characters, not
/// display columns, and does not look at newlines.
pub(crate) fn clip(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if text.chars().count() <= width {
        return text.to_string();
    }
    let mut out: String = text.chars().take(width - 1).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::clip;

    #[test]
    fn text_that_fits_is_unchanged() {
        assert_eq!(clip("abc", 5), "abc");
        assert_eq!(clip("abc", 3), "abc");
        assert_eq!(clip("", 0), "");
    }

    #[test]
    fn a_cut_ends_in_an_ellipsis_within_the_width() {
        assert_eq!(clip("abcdef", 4), "abc…");
    }

    #[test]
    fn zero_width_is_empty_and_one_is_the_ellipsis() {
        assert_eq!(clip("abcdef", 0), "");
        assert_eq!(clip("abcdef", 1), "…");
    }

    #[test]
    fn width_counts_characters_not_bytes() {
        assert_eq!(clip("héllo wörld", 6), "héllo…");
        assert_eq!(clip("日本語のテキスト", 4), "日本語…");
        assert_eq!(clip("日本語", 3), "日本語");
    }
}
