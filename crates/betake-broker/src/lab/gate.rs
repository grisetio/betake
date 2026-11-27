use betake_lab_targets::{Host, LabOrigin, Scheme, TargetSet, parse_port, split_authority};
use betake_values::{CanonicalUrl, WebScheme};

fn origin_parts(url: &CanonicalUrl) -> Option<(Scheme, Host, Option<std::num::NonZeroU16>)> {
    let scheme = match url.scheme() {
        WebScheme::Http => Scheme::Http,
        WebScheme::Https => Scheme::Https,
    };
    let rest = url.as_str().split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let (host, port) = split_authority(authority)?;
    let port = match port {
        Some(port) => Some(parse_port(port)?),
        None => None,
    };
    Some((scheme, Host::parse(host).ok()?, port))
}

pub fn admit(targets: &TargetSet, url: &CanonicalUrl) -> Option<LabOrigin> {
    let (scheme, host, port) = origin_parts(url)?;
    targets.admit(scheme, host, port).ok()
}

#[cfg(test)]
mod tests {
    use betake_lab_targets::TargetSet;
    use betake_values::CanonicalUrl;

    use super::admit;

    fn admitted(targets: &TargetSet, url: &str) -> bool {
        admit(targets, &CanonicalUrl::parse(url).unwrap()).is_some()
    }

    #[test]
    fn the_default_targets_admit_loopback_on_any_port_and_nothing_else() {
        let targets = TargetSet::from_configuration(None).unwrap();
        for url in [
            "http://localhost:8000/",
            "http://127.0.0.1/a?b#c",
            "https://[::1]:8443/",
            "http://app.localhost:3000/",
        ] {
            assert!(admitted(&targets, url), "{url}");
        }
        for url in [
            "http://example.com/",
            "https://192.168.1.1/",
            "http://localhost.example.com/",
        ] {
            assert!(!admitted(&targets, url), "{url}");
        }
    }

    #[test]
    fn listed_targets_replace_loopback() {
        let targets = TargetSet::from_configuration(Some("https://staging.example.com")).unwrap();
        assert!(admitted(&targets, "https://staging.example.com/login"));
        assert!(!admitted(&targets, "http://staging.example.com/"));
        assert!(!admitted(&targets, "http://localhost:8000/"));
    }

    #[test]
    fn a_narrowed_loopback_port_refuses_the_others() {
        let targets = TargetSet::from_configuration(Some("http://localhost:8000")).unwrap();
        assert!(admitted(&targets, "http://localhost:8000/"));
        assert!(!admitted(&targets, "http://localhost:8001/"));
    }
}
