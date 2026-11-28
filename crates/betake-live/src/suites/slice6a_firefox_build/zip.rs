use std::io::Write;
use std::path::{Path, PathBuf};

use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};

use super::repository;
use crate::registry::{CaseError, CaseOutcome};
use crate::suites::slice6a_firefox_launch::os_error;

pub const DOS_DATE_1980: u16 = 0x0021;
const LOCAL_HEADER: u32 = 0x0403_4b50;
const CENTRAL_HEADER: u32 = 0x0201_4b50;
const END_OF_DIRECTORY: u32 = 0x0605_4b50;
const DEFLATED: u16 = 8;
const VERSION: u16 = 20;
const UNIX_CREATOR: u16 = 3 << 8;
const REGULAR_FILE_MODE: u32 = 0o100_644;
const UTF8_NAMES: u16 = 0x0800;

pub fn probe_dir() -> PathBuf {
    repository().join("fixtures").join("firefox_probe")
}

pub fn fixture_dir() -> PathBuf {
    repository().join("fixtures").join("firefox_fixtures")
}

struct Entry {
    name: String,
    crc: u32,
    compressed: u32,
    size: u32,
    flags: u16,
    offset: u32,
}

fn files_under(root: &Path) -> CaseOutcome<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).map_err(os_error)? {
            let path = entry.map_err(os_error)?.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.is_file() {
                found.push(path);
            }
        }
    }
    found.sort();
    Ok(found)
}

fn size_of(length: usize) -> CaseOutcome<u32> {
    u32::try_from(length).map_err(|_| CaseError::error("OverflowError", "zip member too large"))
}

fn short(length: usize) -> CaseOutcome<u16> {
    u16::try_from(length).map_err(|_| CaseError::error("OverflowError", "zip name too long"))
}

pub fn zip_directory(root: &Path) -> CaseOutcome<Vec<u8>> {
    let mut archive: Vec<u8> = Vec::new();
    let mut entries = Vec::new();
    for path in files_under(root)? {
        let relative = path
            .strip_prefix(root)
            .map_err(|error| CaseError::error("ValueError", error))?;
        let name = relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let content = std::fs::read(&path).map_err(os_error)?;
        let mut crc = Crc::new();
        crc.update(&content);
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&content).map_err(os_error)?;
        let compressed = encoder.finish().map_err(os_error)?;
        let flags = if name.is_ascii() { 0 } else { UTF8_NAMES };
        let entry = Entry {
            crc: crc.sum(),
            compressed: size_of(compressed.len())?,
            size: size_of(content.len())?,
            flags,
            offset: size_of(archive.len())?,
            name,
        };
        archive.extend(LOCAL_HEADER.to_le_bytes());
        archive.extend(VERSION.to_le_bytes());
        archive.extend(entry.flags.to_le_bytes());
        archive.extend(DEFLATED.to_le_bytes());
        archive.extend(0_u16.to_le_bytes());
        archive.extend(DOS_DATE_1980.to_le_bytes());
        archive.extend(entry.crc.to_le_bytes());
        archive.extend(entry.compressed.to_le_bytes());
        archive.extend(entry.size.to_le_bytes());
        archive.extend(short(entry.name.len())?.to_le_bytes());
        archive.extend(0_u16.to_le_bytes());
        archive.extend(entry.name.as_bytes());
        archive.extend(compressed);
        entries.push(entry);
    }
    let directory_offset = size_of(archive.len())?;
    for entry in &entries {
        archive.extend(CENTRAL_HEADER.to_le_bytes());
        archive.extend((UNIX_CREATOR | VERSION).to_le_bytes());
        archive.extend(VERSION.to_le_bytes());
        archive.extend(entry.flags.to_le_bytes());
        archive.extend(DEFLATED.to_le_bytes());
        archive.extend(0_u16.to_le_bytes());
        archive.extend(DOS_DATE_1980.to_le_bytes());
        archive.extend(entry.crc.to_le_bytes());
        archive.extend(entry.compressed.to_le_bytes());
        archive.extend(entry.size.to_le_bytes());
        archive.extend(short(entry.name.len())?.to_le_bytes());
        archive.extend(0_u16.to_le_bytes());
        archive.extend(0_u16.to_le_bytes());
        archive.extend(0_u16.to_le_bytes());
        archive.extend(0_u16.to_le_bytes());
        archive.extend((REGULAR_FILE_MODE << 16).to_le_bytes());
        archive.extend(entry.offset.to_le_bytes());
        archive.extend(entry.name.as_bytes());
    }
    let directory_size = size_of(archive.len())? - directory_offset;
    let count = short(entries.len())?;
    archive.extend(END_OF_DIRECTORY.to_le_bytes());
    archive.extend(0_u16.to_le_bytes());
    archive.extend(0_u16.to_le_bytes());
    archive.extend(count.to_le_bytes());
    archive.extend(count.to_le_bytes());
    archive.extend(directory_size.to_le_bytes());
    archive.extend(directory_offset.to_le_bytes());
    archive.extend(0_u16.to_le_bytes());
    Ok(archive)
}

pub fn write_probe_xpi(destination: &Path) -> CaseOutcome {
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(os_error)?;
    }
    std::fs::write(destination, zip_directory(&probe_dir())?).map_err(os_error)
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    use flate2::Crc;
    use flate2::read::DeflateDecoder;

    use super::zip_directory;
    use crate::tempdir::TempDir;

    fn u16_at(data: &[u8], at: usize) -> usize {
        usize::from(u16::from_le_bytes([data[at], data[at + 1]]))
    }

    fn u32_at(data: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
    }

    #[test]
    fn archives_round_trip_through_their_central_directory() {
        let root = TempDir::new("zip-", None).unwrap();
        std::fs::create_dir(root.path().join("experiment")).unwrap();
        let members: [(&str, Vec<u8>); 3] = [
            ("experiment/api.js", b"export const api = 1;\n".repeat(40)),
            ("manifest.json", b"{\"name\": \"probe\"}".to_vec()),
            ("empty.txt", Vec::new()),
        ];
        for (name, content) in &members {
            std::fs::write(root.path().join(name), content).unwrap();
        }

        let archive = zip_directory(root.path()).unwrap();

        let end = archive.len() - 22;
        assert_eq!(0x0605_4b50, u32_at(&archive, end));
        let count = u16_at(&archive, end + 10);
        assert_eq!(members.len(), count);
        let mut at = usize::try_from(u32_at(&archive, end + 16)).unwrap();
        let mut found = Vec::new();
        for _ in 0..count {
            assert_eq!(0x0201_4b50, u32_at(&archive, at));
            assert_eq!(8, u16_at(&archive, at + 10));
            let crc = u32_at(&archive, at + 16);
            let compressed = usize::try_from(u32_at(&archive, at + 20)).unwrap();
            let size = usize::try_from(u32_at(&archive, at + 24)).unwrap();
            let name_length = u16_at(&archive, at + 28);
            let extra = u16_at(&archive, at + 30) + u16_at(&archive, at + 32);
            let local = usize::try_from(u32_at(&archive, at + 42)).unwrap();
            let name = String::from_utf8(archive[at + 46..at + 46 + name_length].to_vec()).unwrap();
            at += 46 + name_length + extra;

            assert_eq!(0x0403_4b50, u32_at(&archive, local));
            assert_eq!(crc, u32_at(&archive, local + 14));
            assert_eq!(name_length, u16_at(&archive, local + 26));
            let data = local + 30 + name_length + u16_at(&archive, local + 28);
            let mut content = Vec::new();
            DeflateDecoder::new(&archive[data..data + compressed])
                .read_to_end(&mut content)
                .unwrap();
            assert_eq!(size, content.len());
            let mut check = Crc::new();
            check.update(&content);
            assert_eq!(crc, check.sum());
            found.push((name, content));
        }
        found.sort();
        let mut expected: Vec<(String, Vec<u8>)> = members
            .iter()
            .map(|(name, content)| ((*name).to_owned(), content.clone()))
            .collect();
        expected.sort();
        assert_eq!(expected, found);
    }
}
