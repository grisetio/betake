use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use betake_protocol::Value;
use thiserror::Error;

pub const UPLOAD_MAX_BYTES: usize = 25 * 1024 * 1024;
pub const UPLOAD_MAX_NAME_BYTES: usize = 255;
const ENCODED_MAX_CHARS: usize = 4 * UPLOAD_MAX_BYTES.div_ceil(3);
const SURROGATE_UTF8_BYTES: usize = 3;
const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly"
))]
const O_NONBLOCK: i32 = 0x0004;
#[cfg(all(
    target_os = "linux",
    any(
        target_arch = "x86_64",
        target_arch = "x86",
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "riscv64",
        target_arch = "powerpc64",
        target_arch = "s390x",
        target_arch = "loongarch64"
    )
))]
const O_NONBLOCK: i32 = 0o4000;

#[derive(Debug, Error)]
pub enum UploadError {
    #[error("FILE cannot be read: {}", strerror(.0))]
    Unreadable(io::Error),
    #[error("FILE must be a regular file")]
    NotRegular,
    #[error("FILE must not exceed {} bytes", UPLOAD_MAX_BYTES)]
    TooLarge,
    #[error("FILE has a name a page cannot receive")]
    Unnamable,
    #[error("{}", python_os_error(.0))]
    Os(io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum UploadContentError {
    #[error("upload content is not base64")]
    NotBase64,
    #[error("upload must not exceed {} bytes", UPLOAD_MAX_BYTES)]
    TooLarge,
}

fn strerror(error: &io::Error) -> String {
    let text = error.to_string();
    match error.raw_os_error() {
        Some(code) => text
            .strip_suffix(&format!(" (os error {code})"))
            .unwrap_or(&text)
            .to_owned(),
        None => text,
    }
}

fn python_os_error(error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(code) => format!("[Errno {code}] {}", strerror(error)),
        None => error.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upload {
    name: OsString,
    path: PathBuf,
    content: Vec<u8>,
}

impl Upload {
    pub fn read(path: &Path) -> Result<Self, UploadError> {
        let resolved = realpath(path.as_os_str().as_bytes()).map_err(UploadError::Os)?;
        let name = last_name(path.as_os_str().as_bytes())
            .or_else(|| last_name(&resolved))
            .unwrap_or_default();
        let resolved = PathBuf::from(OsString::from_vec(resolved));
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(O_NONBLOCK)
            .open(&resolved)
            .map_err(UploadError::Unreadable)?;
        if !file
            .metadata()
            .map_err(UploadError::Os)?
            .file_type()
            .is_file()
        {
            return Err(UploadError::NotRegular);
        }
        let mut content = Vec::new();
        file.take(UPLOAD_MAX_BYTES as u64 + 1)
            .read_to_end(&mut content)
            .map_err(UploadError::Os)?;
        if content.len() > UPLOAD_MAX_BYTES {
            return Err(UploadError::TooLarge);
        }
        if !receivable_os_name(&name) {
            return Err(UploadError::Unnamable);
        }
        Ok(Self {
            name,
            path: resolved,
            content,
        })
    }

    pub fn name(&self) -> &OsStr {
        &self.name
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn content(&self) -> &[u8] {
        &self.content
    }

    pub fn content_base64(&self) -> String {
        encode_base64(&self.content)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireUpload {
    name: Vec<u16>,
    path: Vec<u16>,
    content: Vec<u16>,
}

impl WireUpload {
    pub fn from_value(value: &Value) -> Option<Self> {
        let Value::Object(object) = value else {
            return None;
        };
        let text = |key: &str| {
            if let Some(Value::String(text)) = object.get(key) {
                Some(text.units().to_vec())
            } else {
                None
            }
        };
        let (name, path, content) = (text("name")?, text("path")?, text("content")?);
        let accepted = object.len() == 3
            && receivable_wire_name(&name)
            && path.first() == Some(&u16::from(b'/'))
            && !path.contains(&0)
            && code_points_within(&content, ENCODED_MAX_CHARS);
        accepted.then_some(Self {
            name,
            path,
            content,
        })
    }

    pub fn name(&self) -> &[u16] {
        &self.name
    }

    pub fn path(&self) -> &[u16] {
        &self.path
    }

    pub fn decode(&self) -> Result<UploadFile, UploadContentError> {
        let content = decode_base64(&self.content).ok_or(UploadContentError::NotBase64)?;
        if content.len() > UPLOAD_MAX_BYTES {
            return Err(UploadContentError::TooLarge);
        }
        Ok(UploadFile {
            name: self.name.clone(),
            content,
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct UploadFile {
    name: Vec<u16>,
    content: Vec<u8>,
}

impl std::fmt::Debug for UploadFile {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("UploadFile")
            .field("name", &String::from_utf16_lossy(&self.name))
            .finish_non_exhaustive()
    }
}

impl UploadFile {
    pub fn name(&self) -> &[u16] {
        &self.name
    }

    pub fn content(&self) -> &[u8] {
        &self.content
    }
}

pub fn is_within(path: &Path, roots: &[PathBuf]) -> io::Result<bool> {
    let candidate = PathBuf::from(OsString::from_vec(realpath(path.as_os_str().as_bytes())?));
    for root in roots {
        let root = PathBuf::from(OsString::from_vec(realpath(root.as_os_str().as_bytes())?));
        if candidate.starts_with(&root) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn code_points_within(units: &[u16], limit: usize) -> bool {
    units.len() <= limit || char::decode_utf16(units.iter().copied()).count() <= limit
}

fn receivable_os_name(name: &OsStr) -> bool {
    let bytes = name.as_bytes();
    let python_length: usize = bytes
        .utf8_chunks()
        .map(|chunk| chunk.valid().len() + SURROGATE_UTF8_BYTES * chunk.invalid().len())
        .sum();
    !matches!(bytes, b"" | b"." | b"..")
        && !bytes.contains(&b'/')
        && !bytes.contains(&0)
        && python_length <= UPLOAD_MAX_NAME_BYTES
}

fn receivable_wire_name(units: &[u16]) -> bool {
    let python_length: usize = char::decode_utf16(units.iter().copied())
        .map(|character| character.map_or(SURROGATE_UTF8_BYTES, char::len_utf8))
        .sum();
    let dot = u16::from(b'.');
    !(units.is_empty() || units == [dot] || units == [dot, dot])
        && !units.contains(&u16::from(b'/'))
        && !units.contains(&0)
        && python_length <= UPLOAD_MAX_NAME_BYTES
}

fn encode_base64(bytes: &[u8]) -> String {
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let group = chunk
            .iter()
            .chain(std::iter::repeat(&0))
            .take(3)
            .fold(0u32, |group, &byte| group << 8 | u32::from(byte));
        for position in 0..4 {
            if position <= chunk.len() {
                let sextet = (group >> (18 - 6 * position)) & 0x3f;
                encoded.push(char::from(BASE64_ALPHABET[sextet as usize]));
            } else {
                encoded.push('=');
            }
        }
    }
    encoded
}

const NOT_BASE64: u8 = 0xff;
const BASE64_SEXTETS: [u8; 128] = {
    let mut sextets = [NOT_BASE64; 128];
    let mut index = 0;
    while index < BASE64_ALPHABET.len() {
        sextets[BASE64_ALPHABET[index] as usize] = index as u8;
        index += 1;
    }
    sextets
};

fn decode_base64(units: &[u16]) -> Option<Vec<u8>> {
    let padding = units
        .iter()
        .rev()
        .take_while(|&&unit| unit == u16::from(b'='))
        .count();
    let data = units.get(..units.len() - padding)?;
    if !matches!((data.len() % 4, padding), (0, 0) | (2, 2) | (3, 1)) {
        return None;
    }
    let mut decoded = Vec::with_capacity(data.len() / 4 * 3 + 2);
    for chunk in data.chunks(4) {
        let mut group = 0u32;
        for &unit in chunk {
            let sextet = BASE64_SEXTETS
                .get(usize::from(unit))
                .copied()
                .filter(|&sextet| sextet != NOT_BASE64)?;
            group = group << 6 | u32::from(sextet);
        }
        group <<= 6 * (4 - chunk.len());
        let [_, first, second, third] = group.to_be_bytes();
        decoded.extend_from_slice(&[first, second, third][..chunk.len() - 1]);
    }
    Some(decoded)
}

fn last_name(path: &[u8]) -> Option<OsString> {
    path.split(|&byte| byte == b'/')
        .rfind(|part| !matches!(*part, b"" | b"."))
        .map(|part| OsString::from_vec(part.to_vec()))
}

fn join(base: &[u8], name: &[u8]) -> Vec<u8> {
    if name.starts_with(b"/") {
        name.to_vec()
    } else if base.is_empty() || base.ends_with(b"/") {
        [base, name].concat()
    } else {
        [base, b"/", name].concat()
    }
}

fn split(path: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let cut = path
        .iter()
        .rposition(|&byte| byte == b'/')
        .map_or(0, |slash| slash + 1);
    let (head, tail) = path.split_at(cut);
    let head = if !head.is_empty() && head.iter().any(|&byte| byte != b'/') {
        let kept = head.len() - head.iter().rev().take_while(|&&byte| byte == b'/').count();
        head.get(..kept).unwrap_or_default()
    } else {
        head
    };
    (head.to_vec(), tail.to_vec())
}

type Seen = HashMap<Vec<u8>, Option<Vec<u8>>>;

fn join_realpath(mut path: Vec<u8>, rest: &[u8], seen: &mut Seen) -> io::Result<(Vec<u8>, bool)> {
    let mut rest = rest;
    if let Some(relative) = rest.strip_prefix(b"/") {
        rest = relative;
        path = b"/".to_vec();
    }
    while !rest.is_empty() {
        let (name, after) = match rest.iter().position(|&byte| byte == b'/') {
            Some(slash) => (
                rest.get(..slash).unwrap_or_default(),
                rest.get(slash + 1..).unwrap_or_default(),
            ),
            None => (rest, &[][..]),
        };
        rest = after;
        if name.is_empty() || name == b"." {
            continue;
        }
        if name == b".." {
            if path.is_empty() {
                path = b"..".to_vec();
            } else {
                let (head, tail) = split(&path);
                path = if tail == b".." {
                    join(&join(&head, b".."), b"..")
                } else {
                    head
                };
            }
            continue;
        }
        let candidate = join(&path, name);
        let is_link = fs::symlink_metadata(OsStr::from_bytes(&candidate))
            .is_ok_and(|metadata| metadata.file_type().is_symlink());
        if !is_link {
            path = candidate;
            continue;
        }
        if let Some(resolved) = seen.get(&candidate) {
            match resolved {
                Some(resolved) => {
                    path = resolved.clone();
                    continue;
                }
                None => return Ok((join(&candidate, rest), false)),
            }
        }
        seen.insert(candidate.clone(), None);
        let target = fs::read_link(OsStr::from_bytes(&candidate))?;
        let (resolved, ok) = join_realpath(path, target.as_os_str().as_bytes(), seen)?;
        path = resolved;
        if !ok {
            return Ok((join(&path, rest), false));
        }
        seen.insert(candidate, Some(path.clone()));
    }
    Ok((path, true))
}

fn normpath(path: &[u8]) -> Vec<u8> {
    if path.is_empty() {
        return b".".to_vec();
    }
    let initial_slashes = if path.starts_with(b"//") && !path.starts_with(b"///") {
        2
    } else {
        usize::from(path.starts_with(b"/"))
    };
    let mut parts: Vec<&[u8]> = Vec::new();
    for part in path.split(|&byte| byte == b'/') {
        if part.is_empty() || part == b"." {
            continue;
        }
        if part != b".."
            || (initial_slashes == 0 && parts.is_empty())
            || parts.last() == Some(&&b".."[..])
        {
            parts.push(part);
        } else {
            parts.pop();
        }
    }
    let mut normalized = vec![b'/'; initial_slashes];
    normalized.extend(parts.join(&b'/'));
    if normalized.is_empty() {
        b".".to_vec()
    } else {
        normalized
    }
}

fn realpath(path: &[u8]) -> io::Result<Vec<u8>> {
    let (joined, _) = join_realpath(Vec::new(), path, &mut Seen::new())?;
    if joined.starts_with(b"/") {
        Ok(normpath(&joined))
    } else {
        let current = std::env::current_dir()?;
        Ok(normpath(&join(current.as_os_str().as_bytes(), &joined)))
    }
}
