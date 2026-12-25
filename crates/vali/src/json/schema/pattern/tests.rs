use super::*;

/// Each one compiles in ECMA-262 with the `u` flag.
const SAME: &[&str] = &[
    "", "abc", "^[a-z]+$", "^[a-z0-9_-]{3,16}$", "a|b|", "(a|b)+", "(?:ab)*?", "a??b+?", "a{2}", "a{2,}", "a{2,3}?", "()", "(|a)*",
    r"\^\$\\\.\*\+\?\(\)\[\]\{\}\|\/", r"\t\n\r\f\v", r"\x41\u0041\u{1F600}", "é😀", "a/b-c #&~,:=!<>@'\"`", r"^\+[1-9][0-9]{1,14}$",
    "[^a]", "[-a]", "[a-]", "[^-a]", r"[a\-z]", r"[\]\[\\\^]", "[$.*+?(){}|^]", r"[\x00-\x1f]", r"[\u{1F600}-\u{1F64F}é]", "[😀-😂]", r"[\t\n/\/]",
];

const DIFFERENT: &[&str] = &[
    // Other characters.
    ".", r"\d", r"\w", r"\s", r"\D", r"[\d]", r"[^\W]", r"\p{L}", r"\pL", r"[\p{Greek}]", r"\b", r"\B", "(?i)a", "(?i:a)", "(?s:.)", "a(?m)$",
    // An error there, or another meaning.
    r"\A", r"\z", r"\a", r"\U00000041", r"\x{41}", r"\-", r"\#", r"\&", r"\~", r"[\&]", r"\%", r"\<", "(?P<n>a)", "(?<n>a)", "a**", "a+*", "a{2}{3}", "^*", "$+", "a{2, 3}", "a{ 2}",
    "]", "}", "a]", "[]a]", "[^]a]", "[a&&b]", "[a--b]", "[a~~b]", "[[a]b]", "[[:alpha:]]", "[a[^b]]", "[+--]", "[--0]",
    // One part is enough.
    r"^(a|(b\d))$", r"x(?:.)*",
];

#[test]
fn a_pattern_is_portable_only_in_a_form_of_the_list() {
    for pattern in SAME {
        assert!(regex::Regex::new(pattern).is_ok(), "{pattern}");
        assert!(is_portable(pattern), "{pattern}");
    }
    for pattern in DIFFERENT {
        assert!(regex::Regex::new(pattern).is_ok(), "{pattern}");
        assert!(!is_portable(pattern), "{pattern}");
    }
}
