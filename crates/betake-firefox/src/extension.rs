pub struct File {
    pub name: &'static str,
    pub content: &'static [u8],
}

macro_rules! files {
    ($($name:literal)*) => {
        pub const FILES: &[File] = &[$(File {
            name: $name,
            content: include_bytes!(concat!("../../../src/betake/firefox_experiment/", $name)),
        }),*];
    };
}

files! {
    "manifest.json"
    "schema.json"
    "parent.js"
    "background.js"
    "page_schema.json"
    "page_parent.js"
    "aria.js"
    "page.js"
    "viewer_actor.sys.mjs"
    "signals_schema.json"
    "signals_parent.js"
    "addons_schema.json"
    "addons_parent.js"
    "jars_schema.json"
    "jars_parent.js"
    "dialogs_schema.json"
    "dialogs_parent.js"
    "upload_schema.json"
    "upload_parent.js"
    "upload_actor.sys.mjs"
    "downloads_schema.json"
    "downloads_parent.js"
    "pickers_schema.json"
    "pickers_parent.js"
    "outside_schema.json"
    "outside_parent.js"
    "data_schema.json"
    "data_parent.js"
    "stream_schema.json"
    "stream_parent.js"
    "field_schema.json"
    "field_parent.js"
    "field_actor.sys.mjs"
    "credentials_schema.json"
    "credentials_parent.js"
    "input.js"
    "clickable.js"
    "focus.js"
    "editor.js"
    "cover.js"
    "input_content.js"
}

const LOCAL_HEADER: u32 = 0x0403_4b50;
const CENTRAL_HEADER: u32 = 0x0201_4b50;
const END_OF_DIRECTORY: u32 = 0x0605_4b50;
const LOCAL_HEADER_LENGTH: usize = 30;
const CENTRAL_HEADER_LENGTH: usize = 46;
const END_OF_DIRECTORY_LENGTH: usize = 22;
const VERSION: u16 = 20;
const MADE_ON_UNIX: u16 = 3 << 8 | VERSION;
const NO_FLAGS: u16 = 0;
const STORED: u16 = 0;
const MIDNIGHT: u16 = 0;
const FIRST_OF_JANUARY_1980: u16 = 1 << 5 | 1;
const NO_EXTRA_FIELD: u16 = 0;
const NO_COMMENT_FIRST_DISK_NO_INTERNAL_ATTRIBUTES: [u8; 6] = [0; 6];
const OWNER_READS_AND_WRITES: u32 = 0o600 << 16;
const ONE_DISK: [u8; 4] = [0; 4];
const NO_COMMENT: u16 = 0;
const CRC32_POLYNOMIAL: u32 = 0xedb8_8320;
const ARCHIVE_LENGTH: usize = archive_length(FILES);

const _: () = assert!(fits_the_format(FILES));

const fn archive_length(files: &[File]) -> usize {
    let mut length = END_OF_DIRECTORY_LENGTH;
    let mut index = 0;
    while index < files.len() {
        length += LOCAL_HEADER_LENGTH
            + CENTRAL_HEADER_LENGTH
            + 2 * files[index].name.len()
            + files[index].content.len();
        index += 1;
    }
    length
}

const fn fits_the_format(files: &[File]) -> bool {
    let mut index = 0;
    while index < files.len() {
        let name = files[index].name;
        if !name.is_ascii() || name.len() > u16::MAX as usize {
            return false;
        }
        index += 1;
    }
    files.len() <= u16::MAX as usize && archive_length(files) <= u32::MAX as usize
}

const fn two_bytes(length: usize) -> [u8; 2] {
    (length as u16).to_le_bytes()
}

const fn four_bytes(length: usize) -> [u8; 4] {
    (length as u32).to_le_bytes()
}

fn crc32(content: &[u8]) -> u32 {
    !content.iter().fold(u32::MAX, |crc, byte| {
        (0..u8::BITS).fold(crc ^ u32::from(*byte), |crc, _| {
            (crc >> 1) ^ (CRC32_POLYNOMIAL & 0_u32.wrapping_sub(crc & 1))
        })
    })
}

fn member(file: &File) -> Vec<u8> {
    let size = four_bytes(file.content.len());
    [VERSION, NO_FLAGS, STORED, MIDNIGHT, FIRST_OF_JANUARY_1980]
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .chain(crc32(file.content).to_le_bytes())
        .chain(size)
        .chain(size)
        .chain(two_bytes(file.name.len()))
        .chain(NO_EXTRA_FIELD.to_le_bytes())
        .collect()
}

pub fn archive() -> Vec<u8> {
    let mut archive = Vec::with_capacity(ARCHIVE_LENGTH);
    let mut directory = Vec::new();
    for file in FILES {
        let member = member(file);
        directory.extend(CENTRAL_HEADER.to_le_bytes());
        directory.extend(MADE_ON_UNIX.to_le_bytes());
        directory.extend(&member);
        directory.extend(NO_COMMENT_FIRST_DISK_NO_INTERNAL_ATTRIBUTES);
        directory.extend(OWNER_READS_AND_WRITES.to_le_bytes());
        directory.extend(four_bytes(archive.len()));
        directory.extend(file.name.as_bytes());
        archive.extend(LOCAL_HEADER.to_le_bytes());
        archive.extend(&member);
        archive.extend(file.name.as_bytes());
        archive.extend(file.content);
    }
    let directory_offset = four_bytes(archive.len());
    archive.extend(&directory);
    archive.extend(END_OF_DIRECTORY.to_le_bytes());
    archive.extend(ONE_DISK);
    archive.extend(two_bytes(FILES.len()));
    archive.extend(two_bytes(FILES.len()));
    archive.extend(four_bytes(directory.len()));
    archive.extend(directory_offset);
    archive.extend(NO_COMMENT.to_le_bytes());
    archive
}
