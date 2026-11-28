const BLOCK: usize = 512;
const NAME: std::ops::Range<usize> = 0..100;
const SIZE: std::ops::Range<usize> = 124..136;
const KIND: usize = 156;
const MAGIC: std::ops::Range<usize> = 257..262;
const PREFIX: std::ops::Range<usize> = 345..500;

fn c_string(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(bytes.get(..end).unwrap_or_default()).into_owned()
}

fn octal(field: &[u8]) -> Option<usize> {
    let text = c_string(field);
    usize::from_str_radix(text.trim_matches([' ', '\0']), 8).ok()
}

fn header_name(header: &[u8]) -> String {
    let name = c_string(header.get(NAME).unwrap_or_default());
    let prefix = if header.get(MAGIC) == Some(b"ustar") {
        c_string(header.get(PREFIX).unwrap_or_default())
    } else {
        String::new()
    };
    if prefix.is_empty() {
        name
    } else {
        format!("{prefix}/{name}")
    }
}

fn pax_path(records: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(records);
    text.lines()
        .filter_map(|record| record.split_once(' ').map(|(_, field)| field))
        .filter_map(|field| field.strip_prefix("path="))
        .next_back()
        .map(str::to_owned)
}

pub fn regular_file(archive: &[u8], wanted: &str) -> Option<Vec<u8>> {
    let mut offset = 0;
    let mut found = None;
    let mut next_name: Option<String> = None;
    while let Some(header) = archive.get(offset..offset + BLOCK) {
        if header.iter().all(|byte| *byte == 0) {
            break;
        }
        let size = octal(header.get(SIZE)?)?;
        let start = offset + BLOCK;
        let data = archive.get(start..start + size)?;
        let name = next_name.take().unwrap_or_else(|| header_name(header));
        match header.get(KIND).copied()? {
            b'L' => next_name = Some(c_string(data)),
            b'x' => next_name = pax_path(data),
            b'0' | b'7' | 0 if name == wanted => found = Some(data.to_vec()),
            _ => {}
        }
        offset = start + size.div_ceil(BLOCK) * BLOCK;
    }
    found
}

#[cfg(test)]
pub mod build {
    const BLOCK: usize = 512;

    pub fn entry(archive: &mut Vec<u8>, name: &str, kind: u8, data: &[u8]) {
        let mut header = vec![0_u8; BLOCK];
        header[..name.len()].copy_from_slice(name.as_bytes());
        let size = format!("{:011o}\0", data.len());
        header[124..136].copy_from_slice(size.as_bytes());
        header[156] = kind;
        header[257..262].copy_from_slice(b"ustar");
        archive.extend_from_slice(&header);
        archive.extend_from_slice(data);
        archive.resize(archive.len().div_ceil(BLOCK) * BLOCK, 0);
    }

    pub fn finish(archive: &mut Vec<u8>) {
        archive.resize(archive.len() + 2 * BLOCK, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::build::{entry, finish};
    use super::regular_file;

    #[test]
    fn a_member_is_found_by_its_name() {
        let mut archive = Vec::new();
        entry(&mut archive, "package/", b'5', b"");
        entry(&mut archive, "package/bin/esbuild", b'0', b"binary");
        entry(&mut archive, "package/README", b'0', b"read me");
        finish(&mut archive);

        assert_eq!(
            Some(b"binary".to_vec()),
            regular_file(&archive, "package/bin/esbuild")
        );
        assert_eq!(None, regular_file(&archive, "package/"));
        assert_eq!(None, regular_file(&archive, "package/missing"));
    }

    #[test]
    fn a_pax_path_names_the_next_member() {
        let mut archive = Vec::new();
        entry(
            &mut archive,
            "PaxHeader",
            b'x',
            b"28 path=package/bin/esbuild\n",
        );
        entry(&mut archive, "short", b'0', b"binary");
        finish(&mut archive);

        assert_eq!(
            Some(b"binary".to_vec()),
            regular_file(&archive, "package/bin/esbuild")
        );
    }
}
