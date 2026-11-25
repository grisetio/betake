use std::net::{IpAddr, Ipv4Addr};
use std::num::NonZeroU16;

use betake_lab_targets::{Host, Route, Scheme, TargetSet, parse_port, split_authority};

fn address(text: &str) -> Option<(Scheme, Host, Option<NonZeroU16>)> {
    let (scheme, authority) = text.split_once("://")?;
    let scheme = match scheme {
        "http" => Scheme::Http,
        "https" => Scheme::Https,
        "ws" => Scheme::Ws,
        "wss" => Scheme::Wss,
        _ => return None,
    };
    let (host, port) = split_authority(authority)?;
    let port = match port {
        Some(port) => Some(parse_port(port)?),
        None => None,
    };
    Some((scheme, Host::parse(host).ok()?, port))
}

fn port(number: u16) -> NonZeroU16 {
    NonZeroU16::new(number).unwrap_or(NonZeroU16::MAX)
}

fn admits(configuration: Option<&str>, text: &str) -> Option<bool> {
    let targets = TargetSet::from_configuration(configuration).ok()?;
    let (scheme, host, port) = address(text)?;
    Some(targets.admit(scheme, host, port).is_ok())
}

fn assert_decisions(configuration: Option<&str>, admitted: &[&str], refused: &[&str]) {
    for text in admitted {
        assert_eq!(
            Some(true),
            admits(configuration, text),
            "{configuration:?} {text}"
        );
    }
    for text in refused {
        assert_eq!(
            Some(false),
            admits(configuration, text),
            "{configuration:?} {text}"
        );
    }
}

#[test]
fn each_entry_form_admits_its_origins_and_no_other() {
    assert_decisions(
        Some("https://staging.example.com"),
        &[
            "https://staging.example.com",
            "https://staging.example.com:443",
            "https://STAGING.example.com",
        ],
        &[
            "https://staging.example.com:8443",
            "http://staging.example.com",
            "http://staging.example.com:443",
            "https://www.staging.example.com",
            "https://example.com",
            "https://staging.example.com.",
            "https://staging.example.com.evil.test",
        ],
    );
    assert_decisions(
        Some("http://dev.test"),
        &["http://dev.test", "http://dev.test:80"],
        &["http://dev.test:443", "https://dev.test"],
    );
    assert_decisions(
        Some("http://dev.test:8080"),
        &["http://dev.test:8080"],
        &["http://dev.test", "http://dev.test:8081"],
    );
    assert_decisions(
        Some("https://dev.test:*"),
        &[
            "https://dev.test",
            "https://dev.test:9",
            "https://dev.test:65535",
        ],
        &["http://dev.test:9", "https://a.dev.test"],
    );
    assert_decisions(
        Some("http://10.0.0.5:3000"),
        &["http://10.0.0.5:3000"],
        &["http://10.0.0.6:3000", "http://10.0.0.5"],
    );
    assert_decisions(
        Some("https://[fd00::1]"),
        &["https://[fd00::1]", "https://[FD00::1]:443"],
        &["https://[fd00::2]", "http://[fd00::1]"],
    );
}

#[test]
fn a_wildcard_admits_every_subdomain_and_not_the_bare_host() {
    assert_decisions(
        Some("https://*.example.com"),
        &["https://a.example.com", "https://a.b.example.com"],
        &[
            "https://example.com",
            "https://notexample.com",
            "https://a.example.com:8443",
            "http://a.example.com",
            "https://a.example.com.evil.test",
            "https://example.com.evil.test",
        ],
    );
    assert_decisions(
        Some("http://*.dev.test:*"),
        &["http://a.dev.test:3000"],
        &["http://dev.test:3000"],
    );
}

#[test]
fn http_admits_ws_and_https_admits_wss() {
    assert_decisions(
        Some("http://dev.test:8080,https://staging.example.com"),
        &["ws://dev.test:8080", "wss://staging.example.com"],
        &[
            "wss://dev.test:8080",
            "ws://dev.test",
            "ws://staging.example.com",
            "ws://staging.example.com:443",
        ],
    );
}

#[test]
fn without_configuration_the_targets_are_loopback_on_any_port() {
    for configuration in [None, Some("")] {
        assert_eq!(
            Some("loopback".to_owned()),
            TargetSet::from_configuration(configuration)
                .ok()
                .map(|targets| targets.to_string())
        );
        assert_decisions(
            configuration,
            &[
                "http://localhost",
                "https://localhost:8443",
                "ws://localhost:3000",
                "wss://app.localhost",
                "http://my_app.deep.localhost:5173",
                "http://127.0.0.1:8000",
                "http://127.255.0.9",
                "https://[::1]:9443",
            ],
            &[
                "http://localhost.example.com",
                "http://notlocalhost",
                "http://localhost.",
                "http://128.0.0.1",
                "http://10.0.0.1",
                "http://192.168.1.1",
                "http://0.0.0.0",
                "http://[::2]",
                "http://[::ffff:7f00:1]",
                "https://example.com",
            ],
        );
    }
}

#[test]
fn a_configuration_replaces_loopback() {
    assert_decisions(
        Some("https://staging.example.com"),
        &["https://staging.example.com"],
        &["http://localhost", "http://127.0.0.1:3000"],
    );
    assert_decisions(
        Some("loopback, https://staging.example.com"),
        &["https://staging.example.com", "http://localhost:3000"],
        &["https://example.com"],
    );
    assert_decisions(
        Some("http://127.0.0.1:3000"),
        &["http://127.0.0.1:3000"],
        &["http://127.0.0.1:3001", "http://localhost:3000"],
    );
}

#[test]
fn a_malformed_entry_is_refused_with_one_line_naming_it() {
    let any_form = "write loopback, or an origin such as https://example.com, \
        https://example.com:8443, https://example.com:* or https://*.example.com";
    let origin_only = "write only the scheme, host and port, without a path, query, \
        fragment or user name";
    let wildcard = "write a wildcard only as *. before a domain name, such as \
        https://*.example.com";
    let port = "write the port as a plain number from 1 to 65535, or * for any port";
    let numeric = "write an IPv4 address as four decimal numbers without leading zeros, \
        such as 127.0.0.1";
    let ipv6 = "write an IPv6 address in its shortest lowercase form without a zone or \
        dotted part, such as [::1]";
    let cases = [
        ("loopback,", "", "remove the empty entry between commas"),
        (" ", "", "remove the empty entry between commas"),
        ("example.com", "example.com", any_form),
        ("Loopback", "Loopback", any_form),
        ("loopback:3000", "loopback:3000", any_form),
        (
            "ws://dev.test",
            "ws://dev.test",
            "write http or https; http also admits ws, and https wss",
        ),
        (
            "file:///srv",
            "file:///srv",
            "write http or https; http also admits ws, and https wss",
        ),
        ("https://example.com/", "https://example.com/", origin_only),
        (
            "https://user@example.com",
            "https://user@example.com",
            origin_only,
        ),
        (
            "https://example.com?x",
            "https://example.com?x",
            origin_only,
        ),
        ("https://*", "https://*", wildcard),
        ("https://*example.com", "https://*example.com", wildcard),
        (
            "https://a.*.example.com",
            "https://a.*.example.com",
            wildcard,
        ),
        (
            "https://*.*.example.com",
            "https://*.*.example.com",
            wildcard,
        ),
        ("https://*.127.0.0.1", "https://*.127.0.0.1", wildcard),
        ("https://*.[::1]", "https://*.[::1]", wildcard),
        ("https://example.com:0", "https://example.com:0", port),
        (
            "https://example.com:65536",
            "https://example.com:65536",
            port,
        ),
        ("https://example.com:", "https://example.com:", port),
        ("https://example.com:08", "https://example.com:08", port),
        ("https://example.com:+8", "https://example.com:+8", port),
        ("http://127.1", "http://127.1", numeric),
        ("http://0x7f.0.0.1", "http://0x7f.0.0.1", numeric),
        ("http://2130706433", "http://2130706433", numeric),
        ("http://127.0.0.01", "http://127.0.0.01", numeric),
        ("http://[0:0:0:0:0:0:0:1]", "http://[0:0:0:0:0:0:0:1]", ipv6),
        (
            "http://[::ffff:127.0.0.1]",
            "http://[::ffff:127.0.0.1]",
            ipv6,
        ),
        ("http://[::1", "http://[::1", ipv6),
        ("http://[::1]8080", "http://[::1]8080", ipv6),
        ("https://", "https://", "write a host after the scheme"),
        (
            "https://exa mple.com",
            "https://exa mple.com",
            "write the host with only letters, digits, hyphens, underscores and dots, \
             without percent-escapes",
        ),
        (
            "https://b\u{fc}cher.example",
            "https://b\u{fc}cher.example",
            "write the host in ASCII, with xn-- labels for a non-ASCII name as the \
             browser's address bar shows it",
        ),
        (
            "https://a..example.com",
            "https://a..example.com",
            "write the host without empty parts such as a leading dot or two dots in a row",
        ),
        (
            "loopback,https://ok.test,https://bad.test/path",
            "https://bad.test/path",
            origin_only,
        ),
    ];
    for (configuration, entry, advice) in cases {
        let refusal = TargetSet::from_configuration(Some(configuration)).unwrap_err();
        assert_eq!(entry, refusal.entry(), "{configuration:?}");
        assert_eq!(
            format!("lab target {entry:?}: {advice}"),
            refusal.to_string()
        );
        assert!(!refusal.to_string().contains('\n'));
    }
    let hostile = TargetSet::from_configuration(Some("https://a\nb")).unwrap_err();
    assert!(!hostile.to_string().contains('\n'));
}

#[test]
fn entries_print_in_one_canonical_form_that_parses_to_the_same_set() {
    let targets = TargetSet::from_configuration(Some(
        " HTTP://Dev.Test:80 , https://*.Example.com:443,https://a.test:*,http://[FD00::1]:8080,loopback",
    ))
    .unwrap();
    let entries: Vec<String> = targets.entries().collect();
    assert_eq!(
        [
            "http://dev.test",
            "https://*.example.com",
            "https://a.test:*",
            "http://[fd00::1]:8080",
            "loopback"
        ],
        entries.as_slice()
    );
    assert_eq!(
        Ok(&targets),
        TargetSet::from_entries(entries.iter().map(String::as_str)).as_ref()
    );
    assert_eq!(
        Ok(&targets),
        TargetSet::from_configuration(Some(&targets.to_string())).as_ref()
    );
}

#[test]
fn a_tunnel_is_admitted_by_host_and_port_whatever_it_carries() {
    let targets =
        TargetSet::from_configuration(Some("https://staging.example.com,http://dev.test:8080"))
            .unwrap();
    let tunnel =
        |host: &str, number| targets.admit_tunnel(Host::parse(host).unwrap(), port(number));
    assert!(tunnel("staging.example.com", 443).is_ok());
    assert!(tunnel("dev.test", 8080).is_ok());
    let refused = tunnel("staging.example.com", 80).unwrap_err();
    assert_eq!("staging.example.com", refused.host().to_string());
    assert_eq!(80, refused.port().get());
    assert_eq!(
        "staging.example.com:80 is not a lab target",
        refused.to_string()
    );
    assert!(tunnel("dev.test", 443).is_err());
    assert!(tunnel("localhost", 8080).is_err());
}

#[test]
fn an_origin_is_admitted_with_its_scheme_and_a_tunnel_without_one() {
    let targets = TargetSet::from_configuration(Some("http://dev.test:8443,loopback")).unwrap();
    let host = || Host::parse("dev.test").unwrap();
    assert!(targets.admit_tunnel(host(), port(8443)).is_ok());
    assert!(
        targets
            .admit(Scheme::Https, host(), Some(port(8443)))
            .is_err()
    );
    let origin = targets.admit(Scheme::Ws, host(), Some(port(8443))).unwrap();
    assert_eq!(
        (Scheme::Ws, "dev.test".to_owned(), 8443),
        (
            origin.scheme(),
            origin.host().to_string(),
            origin.port().get()
        )
    );
    let secure = targets
        .admit(Scheme::Wss, Host::parse("localhost").unwrap(), None)
        .unwrap();
    assert_eq!((Scheme::Wss, 443), (secure.scheme(), secure.port().get()));
    for text in ["0", "00", "65536", ""] {
        assert_eq!(None, parse_port(text), "{text}");
    }
    assert_eq!(Some(port(65535)), parse_port("65535"));
}

#[test]
fn an_admitted_target_says_how_to_reach_it_without_a_lookup_for_loopback() {
    let targets = TargetSet::from_configuration(Some("loopback,http://dev.test:*")).unwrap();
    let route = |host: &str| {
        let target = targets
            .admit_tunnel(Host::parse(host).unwrap(), port(3000))
            .unwrap();
        assert_eq!(3000, target.port().get());
        match target.route() {
            Route::Address(address) => format!("address {address}"),
            Route::Loopback => "loopback".to_owned(),
            Route::Lookup(name) => format!("lookup {name}"),
        }
    };
    assert_eq!("loopback", route("localhost"));
    assert_eq!("loopback", route("App.Localhost"));
    assert_eq!("address 127.0.0.1", route("127.0.0.1"));
    assert_eq!("address ::1", route("[::1]"));
    assert_eq!("lookup dev.test", route("DEV.test"));
    assert_eq!(
        Route::Address(IpAddr::V4(Ipv4Addr::new(127, 9, 9, 9))),
        targets
            .admit(Scheme::Http, Host::parse("127.9.9.9").unwrap(), None)
            .unwrap()
            .route()
    );
}

#[test]
fn a_host_has_one_spelling_and_other_spellings_of_an_address_are_refused() {
    let canonical = [
        ("LOCALHOST", "localhost"),
        ("my_app.Example.com", "my_app.example.com"),
        ("example.com.", "example.com."),
        ("127.0.0.1", "127.0.0.1"),
        ("[::1]", "[::1]"),
        ("[::FFFF:7F00:1]", "[::ffff:7f00:1]"),
        ("[2001:db8::1:0:0:1]", "[2001:db8::1:0:0:1]"),
        ("[1:0:0:2::3]", "[1:0:0:2::3]"),
        ("[1:0:2:3:4:5:6:7]", "[1:0:2:3:4:5:6:7]"),
    ];
    for (text, expected) in canonical {
        assert_eq!(
            Ok(expected.to_owned()),
            Host::parse(text).map(|host| host.to_string()),
            "{text}"
        );
    }
    for text in [
        "127.1",
        "127.0.0.1.",
        "0177.0.0.1",
        "0x7f000001",
        "2130706433",
        "1.2.3.4.5",
        "256.0.0.1",
        "[::1%lo0]",
        "[2001:db8:0:0:1::1]",
        "[1:0:0:2:0:0:0:3]",
        "[1::2:3:4:5:6:7]",
        "[0::1]",
        "[::0001]",
        "[::ffff:127.0.0.1]",
        "::1",
        "[::1",
        "[]",
        "",
        ".",
        "a..b",
        "exa%6dple.com",
        "a b",
        "a/b",
        "a:80",
    ] {
        assert!(Host::parse(text).is_err(), "{text}");
    }
    assert!(Host::parse(&format!("{}.test", "a".repeat(64))).is_err());
    assert!(Host::parse(&"a.".repeat(127)).is_err());
}
