use crate::measure::Platform;

const UNNAMED_LOCALES: [&str; 2] = ["C", "POSIX"];
const LATIN_9_CHANGES: [(u8, char); 8] = [
    (0xa4, '\u{20ac}'),
    (0xa6, '\u{0160}'),
    (0xa8, '\u{0161}'),
    (0xb4, '\u{017d}'),
    (0xb8, '\u{017e}'),
    (0xbc, '\u{0152}'),
    (0xbd, '\u{0153}'),
    (0xbe, '\u{0178}'),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEncoding {
    Utf8,
    Latin1,
    Latin9,
    Ascii,
}

fn latin_9(byte: u8) -> char {
    LATIN_9_CHANGES
        .iter()
        .find(|(changed, _)| *changed == byte)
        .map_or(char::from(byte), |(_, character)| *character)
}

impl TextEncoding {
    pub(crate) fn decode(self, printed: Vec<u8>) -> Option<String> {
        match self {
            Self::Utf8 => String::from_utf8(printed).ok(),
            Self::Latin1 => Some(printed.into_iter().map(char::from).collect()),
            Self::Latin9 => Some(printed.into_iter().map(latin_9).collect()),
            Self::Ascii if printed.is_ascii() => String::from_utf8(printed).ok(),
            Self::Ascii => None,
        }
    }
}

fn codeset_encoding(codeset: &str) -> TextEncoding {
    let folded: String = codeset
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|character| character.to_ascii_lowercase())
        .collect();
    match folded.as_str() {
        "" | "utf8" => TextEncoding::Utf8,
        "iso88591" | "latin1" => TextEncoding::Latin1,
        "iso885915" | "latin9" => TextEncoding::Latin9,
        _ => TextEncoding::Ascii,
    }
}

pub(crate) fn locale_encoding(
    platform: Platform,
    locale: &str,
    installed: impl Fn(&str) -> bool,
) -> TextEncoding {
    if UNNAMED_LOCALES.contains(&locale) {
        return TextEncoding::Utf8;
    }
    let codeset = locale.split_once('.').map(|(_, codeset)| codeset);
    match platform {
        Platform::MacOs if installed(locale) => {
            codeset.map_or(TextEncoding::Utf8, codeset_encoding)
        }
        Platform::MacOs => TextEncoding::Utf8,
        Platform::Linux => {
            let codeset = codeset.map(|codeset| {
                codeset
                    .split_once('@')
                    .map_or(codeset, |(codeset, _)| codeset)
            });
            match codeset.map(codeset_encoding) {
                Some(TextEncoding::Utf8) => TextEncoding::Utf8,
                Some(TextEncoding::Latin1 | TextEncoding::Latin9 | TextEncoding::Ascii) | None => {
                    TextEncoding::Ascii
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{TextEncoding, locale_encoding};
    use crate::measure::Platform;

    const MAC_LOCALES: [&str; 8] = [
        "en_US.UTF-8",
        "fr_FR.ISO8859-1",
        "fr_FR.ISO8859-15",
        "FR_fr.ISO8859-1",
        "fr_FR",
        "en_US.US-ASCII",
        "ja_JP.SJIS",
        "C.UTF-8",
    ];

    fn on_mac(locale: &str) -> TextEncoding {
        locale_encoding(Platform::MacOs, locale, |name| {
            MAC_LOCALES
                .iter()
                .any(|installed| installed.eq_ignore_ascii_case(name))
        })
    }

    fn on_linux(locale: &str) -> TextEncoding {
        locale_encoding(Platform::Linux, locale, |_| true)
    }

    #[test]
    fn a_mac_decodes_as_python_does_under_each_locale() {
        assert_eq!(on_mac("C"), TextEncoding::Utf8);
        assert_eq!(on_mac("POSIX"), TextEncoding::Utf8);
        assert_eq!(on_mac("en_US.UTF-8"), TextEncoding::Utf8);
        assert_eq!(on_mac("C.UTF-8"), TextEncoding::Utf8);
        assert_eq!(on_mac("fr_FR.ISO8859-1"), TextEncoding::Latin1);
        assert_eq!(on_mac("FR_fr.ISO8859-1"), TextEncoding::Latin1);
        assert_eq!(on_mac("fr_FR.ISO8859-15"), TextEncoding::Latin9);
        assert_eq!(on_mac("fr_FR"), TextEncoding::Utf8);
        assert_eq!(on_mac("en_US.US-ASCII"), TextEncoding::Ascii);
        assert_eq!(on_mac("ja_JP.SJIS"), TextEncoding::Ascii);
        assert_eq!(on_mac("xx_YY.ISO8859-1"), TextEncoding::Utf8);
        assert_eq!(on_mac("fr_FR.iso88591"), TextEncoding::Utf8);
    }

    #[test]
    fn linux_decodes_beyond_ascii_only_where_every_install_agrees() {
        assert_eq!(on_linux("POSIX"), TextEncoding::Utf8);
        assert_eq!(on_linux("en_US.UTF-8"), TextEncoding::Utf8);
        assert_eq!(on_linux("en_US.utf8"), TextEncoding::Utf8);
        assert_eq!(on_linux("sr_RS.UTF-8@latin"), TextEncoding::Utf8);
        assert_eq!(on_linux("fr_FR.ISO-8859-1"), TextEncoding::Ascii);
        assert_eq!(on_linux("fr_FR.ISO-8859-15@euro"), TextEncoding::Ascii);
        assert_eq!(on_linux("en_US"), TextEncoding::Ascii);
    }

    #[test]
    fn each_encoding_decodes_as_its_python_codec() {
        let latin = vec![b'C', b'a', b'f', 0xe9];
        assert_eq!(
            TextEncoding::Latin1.decode(latin.clone()).as_deref(),
            Some("Café")
        );
        assert_eq!(
            TextEncoding::Latin9.decode(latin.clone()).as_deref(),
            Some("Café")
        );
        assert_eq!(
            TextEncoding::Latin9
                .decode(vec![0xa4, 0xa6, 0xa8, 0xb4, 0xb8, 0xbc, 0xbd, 0xbe])
                .as_deref(),
            Some("€ŠšŽžŒœŸ")
        );
        assert_eq!(TextEncoding::Utf8.decode(latin.clone()), None);
        assert_eq!(TextEncoding::Ascii.decode(latin), None);
        assert_eq!(
            TextEncoding::Ascii.decode(b"Arial".to_vec()).as_deref(),
            Some("Arial")
        );
        assert_eq!(
            TextEncoding::Utf8
                .decode("Café".as_bytes().to_vec())
                .as_deref(),
            Some("Café")
        );
    }
}
