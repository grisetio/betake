use std::borrow::Cow;
use std::net::{IpAddr, SocketAddr};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Addresses {
    Usable(Vec<SocketAddr>),
    OwnListener,
    Unusable,
}

pub(crate) fn absolute(name: &str) -> Cow<'_, str> {
    if name.ends_with('.') {
        Cow::Borrowed(name)
    } else {
        Cow::Owned(format!("{name}."))
    }
}

pub(crate) fn screen(addresses: Vec<SocketAddr>, own: Option<SocketAddr>) -> Addresses {
    if addresses.iter().any(|address| is_own(*address, own)) {
        return Addresses::OwnListener;
    }
    let usable: Vec<SocketAddr> = addresses
        .into_iter()
        .filter(|address| usable(address.ip()))
        .collect();
    if usable.is_empty() {
        Addresses::Unusable
    } else {
        Addresses::Usable(usable)
    }
}

fn usable(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(address) => {
            !(address.is_unspecified() || address.is_multicast() || address.is_broadcast())
        }
        IpAddr::V6(address) => !(address.is_unspecified() || address.is_multicast()),
    }
}

fn is_own(address: SocketAddr, own: Option<SocketAddr>) -> bool {
    own.is_some_and(|own| {
        let ip = address.ip().to_canonical();
        address.port() == own.port()
            && (ip == own.ip().to_canonical() || ip.is_loopback() || ip.is_unspecified())
    })
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, SocketAddr};

    use super::{Addresses, absolute, screen};

    fn at(text: &str) -> SocketAddr {
        SocketAddr::new(text.parse::<IpAddr>().unwrap(), 8080)
    }

    #[test]
    fn a_name_is_looked_up_as_written_without_search_domains() {
        assert_eq!("dev.test.", absolute("dev.test"));
        assert_eq!("dev.test.", absolute("dev.test."));
        assert_eq!("intranet.", absolute("intranet"));
    }

    #[test]
    fn any_unicast_address_is_reached_and_nothing_else() {
        for text in [
            "127.0.0.1",
            "::1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "fd00::1",
            "169.254.169.254",
            "fe80::1",
            "100.64.0.1",
            "192.0.2.1",
            "2001:db8::1",
            "::ffff:7f00:1",
        ] {
            assert_eq!(
                Addresses::Usable(vec![at(text)]),
                screen(vec![at(text)], None),
                "{text}"
            );
        }
        for text in [
            "0.0.0.0",
            "::",
            "::ffff:0.0.0.0",
            "224.0.0.1",
            "239.255.255.250",
            "ff02::1",
            "::ffff:224.0.0.1",
            "255.255.255.255",
            "::ffff:255.255.255.255",
        ] {
            assert_eq!(Addresses::Unusable, screen(vec![at(text)], None), "{text}");
        }
        assert_eq!(
            Addresses::Usable(vec![at("10.0.0.1")]),
            screen(vec![at("0.0.0.0"), at("10.0.0.1")], None)
        );
    }

    #[test]
    fn an_answer_that_names_the_proxy_itself_is_refused_in_any_spelling() {
        let own = Some(at("127.0.0.1"));
        for text in [
            "127.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:7f00:1",
            "127.0.0.2",
            "::1",
            "0.0.0.0",
            "::",
        ] {
            assert_eq!(
                Addresses::OwnListener,
                screen(vec![at("10.0.0.1"), at(text)], own),
                "{text}"
            );
        }
        let elsewhere = SocketAddr::new(at("127.0.0.1").ip(), 8081);
        assert_eq!(
            Addresses::Usable(vec![elsewhere]),
            screen(vec![elsewhere], own)
        );
        assert_eq!(
            Addresses::Usable(vec![at("127.0.0.1")]),
            screen(vec![at("127.0.0.1")], None)
        );
    }
}
