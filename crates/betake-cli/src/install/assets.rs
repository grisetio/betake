use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use betake_firefox::app_files::find_app;
use betake_firefox::launch::{Platform, addon_id, addon_manifest, read_release};
use betake_installation::{ReleaseLine, check_patched_build};
use betake_security_watch::fetch::Environment as FetchEnvironment;
use betake_security_watch::proxy::SystemProxies;
use flate2::read::DeflateDecoder;
use sha2::{Digest, Sha256};
use ureq::tls::{Certificate, PemItem, RootCerts, TlsConfig, TlsProvider, parse_pem};
use ureq::{Agent, Proxy};

use crate::skill_cmd::write_atomic;

const HTTP_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_REDIRECTS: usize = 10;
const REDIRECT_STATUSES: [u16; 5] = [301, 302, 303, 307, 308];
const USER_AGENT: &str = "betake";
const MAX_DOWNLOAD_BYTES: u64 = 128 << 20;
const MAX_UNPACKED_BYTES: u64 = 256 << 20;
const SHA256_STAMP_FILE: &str = ".betake-sha256";
const RELEASE_REPO: &str = "grisetio/betake";
const FIREFOX_RELEASE_PATTERNS: [&str; 3] = [
    "*firefox*aarch64-darwin*.tar.gz",
    "*firefox*aarch64-darwin*.tar.zst",
    "SHA256SUMS",
];

const CERT_BUNDLE_PATHS: [&str; 3] = [
    "/etc/ssl/cert.pem",
    "/nix/var/nix/profiles/default/etc/ssl/certs/ca-bundle.crt",
    "/etc/ssl/certs/ca-certificates.crt",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinnedAddon {
    pub name: &'static str,
    pub gecko_id: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinnedFile {
    pub name: &'static str,
    pub file_name: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
}

pub const PINNED_ADDONS: [PinnedAddon; 2] = [
    PinnedAddon {
        name: "ublock-origin",
        gecko_id: "uBlock0@raymondhill.net",
        url: "https://addons.mozilla.org/firefox/downloads/file/5034826/ublock_origin-1.75.0.xpi",
        sha256: "5b74415860456370644bd80f16125e865b0e6c356bb5dfcfb84069967eaa5287",
    },
    PinnedAddon {
        name: "consent-o-matic",
        gecko_id: "gdpr@cavi.au.dk",
        url: "https://addons.mozilla.org/firefox/downloads/file/4515369/consent_o_matic-1.1.5.xpi",
        sha256: "a2119abc329638d6e7af1ab4e5548a348465e02eec11de08dee0af84919923dc",
    },
];

pub const PINNED_PHISHING_LIST: PinnedFile = PinnedFile {
    name: "curben-phishing",
    file_name: "phishing-filter.txt",
    url: "https://raw.githubusercontent.com/curbengh/phishing-filter/2726973b1dc9c5c5b41e61b594bda2300aa5ce2c/phishing-filter.txt",
    sha256: "8c9ae542638323caa5ef8c0b4fe1e532bdad80c99203caf87eb7eebb7147a0bc",
};

#[derive(Debug, thiserror::Error)]
pub enum AssetError {
    #[error("{url}: not an HTTPS URL")]
    NotHttps { url: String },
    #[error("{url}: redirected more than {MAX_REDIRECTS} times")]
    TooManyRedirects { url: String },
    #[error("{url}: HTTP {status}")]
    HttpStatus { url: String, status: u16 },
    #[error("{url}: {detail}")]
    Transport { url: String, detail: String },
    #[error("SHA-256 mismatch for {name}: expected {expected}, got {actual}")]
    ChecksumMismatch {
        name: String,
        expected: String,
        actual: String,
    },
    #[error("invalid archive for {name}: {detail}")]
    Archive { name: String, detail: String },
    #[error("invalid add-on at {}: {detail}", .path.display())]
    Addon { path: PathBuf, detail: String },
    #[error("invalid phishing list at {}: {detail}", .path.display())]
    PhishingList { path: PathBuf, detail: String },
    #[error("invalid patched Firefox at {}: {detail}", .path.display())]
    Firefox { path: PathBuf, detail: String },
    #[error("{0}")]
    ReleaseUnavailable(String),
    #[error("filesystem error at {}: {source}", .path.display())]
    Io { path: PathBuf, source: io::Error },
}

pub trait Downloader {
    fn download(&mut self, url: &str) -> Result<Vec<u8>, AssetError>;
}

pub struct HttpsDownloader {
    agent: Agent,
}

fn load_certificates(environment: &FetchEnvironment) -> Vec<Certificate<'static>> {
    let mut certificates = Vec::new();
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(cert_file) = &environment.cert_file {
        candidates.push(cert_file.clone());
    }
    for path in CERT_BUNDLE_PATHS {
        candidates.push(PathBuf::from(path));
    }
    for path in candidates {
        let Ok(pem) = fs::read(&path) else {
            continue;
        };
        for item in parse_pem(&pem) {
            if let Ok(PemItem::Certificate(certificate)) = item {
                certificates.push(certificate);
            }
        }
        if !certificates.is_empty() {
            break;
        }
    }
    certificates
}

impl HttpsDownloader {
    pub fn from_environment() -> Self {
        let environment =
            FetchEnvironment::from_variables(std::env::vars_os(), SystemProxies::read);
        let proxy = environment
            .proxies
            .https()
            .and_then(|proxy| Proxy::new(proxy).ok());
        let tls = TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .root_certs(RootCerts::new_with_certs(&load_certificates(&environment)))
            .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .build();
        let config = Agent::config_builder()
            .tls_config(tls)
            .proxy(proxy)
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .user_agent(USER_AGENT)
            .timeout_resolve(Some(HTTP_TIMEOUT))
            .timeout_connect(Some(HTTP_TIMEOUT))
            .timeout_per_read(Some(HTTP_TIMEOUT))
            .timeout_per_write(Some(HTTP_TIMEOUT))
            .build();
        Self {
            agent: Agent::new_with_config(config),
        }
    }
}

impl Downloader for HttpsDownloader {
    fn download(&mut self, url: &str) -> Result<Vec<u8>, AssetError> {
        let mut current = url.to_owned();
        if !current.starts_with("https://") {
            return Err(AssetError::NotHttps { url: current });
        }
        for _ in 0..=MAX_REDIRECTS {
            let response =
                self.agent
                    .get(&current)
                    .call()
                    .map_err(|error| AssetError::Transport {
                        url: current.clone(),
                        detail: error.to_string(),
                    })?;
            let status = response.status().as_u16();
            if REDIRECT_STATUSES.contains(&status)
                && let Some(location) = response
                    .headers()
                    .get("location")
                    .and_then(|value| value.to_str().ok())
            {
                let next = resolve_redirect(&current, location);
                if !next.starts_with("https://") {
                    return Err(AssetError::NotHttps { url: next });
                }
                current = next;
                continue;
            }
            if !(200..300).contains(&status) {
                return Err(AssetError::HttpStatus {
                    url: current,
                    status,
                });
            }
            let mut reader = response
                .into_body()
                .into_with_config()
                .limit(MAX_DOWNLOAD_BYTES)
                .reader();
            let mut bytes = Vec::new();
            reader
                .read_to_end(&mut bytes)
                .map_err(|error| AssetError::Transport {
                    url: current,
                    detail: error.to_string(),
                })?;
            return Ok(bytes);
        }
        Err(AssetError::TooManyRedirects {
            url: url.to_owned(),
        })
    }
}

fn resolve_redirect(base: &str, location: &str) -> String {
    if location.starts_with("https://") || location.starts_with("http://") {
        return location.to_owned();
    }
    let (scheme, rest) = base.split_once("://").unwrap_or(("https", base));
    if let Some(network) = location.strip_prefix("//") {
        return format!("{scheme}://{network}");
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if location.starts_with('/') {
        return format!("{scheme}://{authority}{location}");
    }
    let path = rest
        .strip_prefix(authority)
        .unwrap_or_default()
        .split(['?', '#'])
        .next()
        .unwrap_or_default();
    let directory = path.rsplit_once('/').map_or("", |(directory, _)| directory);
    format!("{scheme}://{authority}{directory}/{location}")
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

pub fn verify_sha256(name: &str, bytes: &[u8], expected: &str) -> Result<(), AssetError> {
    let actual = sha256_hex(bytes);
    if actual != expected {
        return Err(AssetError::ChecksumMismatch {
            name: name.to_owned(),
            expected: expected.to_owned(),
            actual,
        });
    }
    Ok(())
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([*slice.first()?, *slice.get(1)?]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([
        *slice.first()?,
        *slice.get(1)?,
        *slice.get(2)?,
        *slice.get(3)?,
    ]))
}

fn find_eocd(bytes: &[u8]) -> Option<usize> {
    const EOCD_MIN: usize = 22;
    const MAX_COMMENT: usize = 65_535;
    if bytes.len() < EOCD_MIN {
        return None;
    }
    let start = bytes.len().saturating_sub(EOCD_MIN + MAX_COMMENT);
    let mut pos = bytes.len() - EOCD_MIN;
    loop {
        if read_u32_le(bytes, pos) == Some(0x0605_4b50) {
            let comment_len = usize::from(read_u16_le(bytes, pos + 20)?);
            if pos + EOCD_MIN + comment_len == bytes.len() {
                return Some(pos);
            }
        }
        if pos == start {
            return None;
        }
        pos -= 1;
    }
}

fn safe_relative_path(entry_name: &str) -> Option<PathBuf> {
    if entry_name.is_empty()
        || entry_name.starts_with('/')
        || entry_name.contains('\\')
        || entry_name.contains('\0')
    {
        return None;
    }
    let mut clean = PathBuf::new();
    for component in Path::new(entry_name).components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!clean.as_os_str().is_empty()).then_some(clean)
}

pub fn unpack_zip(name: &str, bytes: &[u8], dest: &Path) -> Result<(), AssetError> {
    let bad = |detail: &str| AssetError::Archive {
        name: name.to_owned(),
        detail: detail.to_owned(),
    };
    let eocd = find_eocd(bytes).ok_or_else(|| bad("missing ZIP end-of-central-directory"))?;
    let entry_count =
        usize::from(read_u16_le(bytes, eocd + 10).ok_or_else(|| bad("truncated ZIP entry count"))?);
    let cd_size =
        usize::try_from(read_u32_le(bytes, eocd + 12).ok_or_else(|| bad("truncated CD size"))?)
            .map_err(|_| bad("ZIP central directory size overflow"))?;
    let cd_offset =
        usize::try_from(read_u32_le(bytes, eocd + 16).ok_or_else(|| bad("truncated CD offset"))?)
            .map_err(|_| bad("ZIP central directory offset overflow"))?;
    let cd_end = cd_offset
        .checked_add(cd_size)
        .filter(|end| *end <= bytes.len())
        .ok_or_else(|| bad("ZIP central directory exceeds archive bounds"))?;

    fs::create_dir_all(dest).map_err(|source| AssetError::Io {
        path: dest.to_path_buf(),
        source,
    })?;

    let mut cursor = cd_offset;
    let mut total_written: u64 = 0;
    for _ in 0..entry_count {
        if cursor + 46 > cd_end || read_u32_le(bytes, cursor) != Some(0x0201_4b50) {
            return Err(bad("invalid ZIP central directory entry"));
        }
        let method = read_u16_le(bytes, cursor + 10).ok_or_else(|| bad("truncated method"))?;
        let compressed_size = usize::try_from(
            read_u32_le(bytes, cursor + 20).ok_or_else(|| bad("truncated compressed size"))?,
        )
        .map_err(|_| bad("compressed size overflow"))?;
        let uncompressed_size = u64::from(
            read_u32_le(bytes, cursor + 24).ok_or_else(|| bad("truncated uncompressed size"))?,
        );
        let name_len =
            usize::from(read_u16_le(bytes, cursor + 28).ok_or_else(|| bad("truncated name len"))?);
        let extra_len =
            usize::from(read_u16_le(bytes, cursor + 30).ok_or_else(|| bad("truncated extra len"))?);
        let comment_len = usize::from(
            read_u16_le(bytes, cursor + 32).ok_or_else(|| bad("truncated comment len"))?,
        );
        let external_attrs =
            read_u32_le(bytes, cursor + 38).ok_or_else(|| bad("truncated external attrs"))?;
        let local_offset = usize::try_from(
            read_u32_le(bytes, cursor + 42).ok_or_else(|| bad("truncated local offset"))?,
        )
        .map_err(|_| bad("local offset overflow"))?;

        let name_start = cursor + 46;
        let name_end = name_start
            .checked_add(name_len)
            .filter(|end| *end <= cd_end)
            .ok_or_else(|| bad("entry name exceeds central directory"))?;
        let entry_name = std::str::from_utf8(
            bytes
                .get(name_start..name_end)
                .ok_or_else(|| bad("entry name out of bounds"))?,
        )
        .map_err(|_| bad("entry name is not UTF-8"))?;
        cursor = name_end
            .checked_add(extra_len)
            .and_then(|pos| pos.checked_add(comment_len))
            .filter(|pos| *pos <= cd_end)
            .ok_or_else(|| bad("entry metadata exceeds central directory"))?;

        let unix_mode = (external_attrs >> 16) & 0o170_000;
        if unix_mode == 0o120_000 {
            return Err(bad("symlinks are not permitted in add-on archives"));
        }

        if entry_name.ends_with('/') {
            let trimmed = entry_name.trim_end_matches('/');
            if !trimmed.is_empty() {
                let relative =
                    safe_relative_path(trimmed).ok_or_else(|| bad("unsafe directory path"))?;
                let dir_path = dest.join(relative);
                fs::create_dir_all(&dir_path).map_err(|source| AssetError::Io {
                    path: dir_path,
                    source,
                })?;
            }
            continue;
        }

        let relative = safe_relative_path(entry_name).ok_or_else(|| bad("unsafe file path"))?;
        let target = dest.join(relative);

        if read_u32_le(bytes, local_offset) != Some(0x0403_4b50) {
            return Err(bad("invalid ZIP local file header"));
        }
        let local_name_len = usize::from(
            read_u16_le(bytes, local_offset + 26).ok_or_else(|| bad("truncated local name len"))?,
        );
        let local_extra_len = usize::from(
            read_u16_le(bytes, local_offset + 28)
                .ok_or_else(|| bad("truncated local extra len"))?,
        );
        let data_start = local_offset
            .checked_add(30)
            .and_then(|pos| pos.checked_add(local_name_len))
            .and_then(|pos| pos.checked_add(local_extra_len))
            .ok_or_else(|| bad("local header offset overflow"))?;
        let data_end = data_start
            .checked_add(compressed_size)
            .ok_or_else(|| bad("compressed data offset overflow"))?;
        let compressed = bytes
            .get(data_start..data_end)
            .ok_or_else(|| bad("compressed data exceeds archive bounds"))?;

        total_written = total_written
            .checked_add(uncompressed_size)
            .filter(|total| *total <= MAX_UNPACKED_BYTES)
            .ok_or_else(|| bad("unpacked archive exceeds safety limit"))?;

        let content = match method {
            0 => {
                if u64::try_from(compressed.len()).ok() != Some(uncompressed_size) {
                    return Err(bad("stored entry size mismatch"));
                }
                compressed.to_vec()
            }
            8 => {
                let mut decoder = DeflateDecoder::new(compressed).take(uncompressed_size + 1);
                let mut decoded = Vec::new();
                decoder
                    .read_to_end(&mut decoded)
                    .map_err(|_| bad("failed to inflate deflated entry"))?;
                if u64::try_from(decoded.len()).ok() != Some(uncompressed_size) {
                    return Err(bad("deflated entry size mismatch"));
                }
                decoded
            }
            _ => return Err(bad("unsupported ZIP compression method")),
        };

        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|source| AssetError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        fs::write(&target, content).map_err(|source| AssetError::Io {
            path: target,
            source,
        })?;
    }
    Ok(())
}

pub fn validate_addon_dir(dir: &Path) -> Result<String, AssetError> {
    let manifest_path = addon_manifest(dir);
    let manifest = fs::read(&manifest_path).map_err(|source| AssetError::Io {
        path: manifest_path,
        source,
    })?;
    addon_id(dir, &manifest).map_err(|error| AssetError::Addon {
        path: dir.to_path_buf(),
        detail: error.to_string(),
    })
}

pub fn discover_addons(spec: &Path) -> Result<Vec<PathBuf>, AssetError> {
    if addon_manifest(spec).is_file() {
        let _ = validate_addon_dir(spec)?;
        return Ok(vec![spec.to_path_buf()]);
    }
    if spec.is_dir() {
        let mut found = Vec::new();
        let entries = fs::read_dir(spec).map_err(|source| AssetError::Io {
            path: spec.to_path_buf(),
            source,
        })?;
        for entry in entries {
            let entry = entry.map_err(|source| AssetError::Io {
                path: spec.to_path_buf(),
                source,
            })?;
            let path = entry.path();
            if path.is_dir() && addon_manifest(&path).is_file() {
                let _ = validate_addon_dir(&path)?;
                found.push(path);
            }
        }
        found.sort();
        if !found.is_empty() {
            return Ok(found);
        }
    }
    Err(AssetError::Addon {
        path: spec.to_path_buf(),
        detail: "no unpacked add-ons with manifest.json found".to_owned(),
    })
}

pub fn provision_pinned_addons(
    assets_dir: &Path,
    downloader: &mut dyn Downloader,
) -> Result<Vec<PathBuf>, AssetError> {
    let addons_root = assets_dir.join("addons");
    fs::create_dir_all(&addons_root).map_err(|source| AssetError::Io {
        path: addons_root.clone(),
        source,
    })?;
    let mut dirs = Vec::new();
    for addon in PINNED_ADDONS {
        let dest = addons_root.join(addon.name);
        let stamp_path = dest.join(SHA256_STAMP_FILE);
        let already_valid = fs::read_to_string(&stamp_path)
            .ok()
            .is_some_and(|stamp| stamp.trim() == addon.sha256)
            && validate_addon_dir(&dest).ok().as_deref() == Some(addon.gecko_id);
        if already_valid {
            dirs.push(dest);
            continue;
        }
        let xpi = downloader.download(addon.url)?;
        verify_sha256(addon.name, &xpi, addon.sha256)?;
        let staging = addons_root.join(format!(".{}.staging.{}", addon.name, std::process::id()));
        let _ = fs::remove_dir_all(&staging);
        unpack_zip(addon.name, &xpi, &staging)?;
        let found_id = validate_addon_dir(&staging)?;
        if found_id != addon.gecko_id {
            let _ = fs::remove_dir_all(&staging);
            return Err(AssetError::Addon {
                path: dest,
                detail: format!("expected Gecko ID {}, found {found_id}", addon.gecko_id),
            });
        }
        write_atomic(&staging.join(SHA256_STAMP_FILE), addon.sha256.as_bytes()).map_err(
            |source| AssetError::Io {
                path: staging.join(SHA256_STAMP_FILE),
                source,
            },
        )?;
        if dest.exists() {
            fs::remove_dir_all(&dest).map_err(|source| AssetError::Io {
                path: dest.clone(),
                source,
            })?;
        }
        fs::rename(&staging, &dest).map_err(|source| AssetError::Io {
            path: dest.clone(),
            source,
        })?;
        dirs.push(dest);
    }
    Ok(dirs)
}

pub fn provision_phishing_list(
    assets_dir: &Path,
    provided: Option<&Path>,
    downloader: &mut dyn Downloader,
) -> Result<PathBuf, AssetError> {
    let dest = assets_dir.join(PINNED_PHISHING_LIST.file_name);
    if let Some(source_path) = provided {
        let bytes = fs::read(source_path).map_err(|error| AssetError::PhishingList {
            path: source_path.to_path_buf(),
            detail: error.to_string(),
        })?;
        if bytes.is_empty() {
            return Err(AssetError::PhishingList {
                path: source_path.to_path_buf(),
                detail: "file is empty".to_owned(),
            });
        }
        write_atomic(&dest, &bytes).map_err(|source| AssetError::Io {
            path: dest.clone(),
            source,
        })?;
        return Ok(dest);
    }
    if let Ok(existing) = fs::read(&dest)
        && sha256_hex(&existing) == PINNED_PHISHING_LIST.sha256
    {
        return Ok(dest);
    }
    let bytes = downloader.download(PINNED_PHISHING_LIST.url)?;
    verify_sha256(
        PINNED_PHISHING_LIST.name,
        &bytes,
        PINNED_PHISHING_LIST.sha256,
    )?;
    write_atomic(&dest, &bytes).map_err(|source| AssetError::Io {
        path: dest.clone(),
        source,
    })?;
    Ok(dest)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedFirefox {
    pub app: PathBuf,
    pub version: String,
    pub line: ReleaseLine,
}

pub fn validate_patched_firefox(
    browser_dir: &Path,
    line: ReleaseLine,
) -> Result<ValidatedFirefox, AssetError> {
    let platform = Platform::current();
    let app = find_app(browser_dir, platform).map_err(|error| AssetError::Firefox {
        path: browser_dir.to_path_buf(),
        detail: error.to_string(),
    })?;
    let release = read_release(&app, platform).map_err(|error| AssetError::Firefox {
        path: app.clone(),
        detail: error.to_string(),
    })?;
    let patched =
        check_patched_build(browser_dir, platform, platform, &release, line).map_err(|error| {
            AssetError::Firefox {
                path: browser_dir.to_path_buf(),
                detail: error.to_string(),
            }
        })?;
    Ok(ValidatedFirefox {
        app: patched.app().to_path_buf(),
        version: release.version,
        line: patched.line(),
    })
}

pub fn unpack_firefox_archive(
    archive: &Path,
    assets_dir: &Path,
    line: ReleaseLine,
) -> Result<(PathBuf, ValidatedFirefox), AssetError> {
    if !archive.is_file() {
        return Err(AssetError::Firefox {
            path: archive.to_path_buf(),
            detail: "archive file does not exist".to_owned(),
        });
    }
    let dest = assets_dir.join("firefox");
    let staging = assets_dir.join(format!(".firefox.staging.{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|source| AssetError::Io {
        path: staging.clone(),
        source,
    })?;
    let output = Command::new("tar")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(&staging)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| AssetError::Archive {
            name: archive.display().to_string(),
            detail: format!("could not run tar: {error}"),
        })?;
    if !output.status.success() {
        let _ = fs::remove_dir_all(&staging);
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(AssetError::Archive {
            name: archive.display().to_string(),
            detail: if detail.is_empty() {
                "tar extraction failed".to_owned()
            } else {
                detail
            },
        });
    }
    let candidate = find_unpacked_firefox_root(&staging);
    let validated = validate_patched_firefox(&candidate, line);
    if let Err(error) = validated {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }
    if dest.exists() {
        fs::remove_dir_all(&dest).map_err(|source| AssetError::Io {
            path: dest.clone(),
            source,
        })?;
    }
    fs::rename(&candidate, &dest).map_err(|source| AssetError::Io {
        path: dest.clone(),
        source,
    })?;
    let _ = fs::remove_dir_all(&staging);
    let release = validate_patched_firefox(&dest, line)?;
    Ok((dest, release))
}

fn find_unpacked_firefox_root(staging: &Path) -> PathBuf {
    let platform = Platform::current();
    if find_app(staging, platform).is_ok() {
        return staging.to_path_buf();
    }
    if let Ok(entries) = fs::read_dir(staging) {
        let subdirs: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        if let [only] = subdirs.as_slice()
            && find_app(only, platform).is_ok()
        {
            return only.clone();
        }
    }
    staging.to_path_buf()
}

fn is_firefox_archive(path: &Path) -> bool {
    path.is_file()
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(".tar.gz") || name.ends_with(".tar.zst"))
}

fn select_firefox_archive(download_dir: &Path) -> Option<PathBuf> {
    let mut matches: Vec<PathBuf> = fs::read_dir(download_dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| is_firefox_archive(path))
        .collect();
    matches.sort();
    matches.into_iter().next()
}

fn sha256_file_hex(path: &Path) -> Result<String, AssetError> {
    let mut file = fs::File::open(path).map_err(|source| AssetError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(|source| AssetError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if count == 0 {
            break;
        }
        if let Some(chunk) = buffer.get(..count) {
            hasher.update(chunk);
        }
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

fn parse_sha256sum_for(contents: &str, file_name: &str) -> Option<String> {
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((hash, rest)) = trimmed.split_once(char::is_whitespace) else {
            continue;
        };
        if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            continue;
        }
        let entry = rest.trim_start();
        let entry = entry.strip_prefix('*').unwrap_or(entry);
        let entry = entry.strip_prefix("./").unwrap_or(entry);
        if entry == file_name {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn verify_release_archive_checksum(download_dir: &Path, archive: &Path) -> Result<(), AssetError> {
    let sums_path = download_dir.join("SHA256SUMS");
    if !sums_path.is_file() {
        return Ok(());
    }
    let contents = fs::read_to_string(&sums_path).map_err(|source| AssetError::Io {
        path: sums_path,
        source,
    })?;
    let Some(file_name) = archive.file_name().and_then(|name| name.to_str()) else {
        return Ok(());
    };
    let Some(expected) = parse_sha256sum_for(&contents, file_name) else {
        return Ok(());
    };
    let actual = sha256_file_hex(archive)?;
    if actual != expected {
        return Err(AssetError::ChecksumMismatch {
            name: file_name.to_owned(),
            expected,
            actual,
        });
    }
    Ok(())
}

pub fn download_firefox_from_release(
    release_tag: Option<&str>,
    assets_dir: &Path,
    line: ReleaseLine,
) -> Result<(PathBuf, ValidatedFirefox), AssetError> {
    let download_dir = assets_dir.join(format!(".firefox-download.{}", std::process::id()));
    let _ = fs::remove_dir_all(&download_dir);
    fs::create_dir_all(&download_dir).map_err(|source| AssetError::Io {
        path: download_dir.clone(),
        source,
    })?;

    let mut command = Command::new("gh");
    command
        .arg("release")
        .arg("download")
        .arg("--repo")
        .arg(RELEASE_REPO)
        .arg("--dir")
        .arg(&download_dir)
        .stdin(Stdio::null());
    for pattern in FIREFOX_RELEASE_PATTERNS {
        command.arg("--pattern").arg(pattern);
    }
    if let Some(tag) = release_tag {
        command.arg(tag);
    }

    let result = command.output();
    let archive = match result {
        Ok(output) if output.status.success() => select_firefox_archive(&download_dir),
        Ok(_) | Err(_) => None,
    };

    let Some(archive) = archive else {
        let _ = fs::remove_dir_all(&download_dir);
        return Err(AssetError::ReleaseUnavailable(format!(
            "could not download patched Firefox from {RELEASE_REPO} release; pass --firefox-dir PATH or --firefox-archive PATH, or sign in with gh auth login and run betake install again"
        )));
    };

    let unpacked = verify_release_archive_checksum(&download_dir, &archive)
        .and_then(|()| unpack_firefox_archive(&archive, assets_dir, line));
    let _ = fs::remove_dir_all(&download_dir);
    unpacked
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use flate2::Compression;
    use flate2::write::DeflateEncoder;

    use super::{
        AssetError, Downloader, PINNED_ADDONS, PINNED_PHISHING_LIST, discover_addons,
        provision_phishing_list, select_firefox_archive, sha256_hex, unpack_zip,
        verify_release_archive_checksum, verify_sha256,
    };

    static SCRATCHES: AtomicUsize = AtomicUsize::new(0);

    fn scratch(name: &str) -> PathBuf {
        let id = SCRATCHES.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "betake-install-assets-{name}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn build_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut archive = Vec::new();
        let mut central = Vec::new();
        for (name, data, deflate) in entries {
            let local_offset = u32::try_from(archive.len()).unwrap();
            let (method, payload): (u16, Vec<u8>) = if *deflate {
                let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
                encoder.write_all(data).unwrap();
                (8, encoder.finish().unwrap())
            } else {
                (0, data.to_vec())
            };
            let comp_len = u32::try_from(payload.len()).unwrap();
            let uncomp_len = u32::try_from(data.len()).unwrap();
            let name_len = u16::try_from(name.len()).unwrap();

            archive.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
            archive.extend_from_slice(&20_u16.to_le_bytes());
            archive.extend_from_slice(&0_u16.to_le_bytes());
            archive.extend_from_slice(&method.to_le_bytes());
            archive.extend_from_slice(&0_u16.to_le_bytes());
            archive.extend_from_slice(&0_u16.to_le_bytes());
            archive.extend_from_slice(&0_u32.to_le_bytes());
            archive.extend_from_slice(&comp_len.to_le_bytes());
            archive.extend_from_slice(&uncomp_len.to_le_bytes());
            archive.extend_from_slice(&name_len.to_le_bytes());
            archive.extend_from_slice(&0_u16.to_le_bytes());
            archive.extend_from_slice(name.as_bytes());
            archive.extend_from_slice(&payload);

            central.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
            central.extend_from_slice(&20_u16.to_le_bytes());
            central.extend_from_slice(&20_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u32.to_le_bytes());
            central.extend_from_slice(&comp_len.to_le_bytes());
            central.extend_from_slice(&uncomp_len.to_le_bytes());
            central.extend_from_slice(&name_len.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u32.to_le_bytes());
            central.extend_from_slice(&local_offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd_offset = u32::try_from(archive.len()).unwrap();
        let cd_size = u32::try_from(central.len()).unwrap();
        let count = u16::try_from(entries.len()).unwrap();
        archive.extend_from_slice(&central);
        archive.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
        archive.extend_from_slice(&0_u16.to_le_bytes());
        archive.extend_from_slice(&0_u16.to_le_bytes());
        archive.extend_from_slice(&count.to_le_bytes());
        archive.extend_from_slice(&count.to_le_bytes());
        archive.extend_from_slice(&cd_size.to_le_bytes());
        archive.extend_from_slice(&cd_offset.to_le_bytes());
        archive.extend_from_slice(&0_u16.to_le_bytes());
        archive
    }

    struct FakeDownloader {
        bodies: BTreeMap<String, Vec<u8>>,
    }

    impl Downloader for FakeDownloader {
        fn download(&mut self, url: &str) -> Result<Vec<u8>, AssetError> {
            self.bodies
                .get(url)
                .cloned()
                .ok_or_else(|| AssetError::HttpStatus {
                    url: url.to_owned(),
                    status: 404,
                })
        }
    }

    #[test]
    fn pinned_asset_constants_match_expected_hashes_and_ids() {
        assert_eq!(2, PINNED_ADDONS.len());
        assert_eq!("uBlock0@raymondhill.net", PINNED_ADDONS[0].gecko_id);
        assert_eq!(
            "5b74415860456370644bd80f16125e865b0e6c356bb5dfcfb84069967eaa5287",
            PINNED_ADDONS[0].sha256
        );
        assert_eq!("gdpr@cavi.au.dk", PINNED_ADDONS[1].gecko_id);
        assert_eq!(
            "a2119abc329638d6e7af1ab4e5548a348465e02eec11de08dee0af84919923dc",
            PINNED_ADDONS[1].sha256
        );
        assert_eq!(
            "8c9ae542638323caa5ef8c0b4fe1e532bdad80c99203caf87eb7eebb7147a0bc",
            PINNED_PHISHING_LIST.sha256
        );
    }

    #[test]
    fn unpack_zip_handles_stored_and_deflated_entries_and_rejects_traversal() {
        let root = scratch("zip");
        let zip = build_zip(&[
            ("manifest.json", br#"{"name":"demo"}"#, false),
            ("sub/script.js", b"console.log('hello world');", true),
        ]);
        let dest = root.join("unpacked");
        unpack_zip("demo", &zip, &dest).unwrap();
        assert_eq!(
            r#"{"name":"demo"}"#,
            fs::read_to_string(dest.join("manifest.json")).unwrap()
        );
        assert_eq!(
            "console.log('hello world');",
            fs::read_to_string(dest.join("sub/script.js")).unwrap()
        );

        let evil = build_zip(&[("../escape.txt", b"nope", false)]);
        let err = unpack_zip("evil", &evil, &root.join("evil")).unwrap_err();
        assert!(matches!(err, AssetError::Archive { .. }));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn checksum_verification_and_preprovisioned_discovery_work() {
        let root = scratch("discover");
        let payload = b"example.invalid\n";
        let expected = sha256_hex(payload);
        assert!(verify_sha256("test", payload, &expected).is_ok());
        assert!(matches!(
            verify_sha256("test", payload, "0000"),
            Err(AssetError::ChecksumMismatch { .. })
        ));

        let addons = root.join("addons");
        fs::create_dir_all(addons.join("a")).unwrap();
        fs::create_dir_all(addons.join("b")).unwrap();
        fs::write(
            addons.join("a/manifest.json"),
            r#"{"browser_specific_settings":{"gecko":{"id":"a@example.test"}}}"#,
        )
        .unwrap();
        fs::write(
            addons.join("b/manifest.json"),
            r#"{"applications":{"gecko":{"id":"b@example.test"}}}"#,
        )
        .unwrap();

        let found = discover_addons(&addons).unwrap();
        assert_eq!(vec![addons.join("a"), addons.join("b")], found);

        let src_list = root.join("src-phishing.txt");
        fs::write(&src_list, payload).unwrap();
        let mut fake = FakeDownloader {
            bodies: BTreeMap::new(),
        };
        let installed_list =
            provision_phishing_list(&root.join("assets"), Some(&src_list), &mut fake).unwrap();
        assert_eq!(payload.as_slice(), fs::read(&installed_list).unwrap());

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn release_archive_selection_ignores_checksum_files_and_verifies_sha256sums() {
        let root = scratch("release-select");
        let archive_name = "betake-firefox-145.0-aarch64-darwin.tar.gz";
        let archive_path = root.join(archive_name);
        let payload = b"fake firefox tarball payload";
        fs::write(&archive_path, payload).unwrap();
        fs::write(root.join(format!("{archive_name}.sha256")), b"deadbeef").unwrap();
        fs::write(
            root.join("SHA256SUMS"),
            format!("{}  {archive_name}\n", sha256_hex(payload)),
        )
        .unwrap();

        assert_eq!(Some(archive_path.clone()), select_firefox_archive(&root));
        assert!(verify_release_archive_checksum(&root, &archive_path).is_ok());

        fs::write(
            root.join("SHA256SUMS"),
            format!("{} *{archive_name}\n", "0".repeat(64)),
        )
        .unwrap();
        assert!(matches!(
            verify_release_archive_checksum(&root, &archive_path),
            Err(AssetError::ChecksumMismatch { .. })
        ));

        fs::remove_file(root.join("SHA256SUMS")).unwrap();
        assert!(verify_release_archive_checksum(&root, &archive_path).is_ok());

        fs::remove_file(&archive_path).unwrap();
        assert_eq!(None, select_firefox_archive(&root));

        fs::remove_dir_all(&root).unwrap();
    }
}
