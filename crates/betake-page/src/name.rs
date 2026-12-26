use betake_observation::{casefold, split_join};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WantedName(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameFit {
    Whole,
    Part,
    Other,
}

impl WantedName {
    pub fn new(name: &str) -> Self {
        Self(casefold(&split_join(name)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn fit(&self, name: Option<&str>) -> NameFit {
        let Some(name) = name.map(|name| casefold(&split_join(name))) else {
            return NameFit::Other;
        };
        if self.0.is_empty() {
            NameFit::Other
        } else if name == self.0 {
            NameFit::Whole
        } else if name.contains(&self.0) {
            NameFit::Part
        } else {
            NameFit::Other
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{NameFit, WantedName};

    #[test]
    fn a_name_fits_whole_or_in_part_ignoring_case_and_spacing() {
        let wanted = WantedName::new("  add\n to CART ");
        assert_eq!("add to cart", wanted.as_str());
        for (name, fit) in [
            (Some("Add to cart"), NameFit::Whole),
            (Some("Add to cart (3)"), NameFit::Part),
            (Some("Quick add to cart"), NameFit::Part),
            (Some("Add to list"), NameFit::Other),
            (Some("Add"), NameFit::Other),
            (None, NameFit::Other),
        ] {
            assert_eq!(fit, wanted.fit(name), "{name:?}");
        }
    }

    #[test]
    fn case_folding_matches_sharp_s_as_whole_over_partial_ascii() {
        let wanted = WantedName::new("STRASSE");
        assert_eq!("strasse", wanted.as_str());
        assert_eq!(NameFit::Whole, wanted.fit(Some("Straße")));
        assert_eq!(NameFit::Part, wanted.fit(Some("Strasse löschen")));
    }

    #[test]
    fn a_blank_name_fits_nothing() {
        for blank in ["", " \t\n"] {
            let wanted = WantedName::new(blank);
            assert_eq!(NameFit::Other, wanted.fit(Some("Delete account")));
            assert_eq!(NameFit::Other, wanted.fit(Some("")));
        }
    }
}
