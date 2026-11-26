use std::path::{Path, PathBuf};

pub(crate) const DISTRIBUTION_DIRECTORY: &str = "distribution";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Platform {
    Macos,
    Linux,
}

impl Platform {
    pub fn named(name: &str) -> Self {
        if name == "darwin" {
            Self::Macos
        } else {
            Self::Linux
        }
    }

    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else {
            Self::Linux
        }
    }

    pub fn executable(self) -> &'static Path {
        Path::new(match self {
            Self::Macos => "Contents/MacOS/firefox",
            Self::Linux => "firefox",
        })
    }

    pub fn resources(self) -> &'static Path {
        Path::new(match self {
            Self::Macos => "Contents/Resources",
            Self::Linux => "",
        })
    }

    pub fn pattern(self) -> &'static str {
        match self {
            Self::Macos => "*.app",
            Self::Linux => "*",
        }
    }

    pub fn user_defaults_in_arguments(self) -> bool {
        match self {
            Self::Macos => true,
            Self::Linux => false,
        }
    }

    pub fn copies_app(self) -> bool {
        match self {
            Self::Macos => true,
            Self::Linux => false,
        }
    }

    pub fn frame_rate_pref(self) -> Option<&'static str> {
        match self {
            Self::Macos => None,
            Self::Linux => Some("layout.frame_rate"),
        }
    }

    pub fn distribution(self) -> PathBuf {
        self.resources().join(DISTRIBUTION_DIRECTORY)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::Platform;

    #[test]
    fn only_macos_copies_the_app_and_takes_user_defaults_as_arguments() {
        assert_eq!(Platform::Macos, Platform::named("darwin"));
        assert_eq!(Platform::Linux, Platform::named("linux"));
        assert!(Platform::Macos.copies_app());
        assert!(Platform::Macos.user_defaults_in_arguments());
        assert!(!Platform::Linux.copies_app());
        assert!(!Platform::Linux.user_defaults_in_arguments());
    }

    #[test]
    fn policies_sit_in_the_distribution_directory_firefox_reads() {
        assert_eq!(
            Path::new("Contents/Resources/distribution"),
            Platform::Macos.distribution()
        );
        assert_eq!(Path::new("distribution"), Platform::Linux.distribution());
    }
}
