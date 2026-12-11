pub fn cookie_in_domain(cookie_domain: &str, host: &str) -> bool {
    let host = host.trim_start_matches('.').to_ascii_lowercase();
    let cookie = cookie_domain.to_ascii_lowercase();
    match cookie.strip_prefix('.') {
        _ if host.is_empty() => false,
        None => cookie == host,
        Some(domain) => {
            !domain.is_empty()
                && (host == domain
                    || host
                        .strip_suffix(domain)
                        .is_some_and(|head| head.ends_with('.')))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::cookie_in_domain;

    #[test]
    fn a_cookie_belongs_to_a_host_exactly_when_the_browser_sends_it_there() {
        assert!(cookie_in_domain("api.example.com", "api.example.com"));
        assert!(cookie_in_domain(".example.com", "api.example.com"));
        assert!(cookie_in_domain(".Example.com", "API.example.com"));
        assert!(cookie_in_domain(".api.example.com", "api.example.com"));
        assert!(cookie_in_domain(".example.com", "example.com"));
        assert!(!cookie_in_domain("example.com", "api.example.com"));
        assert!(!cookie_in_domain("login.example.com", "example.com"));
        assert!(!cookie_in_domain(".login.example.com", "example.com"));
        assert!(!cookie_in_domain("other.example.com", "api.example.com"));
        assert!(!cookie_in_domain(".badexample.com", "example.com"));
        assert!(!cookie_in_domain(".example.com", "badexample.com"));
        assert!(!cookie_in_domain(".", "example.com"));
        assert!(!cookie_in_domain(".example.com", ""));
    }
}
