//! `VideoEffectCacheFileTypes`: the image formats the Video effect can use for its cached frames, and the rule that maps any
//! stored value to one of them.

/// Bitmap frames. Fastest to write and read, largest on disk.
pub const BMP: &str = "bmp";

/// PNG frames. Smaller on disk, slightly slower to write and read.
pub const PNG: &str = "png";

/// The type used for new profiles and for blank or unsupported values.
pub const DEFAULT: &str = BMP;

/// The supported cache file types, in display order.
pub const SUPPORTED: [&str; 2] = [BMP, PNG];

/// Whether a value names a supported type. Case, surrounding white space and leading dots are ignored.
pub fn is_supported(value: &str) -> bool {
    canonical(value).is_some()
}

/// The supported type a value names, or [`DEFAULT`] when it's blank or unsupported.
pub fn normalize(value: &str) -> &'static str {
    canonical(value).unwrap_or(DEFAULT)
}

fn canonical(value: &str) -> Option<&'static str> {
    let candidate = value.trim().trim_start_matches('.').to_lowercase();
    SUPPORTED.into_iter().find(|supported| *supported == candidate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_returns_a_supported_lower_case_type_or_the_default() {
        for (value, expected) in
            [("", "bmp"), ("   ", "bmp"), ("bmp", "bmp"), ("BMP", "bmp"), (" png ", "png"), (".png", "png"), ("gif", "bmp")]
        {
            assert_eq!(normalize(value), expected, "{value:?}");
        }
    }

    #[test]
    fn is_supported_recognizes_only_supported_types() {
        for (value, expected) in [("bmp", true), ("PNG", true), ("", false), ("jpg", false)] {
            assert_eq!(is_supported(value), expected, "{value:?}");
        }
    }

    #[test]
    fn supported_lists_bmp_then_png_and_the_default_is_bmp() {
        assert_eq!(SUPPORTED, ["bmp", "png"]);
        assert_eq!(DEFAULT, "bmp");
    }
}
