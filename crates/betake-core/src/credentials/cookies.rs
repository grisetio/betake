pub fn cookie_in_domain(cookie_domain: &str, domain: &str) -> bool {
    let cookie = cookie_domain.trim_start_matches('.').to_ascii_lowercase();
    let domain = domain.trim_start_matches('.').to_ascii_lowercase();
    !domain.is_empty()
        && (cookie == domain
            || cookie
                .strip_suffix(domain.as_str())
                .is_some_and(|head| head.ends_with('.')))
}

#[cfg(test)]
mod tests {
    use super::cookie_in_domain;

    #[test]
    fn a_cookie_belongs_to_its_domain_and_the_domains_above_it_only() {
        assert!(cookie_in_domain(".example.com", "example.com"));
        assert!(cookie_in_domain("login.Example.com", "example.com"));
        assert!(!cookie_in_domain("badexample.com", "example.com"));
        assert!(!cookie_in_domain("example.com", "login.example.com"));
        assert!(!cookie_in_domain("example.com", ""));
    }
}
