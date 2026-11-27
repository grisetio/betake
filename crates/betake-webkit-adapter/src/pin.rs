use std::io;
use std::path::Path;
use std::sync::OnceLock;

use betake_adapter_protocol::types::{LaunchFailed, LaunchFailureCause};
use betake_webkit::{PIN_JSON, ProtocolDrift, check_protocol_file};
use serde::Deserialize;

pub const EMPTY_IDENTITY_DIGEST: &str = "e3b0c44298fc1c14";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PinFile {
    revision: String,
    browser_version: String,
}

struct ParsedPin {
    revision: String,
    browser_version: String,
    version: String,
}

fn parsed_pin() -> Result<&'static ParsedPin, &'static str> {
    static PIN: OnceLock<Result<ParsedPin, String>> = OnceLock::new();
    match PIN.get_or_init(|| {
        let parsed: PinFile = serde_json::from_str(PIN_JSON).map_err(|error| error.to_string())?;
        if parsed.revision.is_empty() || !parsed.revision.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err("betake-webkit pin.json has an invalid revision".to_owned());
        }
        if parsed.browser_version.is_empty() {
            return Err("betake-webkit pin.json has an empty browserVersion".to_owned());
        }
        let version = format!("{}-r{}", parsed.browser_version, parsed.revision);
        Ok(ParsedPin {
            revision: parsed.revision,
            browser_version: parsed.browser_version,
            version,
        })
    }) {
        Ok(pin) => Ok(pin),
        Err(detail) => Err(detail.as_str()),
    }
}

pub fn pinned_revision() -> &'static str {
    parsed_pin().map_or("", |pin| pin.revision.as_str())
}

pub fn pinned_browser_version() -> &'static str {
    parsed_pin().map_or("", |pin| pin.browser_version.as_str())
}

pub fn pinned_version() -> &'static str {
    parsed_pin().map_or("", |pin| pin.version.as_str())
}

pub fn verify_protocol_file(path: &Path) -> Result<&'static str, LaunchFailed> {
    let version = parsed_pin()
        .map_err(|detail| LaunchFailed {
            cause: LaunchFailureCause::Unclassified,
            detail: format!("could not read WebKit pin: {detail}"),
        })?
        .version
        .as_str();
    match check_protocol_file(path) {
        Ok(()) => Ok(version),
        Err(drift @ ProtocolDrift::Mismatch { .. }) => Err(LaunchFailed {
            cause: LaunchFailureCause::BrowserVersionMismatch,
            detail: drift.to_string(),
        }),
        Err(drift @ ProtocolDrift::Read { kind, .. }) => Err(LaunchFailed {
            cause: if kind == io::ErrorKind::NotFound {
                LaunchFailureCause::FileMissing
            } else if kind == io::ErrorKind::PermissionDenied {
                LaunchFailureCause::PermissionDenied
            } else {
                LaunchFailureCause::OsError
            },
            detail: drift.to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::types::LaunchFailureCause;
    use betake_webkit::{PIN_JSON, PINNED_PROTOCOL_JSON};

    use super::{pinned_browser_version, pinned_revision, pinned_version, verify_protocol_file};

    #[test]
    fn the_pinned_version_matches_webkit_pin_json() {
        let json: serde_json::Value = serde_json::from_str(PIN_JSON).unwrap();
        let revision = json["revision"].as_str().unwrap();
        let browser_version = json["browserVersion"].as_str().unwrap();
        assert!(!revision.is_empty());
        assert!(!browser_version.is_empty());
        assert_eq!(pinned_revision(), revision);
        assert_eq!(pinned_browser_version(), browser_version);
        assert_eq!(pinned_version(), format!("{browser_version}-r{revision}"));
    }

    #[test]
    fn verify_protocol_file_accepts_the_pinned_protocol_and_refuses_drift() {
        let dir =
            std::env::temp_dir().join(format!("betake-webkit-pin-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("protocol.json");
        std::fs::write(&path, PINNED_PROTOCOL_JSON).unwrap();
        assert_eq!(verify_protocol_file(&path), Ok(pinned_version()));

        std::fs::write(&path, b"[]").unwrap();
        let mismatch = verify_protocol_file(&path).unwrap_err();
        assert_eq!(mismatch.cause, LaunchFailureCause::BrowserVersionMismatch);

        let missing = dir.join("absent.json");
        let err = verify_protocol_file(&missing).unwrap_err();
        assert_eq!(err.cause, LaunchFailureCause::FileMissing);
        drop(std::fs::remove_dir_all(&dir));
    }
}
