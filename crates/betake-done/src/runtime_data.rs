pub const RUNTIME_DATA_CASES: [(&str, &str); 6] = [
    ("*.db", "runtime.db"),
    ("*.sqlite", "runtime.sqlite"),
    ("*.sqlite3", "runtime.sqlite3"),
    ("*-wal", "runtime.sqlite3-wal"),
    ("*-shm", "runtime.sqlite3-shm"),
    ("*-journal", "runtime.sqlite3-journal"),
];
pub const SQLITE_MAGIC: &[u8] = b"SQLite format 3\x00";
const WAL_MAGICS: [&[u8]; 2] = [b"\x37\x7f\x06\x82", b"\x37\x7f\x06\x83"];
const ROLLBACK_JOURNAL_MAGIC: &[u8] = b"\xd9\xd5\x05\xf9\x20\xa1\x63\xd7";
const CAPTURE_DIRECTORY: &str = "capture";

pub fn is_runtime_data(path: &str) -> bool {
    let parts: Vec<&str> = path
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    let name = parts.last().copied().unwrap_or("");
    parts.contains(&CAPTURE_DIRECTORY)
        || RUNTIME_DATA_CASES
            .iter()
            .any(|(pattern, _)| crate::glob::matches(name, pattern))
}

pub fn holds_runtime_signature(payload: &[u8]) -> bool {
    payload
        .windows(SQLITE_MAGIC.len())
        .any(|window| window == SQLITE_MAGIC)
        || WAL_MAGICS.iter().any(|magic| payload.starts_with(magic))
        || payload.starts_with(ROLLBACK_JOURNAL_MAGIC)
}

#[cfg(test)]
mod tests {
    use super::{SQLITE_MAGIC, holds_runtime_signature, is_runtime_data};

    #[test]
    fn runtime_names_and_signatures_are_found() {
        assert!(is_runtime_data("profile/cookies.sqlite"));
        assert!(is_runtime_data("a/capture/page.html"));
        assert!(!is_runtime_data("crates/betake-journal/src/lib.rs"));
        assert!(holds_runtime_signature(
            &[b"x".as_slice(), SQLITE_MAGIC].concat()
        ));
        assert!(holds_runtime_signature(b"\x37\x7f\x06\x83rest"));
        assert!(!holds_runtime_signature(b"plain"));
    }
}
