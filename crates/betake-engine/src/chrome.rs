use std::io::Read as _;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::files::{IoError, read_text, write};
use crate::firefox::patchset::hex;
use crate::http::{self, HttpError, Transport};
use crate::json::{Json, dumps_indented};
use crate::text::{PYTHON_SPACE, compiled, repr_value};

pub const PIN: &str = "engine/chrome/pin.json";
pub const LAST_KNOWN_GOOD_URL: &str = "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json";
const CHANNEL: &str = "Stable";
pub const PLATFORMS: [&str; 3] = ["linux-arm64", "linux64", "mac-arm64"];
const CHUNK_BYTES: usize = 1 << 20;

static VERSION: LazyLock<Regex> = LazyLock::new(|| compiled(r"^\d+(?:\.\d+){3}$"));
static ARCHIVE_URL: LazyLock<Regex> = LazyLock::new(|| {
    compiled(&format!(
        r"^https://[^{PYTHON_SPACE}/]+/[^{PYTHON_SPACE}]+\.zip$"
    ))
});
static SHA256: LazyLock<Regex> = LazyLock::new(|| compiled(r"^[0-9a-f]{64}$"));

#[derive(Debug, thiserror::Error)]
pub enum ListingError {
    #[error("the last known good list has no {CHANNEL} chrome downloads")]
    NoDownloads,
    #[error("the last known good list names {CHANNEL} version {0}")]
    Version(String),
    #[error("{CHANNEL} {version} publishes no chrome archive for {missing}")]
    MissingPlatforms { version: String, missing: String },
    #[error("{CHANNEL} {version} names {url} as the {platform} archive")]
    ArchiveUrl {
        version: String,
        url: String,
        platform: &'static str,
    },
    #[error("the last known good list is not JSON: {0}")]
    NotJson(String),
    #[error("{0}")]
    Http(#[from] HttpError),
    #[error("{0}")]
    Io(#[from] IoError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub urls: Vec<(&'static str, String)>,
}

impl Release {
    fn url(&self, platform: &str) -> &str {
        self.urls
            .iter()
            .find(|(name, _)| *name == platform)
            .map_or("", |(_, url)| url.as_str())
    }
}

fn published_archives(listing: &Value) -> Option<(&Value, Vec<(&Value, &Value)>)> {
    let channel = listing.get("channels")?.get(CHANNEL)?;
    let version = channel.get("version")?;
    let entries = channel.get("downloads")?.get("chrome")?.as_array()?;
    let mut published = Vec::new();
    for entry in entries {
        let platform = entry.get("platform")?;
        if platform.is_array() || platform.is_object() {
            return None;
        }
        published.push((platform, entry.get("url")?));
    }
    Some((version, published))
}

pub fn stable_release(listing: &Value) -> Result<Release, ListingError> {
    let (version, published) = published_archives(listing).ok_or(ListingError::NoDownloads)?;
    let version = version
        .as_str()
        .filter(|version| VERSION.is_match(version))
        .ok_or_else(|| ListingError::Version(repr_value(version)))?
        .to_owned();
    let url_of = |platform: &str| {
        published
            .iter()
            .rev()
            .find(|(name, _)| name.as_str() == Some(platform))
            .map(|(_, url)| *url)
    };
    let missing: Vec<&str> = PLATFORMS
        .into_iter()
        .filter(|platform| url_of(platform).is_none())
        .collect();
    if !missing.is_empty() {
        return Err(ListingError::MissingPlatforms {
            version,
            missing: missing.join(", "),
        });
    }
    let mut urls = Vec::new();
    for platform in PLATFORMS {
        let url = url_of(platform).unwrap_or(&Value::Null);
        match url.as_str().filter(|url| ARCHIVE_URL.is_match(url)) {
            Some(url) => urls.push((platform, url.to_owned())),
            None => {
                return Err(ListingError::ArchiveUrl {
                    version,
                    url: repr_value(url),
                    platform,
                });
            }
        }
    }
    Ok(Release { version, urls })
}

pub fn pin_text(release: &Release, digests: &[(&str, String)]) -> String {
    let digest = |platform: &str| {
        digests
            .iter()
            .find(|(name, _)| *name == platform)
            .map_or("", |(_, digest)| digest.as_str())
    };
    let archives = PLATFORMS
        .into_iter()
        .map(|platform| {
            (
                platform,
                Json::Object(vec![
                    ("url", Json::text(release.url(platform))),
                    ("sha256", Json::text(digest(platform))),
                ]),
            )
        })
        .collect();
    dumps_indented(&Json::Object(vec![
        ("version", Json::text(&release.version)),
        ("archives", Json::Object(archives)),
    ])) + "\n"
}

pub fn pinned_digests(
    pin: &Path,
    release: &Release,
) -> Result<Option<Vec<(&'static str, String)>>, ListingError> {
    let text = match read_text(pin) {
        Ok(text) => text,
        Err(error) if error.is_not_found() => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let Ok(pinned) = serde_json::from_str::<Value>(&text) else {
        return Ok(None);
    };
    Ok(digests_of(&pinned, release))
}

fn digests_of(pinned: &Value, release: &Release) -> Option<Vec<(&'static str, String)>> {
    let archives = pinned.get("archives")?.as_object()?;
    if pinned.get("version")?.as_str() != Some(release.version.as_str())
        || archives.len() != PLATFORMS.len()
        || !PLATFORMS
            .iter()
            .all(|platform| archives.contains_key(*platform))
    {
        return None;
    }
    let mut digests = Vec::new();
    for platform in PLATFORMS {
        let entry = archives.get(platform)?;
        let digest = entry.get("sha256")?;
        let url = entry.get("url")?;
        if url.as_str() != Some(release.url(platform)) {
            return None;
        }
        let digest = digest.as_str().filter(|digest| SHA256.is_match(digest))?;
        digests.push((platform, digest.to_owned()));
    }
    Some(digests)
}

pub fn update(
    pin: &Path,
    listing: &Value,
    digest: &mut dyn FnMut(&str) -> Result<String, ListingError>,
) -> Result<(Release, bool), ListingError> {
    let release = stable_release(listing)?;
    if pinned_digests(pin, &release)?.is_some() {
        return Ok((release, false));
    }
    let mut digests = Vec::new();
    for (platform, url) in &release.urls {
        digests.push((*platform, digest(url)?));
    }
    write(pin, pin_text(&release, &digests).as_bytes())?;
    Ok((release, true))
}

pub fn fetch_listing(transport: &mut dyn Transport) -> Result<Value, ListingError> {
    let bytes = http::open(transport, LAST_KNOWN_GOOD_URL)?.bytes()?;
    serde_json::from_slice(&bytes).map_err(|error| ListingError::NotJson(error.to_string()))
}

pub fn archive_digest(transport: &mut dyn Transport, url: &str) -> Result<String, ListingError> {
    let mut body = http::open(transport, url)?.ok()?;
    let mut digest = Sha256::new();
    let mut chunk = vec![0_u8; CHUNK_BYTES];
    loop {
        let read = body.read(&mut chunk).map_err(|error| HttpError::Read {
            url: url.to_owned(),
            error,
        })?;
        let Some(bytes) = chunk.get(..read).filter(|bytes| !bytes.is_empty()) else {
            break;
        };
        digest.update(bytes);
    }
    Ok(hex(&digest.finalize()))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{
        LAST_KNOWN_GOOD_URL, ListingError, archive_digest, fetch_listing, pin_text, stable_release,
        update,
    };
    use crate::http::fake::Served;
    use crate::repository;
    use crate::scratch::Scratch;

    const ARCHIVE: &str = "https://storage.googleapis.com/chrome-for-testing-public/158.0.8127.88/mac-arm64/chrome-mac-arm64.zip";

    fn archive(version: &str, platform: &str) -> Value {
        json!({
            "platform": platform,
            "url": format!("https://storage.googleapis.com/chrome-for-testing-public/{version}/{platform}/chrome-{platform}.zip"),
        })
    }

    fn listing(version: &str, platforms: &[&str]) -> Value {
        json!({
            "timestamp": "2026-11-25T18:14:22.025Z",
            "channels": {
                "Stable": {
                    "channel": "Stable",
                    "version": version,
                    "revision": "1727472",
                    "downloads": {
                        "chrome": platforms.iter().map(|platform| archive(version, platform)).collect::<Vec<_>>(),
                        "chromedriver": [archive(version, "mac-x64")],
                    },
                },
                "Beta": {
                    "channel": "Beta",
                    "version": "159.0.8154.33",
                    "revision": "1739869",
                    "downloads": {"chrome": [archive("159.0.8154.33", "linux-arm64")]},
                },
            },
        })
    }

    fn digests(linux_arm64: &str, linux64: &str, mac: &str) -> Vec<(&'static str, String)> {
        vec![
            ("linux-arm64", linux_arm64.repeat(64)),
            ("linux64", linux64.repeat(64)),
            ("mac-arm64", mac.repeat(64)),
        ]
    }

    fn by_platform(url: &str) -> Result<String, ListingError> {
        Ok(if url.contains("linux-arm64") {
            "a"
        } else if url.contains("linux64") {
            "b"
        } else {
            "c"
        }
        .repeat(64))
    }

    #[test]
    fn the_tracked_pin_is_what_the_update_writes_for_its_version() {
        let text = std::fs::read_to_string(repository::for_tests().join(super::PIN)).unwrap();
        let pin: Value = serde_json::from_str(&text).unwrap();
        let release = stable_release(&listing(
            pin["version"].as_str().unwrap(),
            &["linux-arm64", "linux64", "mac-arm64", "win64"],
        ))
        .unwrap();
        let pinned: Vec<(&str, String)> = super::PLATFORMS
            .into_iter()
            .map(|platform| {
                (
                    platform,
                    pin["archives"][platform]["sha256"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                )
            })
            .collect();

        assert_eq!(text, pin_text(&release, &pinned));
        let sha256 = crate::text::compiled(r"\A[0-9a-f]{64}\z");
        for (_, digest) in pinned {
            assert!(sha256.is_match(&digest));
        }
    }

    #[test]
    fn the_chrome_adapter_pin_matches_engine_chrome_pin() {
        let root = repository::for_tests();

        assert_eq!(
            std::fs::read_to_string(root.join("crates/betake-chrome-adapter/pin.json")).unwrap(),
            std::fs::read_to_string(root.join(super::PIN)).unwrap()
        );
    }

    #[test]
    fn stable_names_the_chrome_archive_of_each_pinned_platform() {
        let release = stable_release(&listing(
            "158.0.8127.88",
            &["linux64", "linux-arm64", "mac-arm64", "mac-x64"],
        ))
        .unwrap();

        assert_eq!("158.0.8127.88", release.version);
        assert_eq!(
            vec![
                ("linux-arm64", "https://storage.googleapis.com/chrome-for-testing-public/158.0.8127.88/linux-arm64/chrome-linux-arm64.zip".to_owned()),
                ("linux64", "https://storage.googleapis.com/chrome-for-testing-public/158.0.8127.88/linux64/chrome-linux64.zip".to_owned()),
                ("mac-arm64", "https://storage.googleapis.com/chrome-for-testing-public/158.0.8127.88/mac-arm64/chrome-mac-arm64.zip".to_owned()),
            ],
            release.urls
        );
    }

    #[test]
    fn a_stable_version_without_a_pinned_linux_archive_is_refused() {
        for (available, missing) in [
            (&["linux64", "mac-arm64", "mac-x64"][..], "linux-arm64"),
            (&["linux-arm64", "mac-arm64", "mac-x64"][..], "linux64"),
        ] {
            let error = stable_release(&listing("149.0.7827.55", available)).unwrap_err();
            assert_eq!(
                format!("Stable 149.0.7827.55 publishes no chrome archive for {missing}"),
                error.to_string()
            );
        }
    }

    #[test]
    fn a_listing_without_stable_or_with_an_odd_version_or_url_is_refused() {
        let mut odd_url = listing("158.0.8127.88", &["linux-arm64", "linux64", "mac-arm64"]);
        odd_url["channels"]["Stable"]["downloads"]["chrome"][0]["url"] =
            json!("http://example.test/chrome.zip");
        let cases = [
            (
                "the last known good list has no Stable chrome downloads",
                json!({"channels": {}}),
            ),
            (
                "the last known good list names Stable version '158'",
                listing("158", &["linux-arm64", "linux64", "mac-arm64"]),
            ),
            (
                "Stable 158.0.8127.88 names 'http://example.test/chrome.zip' as the linux-arm64 archive",
                odd_url,
            ),
        ];
        for (message, case) in cases {
            assert_eq!(message, stable_release(&case).unwrap_err().to_string());
        }
    }

    #[test]
    fn a_new_stable_version_rewrites_the_pin_with_each_archive_digest() {
        let scratch = Scratch::new("betake-engine-test-").unwrap();
        let pin = scratch.path().join("pin.json");
        std::fs::write(&pin, "{\"version\": \"157.0.8100.1\", \"archives\": {}}\n").unwrap();
        let mut fetched = Vec::new();

        let (release, changed) = update(
            &pin,
            &listing("158.0.8127.88", &["linux-arm64", "linux64", "mac-arm64"]),
            &mut |url| {
                fetched.push(url.to_owned());
                by_platform(url)
            },
        )
        .unwrap();

        assert!(changed);
        let mut urls: Vec<String> = release.urls.iter().map(|(_, url)| url.clone()).collect();
        urls.sort();
        fetched.sort();
        assert_eq!(urls, fetched);
        assert_eq!(
            json!({
                "version": "158.0.8127.88",
                "archives": {
                    "linux-arm64": {"url": release.url("linux-arm64"), "sha256": "a".repeat(64)},
                    "linux64": {"url": release.url("linux64"), "sha256": "b".repeat(64)},
                    "mac-arm64": {"url": release.url("mac-arm64"), "sha256": "c".repeat(64)},
                },
            }),
            serde_json::from_str::<Value>(&std::fs::read_to_string(&pin).unwrap()).unwrap()
        );
    }

    #[test]
    fn a_valid_pin_of_the_stable_version_keeps_its_digests_without_a_download() {
        let stable = listing("158.0.8127.88", &["linux-arm64", "linux64", "mac-arm64"]);
        let release = stable_release(&stable).unwrap();
        let scratch = Scratch::new("betake-engine-test-").unwrap();
        let pin = scratch.path().join("pin.json");
        let before = pin_text(&release, &digests("d", "e", "f"));
        std::fs::write(&pin, &before).unwrap();

        let (_, changed) = update(&pin, &stable, &mut |url| panic!("downloaded {url}")).unwrap();

        assert!(!changed);
        assert_eq!(before, std::fs::read_to_string(&pin).unwrap());
    }

    #[test]
    fn an_invalid_pin_of_the_stable_version_is_downloaded_again() {
        let stable = listing("158.0.8127.88", &["linux-arm64", "linux64", "mac-arm64"]);
        let release = stable_release(&stable).unwrap();
        let valid: Value =
            serde_json::from_str(&pin_text(&release, &digests("d", "e", "f"))).unwrap();
        let edited = |edit: &dyn Fn(&mut Value)| {
            let mut pinned = valid.clone();
            edit(&mut pinned);
            pinned
        };
        let cases = [
            (
                "no linux-arm64 archive",
                edited(&|pin| {
                    pin["archives"]
                        .as_object_mut()
                        .unwrap()
                        .remove("linux-arm64");
                }),
            ),
            (
                "no linux64 archive",
                edited(&|pin| {
                    pin["archives"].as_object_mut().unwrap().remove("linux64");
                }),
            ),
            (
                "a mac-arm64 digest that is not SHA-256",
                edited(&|pin| {
                    pin["archives"]["mac-arm64"]["sha256"] = json!("first");
                }),
            ),
            (
                "another linux-arm64 url",
                edited(&|pin| {
                    pin["archives"]["linux-arm64"]["url"] =
                        json!("https://example.test/chrome.zip");
                }),
            ),
            (
                "an archive for another platform",
                edited(&|pin| {
                    pin["archives"]["win64"] = pin["archives"]["mac-arm64"].clone();
                }),
            ),
            (
                "a mac-arm64 archive without its url",
                edited(&|pin| {
                    pin["archives"]["mac-arm64"]
                        .as_object_mut()
                        .unwrap()
                        .remove("url");
                }),
            ),
            (
                "archives that are a list",
                json!({"version": "158.0.8127.88", "archives": ["linux-arm64", "linux64", "mac-arm64"]}),
            ),
        ];
        for (name, pinned) in cases {
            let scratch = Scratch::new("betake-engine-test-").unwrap();
            let pin = scratch.path().join("pin.json");
            std::fs::write(&pin, pinned.to_string() + "\n").unwrap();

            let (_, changed) = update(&pin, &stable, &mut by_platform).unwrap();

            assert!(changed, "{name}");
            assert_eq!(
                pin_text(&release, &digests("a", "b", "c")),
                std::fs::read_to_string(&pin).unwrap(),
                "{name}"
            );
        }
    }

    #[test]
    fn an_https_redirect_is_followed_to_the_bytes_it_hashes() {
        let moved = "https://mirror.example.test/chrome-mac-arm64.zip";
        let mut served = Served::default();
        served
            .redirects
            .insert(ARCHIVE.to_owned(), moved.to_owned());
        served.bodies.insert(moved.to_owned(), b"archive".to_vec());

        let digest = archive_digest(&mut served, ARCHIVE).unwrap();

        assert_eq!(
            crate::firefox::patchset::hex(&<sha2::Sha256 as sha2::Digest>::digest(b"archive")),
            digest
        );
    }

    #[test]
    fn a_redirect_that_leaves_https_is_refused() {
        for insecure in [
            "http://mirror.example.test/chrome.zip",
            "ftp://mirror.example.test/chrome.zip",
        ] {
            for url in [ARCHIVE, LAST_KNOWN_GOOD_URL] {
                let mut served = Served::default();
                served.redirects.insert(url.to_owned(), insecure.to_owned());
                served
                    .bodies
                    .insert(insecure.to_owned(), b"{\"channels\": {}}".to_vec());

                let error = if url == ARCHIVE {
                    archive_digest(&mut served, url).unwrap_err()
                } else {
                    fetch_listing(&mut served).unwrap_err()
                };

                assert_eq!(
                    format!("{url} redirects to {insecure}, which is not HTTPS"),
                    error.to_string()
                );
                assert_eq!(vec![url.to_owned()], served.requested);
            }
        }
    }
}
