use std::sync::OnceLock;

use betake_adapter_protocol::types::{LaunchFailed, LaunchFailureCause};
use betake_cdp::protocol::browser::Version;
use serde::Deserialize;

const PIN_JSON: &str = include_str!("../../../engine/chrome/pin.json");

pub const EMPTY_IDENTITY_DIGEST: &str = "e3b0c44298fc1c14";

#[derive(Deserialize)]
struct PinFile {
    version: String,
}

fn parsed_pin() -> Result<&'static str, &'static str> {
    static PIN: OnceLock<Result<String, String>> = OnceLock::new();
    match PIN.get_or_init(|| {
        let parsed: PinFile = serde_json::from_str(PIN_JSON).map_err(|error| error.to_string())?;
        if parsed.version.is_empty() {
            return Err("engine/chrome/pin.json has an empty version".to_owned());
        }
        Ok(parsed.version)
    }) {
        Ok(version) => Ok(version.as_str()),
        Err(detail) => Err(detail.as_str()),
    }
}

pub fn pinned_version() -> &'static str {
    parsed_pin().unwrap_or("")
}

pub fn verify_version(version: &Version) -> Result<&'static str, LaunchFailed> {
    let expected = parsed_pin().map_err(|detail| LaunchFailed {
        cause: LaunchFailureCause::Unclassified,
        detail: format!("could not read Chrome pin: {detail}"),
    })?;
    let expected_product = format!("Chrome/{expected}");
    if version.product == expected_product {
        Ok(expected)
    } else {
        Err(LaunchFailed {
            cause: LaunchFailureCause::BrowserVersionMismatch,
            detail: format!("expected {expected_product}, got {}", version.product),
        })
    }
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::types::LaunchFailureCause;
    use betake_cdp::protocol::browser::Version;

    use super::{PIN_JSON, pinned_version, verify_version};

    fn version(product: &str) -> Version {
        Version {
            protocol_version: "1.3".to_owned(),
            product: product.to_owned(),
            revision: String::new(),
            user_agent: String::new(),
            js_version: String::new(),
        }
    }

    #[test]
    fn the_pinned_version_matches_engine_chrome_pin_json() {
        let json: serde_json::Value = serde_json::from_str(PIN_JSON).unwrap();
        let expected = json["version"].as_str().unwrap();
        assert!(!expected.is_empty());
        assert_eq!(pinned_version(), expected);
    }

    #[test]
    fn verify_version_accepts_only_the_pinned_chrome_product() {
        let expected = pinned_version();
        assert_eq!(
            verify_version(&version(&format!("Chrome/{expected}"))),
            Ok(expected)
        );
        for wrong in [
            "Chrome/1.0.0.0",
            &format!("HeadlessChrome/{expected}"),
            &format!("Chromium/{expected}"),
            "Fake/1",
            "",
        ] {
            let error = verify_version(&version(wrong)).unwrap_err();
            assert_eq!(error.cause, LaunchFailureCause::BrowserVersionMismatch);
            assert!(error.detail.contains(expected), "{error:?}");
            assert!(error.detail.contains(wrong), "{error:?}");
        }
    }
}
