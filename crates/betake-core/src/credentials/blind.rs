pub const BLIND_LABEL_CHARS: usize = 64;
const MASK_RUN: usize = 3;
const MIXED_TOKEN_CHARS: usize = 8;
const LONG_TOKEN_CHARS: usize = 16;
const REDACTED_TOKEN: &str = "[redacted]";
const ELLIPSIS: char = '…';
const MASKS: [char; 7] = ['•', '*', '●', '·', '∗', '▪', '■'];
const TOKEN_EDGES: &[char] = &[
    '.', ',', ':', ';', '!', '?', '(', ')', '[', ']', '{', '}', '"', '\'', '«', '»', '“', '”', '‘',
    '’',
];

fn is_mask(character: char) -> bool {
    MASKS.contains(&character)
}

fn is_invisible_format(character: char) -> bool {
    matches!(
        character,
        '\u{00ad}'
            | '\u{061c}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{feff}'
    )
}

pub fn is_masked_secret_placeholder(text: &str) -> bool {
    let mut run = 0;
    let mut masks = 0;
    let mut only_masks = true;
    for character in text.chars() {
        if is_mask(character) {
            run += 1;
            masks += 1;
            if run >= MASK_RUN {
                return true;
            }
        } else {
            run = 0;
            only_masks &= character.is_whitespace();
        }
    }
    only_masks && masks > 0
}

fn looks_secret(token: &str) -> bool {
    let length = token.chars().count();
    if length >= LONG_TOKEN_CHARS {
        return true;
    }
    let core = token.trim_matches(TOKEN_EDGES);
    if core.chars().count() < MIXED_TOKEN_CHARS {
        return false;
    }
    let digit = core.chars().any(|character| character.is_numeric());
    let symbol = core
        .chars()
        .any(|character| !character.is_alphanumeric() && character != '-');
    let mixed_case = core.chars().any(char::is_uppercase) && core.chars().any(char::is_lowercase);
    let hyphen = core.contains('-');
    digit || symbol || (mixed_case && hyphen)
}

fn shortened(line: &str) -> String {
    if line.chars().count() <= BLIND_LABEL_CHARS {
        return line.to_owned();
    }
    let mut kept: String = line.chars().take(BLIND_LABEL_CHARS - 1).collect();
    kept.truncate(kept.trim_end().len());
    kept.push(ELLIPSIS);
    kept
}

pub fn redact_blind_label(text: &str) -> Option<String> {
    let visible: String = text
        .chars()
        .filter(|character| !is_invisible_format(*character))
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect();
    let line = visible
        .split_whitespace()
        .map(|token| {
            if looks_secret(token) {
                REDACTED_TOKEN
            } else {
                token
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    (!line.is_empty()).then(|| shortened(&line))
}

#[cfg(test)]
mod tests {
    use super::{BLIND_LABEL_CHARS, is_masked_secret_placeholder, redact_blind_label};

    #[test]
    fn a_run_of_mask_characters_or_only_masks_is_a_placeholder() {
        for masked in [
            "•••",
            "sk-••••••••",
            "Password: ***",
            "●●●●●●",
            "· · ·",
            "∗∗∗∗",
            "▪▪▪",
            "■■■ key",
            "•",
            " • ",
            "* *",
        ] {
            assert!(is_masked_secret_placeholder(masked), "{masked}");
        }
        for plain in [
            "",
            "   ",
            "a*b",
            "**bold**",
            "sk_live_0123456789",
            "Use 2 * 3",
            "· one · two ·",
        ] {
            assert!(!is_masked_secret_placeholder(plain), "{plain}");
        }
    }

    #[test]
    fn a_label_keeps_plain_words_on_one_line() {
        assert_eq!(
            Some("Copy API token".to_owned()),
            redact_blind_label("  Copy\tAPI\n\ntoken \u{7}")
        );
        assert_eq!(
            Some("Personal access tokens (classic)".to_owned()),
            redact_blind_label("Personal access tokens (classic)")
        );
        assert_eq!(
            Some("Copy to clipboard.".to_owned()),
            redact_blind_label("Copy to clipboard.")
        );
        assert_eq!(
            Some("well-known Sign-In [redacted]".to_owned()),
            redact_blind_label("well-known Sign-In Create-Token")
        );
        assert_eq!(None, redact_blind_label(" \n\t\u{200b} "));
    }

    #[test]
    fn secret_shaped_tokens_are_redacted() {
        for (label, expected) in [
            ("Token sk_live_abc", "Token [redacted]"),
            ("Key: ghp_0123456789", "Key: [redacted]"),
            ("id 1234abcd", "id [redacted]"),
            ("Value sk-AbCdEfGh here", "Value [redacted] here"),
            ("abcdefghijklmnopqrstu", "[redacted]"),
            ("mail user@example.com", "mail [redacted]"),
            ("pw p@ssw0rd!", "pw [redacted]"),
        ] {
            assert_eq!(
                Some(expected.to_owned()),
                redact_blind_label(label),
                "{label}"
            );
        }
    }

    #[test]
    fn invisible_and_bidi_characters_cannot_split_or_hide_a_secret() {
        assert_eq!(
            Some("Token [redacted]".to_owned()),
            redact_blind_label("Token sk_li\u{200b}ve_abc")
        );
        assert_eq!(
            Some("Token [redacted]".to_owned()),
            redact_blind_label("Token \u{202e}cba_evil_ks\u{202c}")
        );
        assert_eq!(
            Some("a b".to_owned()),
            redact_blind_label("a\u{2028}b\u{feff}")
        );
    }

    #[test]
    fn a_long_label_is_cut_to_the_limit() {
        let long = "word ".repeat(40);
        let label = redact_blind_label(&long).unwrap();
        assert_eq!(BLIND_LABEL_CHARS, label.chars().count());
        assert!(label.ends_with('…'));
        let exact = "a".repeat(14) + &" b".repeat(24) + " c";
        assert_eq!(BLIND_LABEL_CHARS, exact.chars().count());
        assert_eq!(Some(exact.clone()), redact_blind_label(&exact));
    }
}
