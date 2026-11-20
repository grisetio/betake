#[derive(Debug)]
#[must_use]
pub struct ExitProof {
    profile: String,
}

impl ExitProof {
    #[cfg(test)]
    pub(crate) fn for_test(profile_dir: &std::path::Path) -> Option<Self> {
        Some(Self {
            profile: crate::python::resolve(profile_dir)?.to_str()?.to_owned(),
        })
    }

    pub(crate) fn covers(&self, profile: &str) -> bool {
        self.profile == profile
    }
}
