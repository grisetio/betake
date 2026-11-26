use std::ffi::{OsStr, OsString};
use std::fs;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::path::{Path, PathBuf};

use super::directory::{Directory, PrivateDirectory};
use super::error::{At, PrepareError, create_directory_in, ensure_directory, ensure_directory_in};
use super::installation::PreparedInstallation;
use super::media_plugins::carry_media_plugins;
use super::paths::{absolute, parent, resolved, sibling};
use super::platform::Platform;
use super::private_files::PrivateFiles;

const PROFILE_NAME: &str = "profile";
const HOME_NAME: &str = "home";
const AUTHORITY_NAME: &str = "authority";
const STOPPED_SUFFIX: &str = ".stopped";
const NAME_PREFIX: &str = "tmp";
const NAME_ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
const NAME_CHARACTERS: usize = 8;
const NAME_ATTEMPTS: u64 = 10_000;
const ACCESS_LIST_RESET: [&str; 2] = ["/bin/chmod", "-RN"];

#[derive(Debug)]
pub struct Scratch {
    path: PathBuf,
    held: Option<Held>,
}

#[derive(Debug)]
struct Held {
    parent: Directory,
    name: OsString,
    directory: PrivateDirectory,
}

impl Scratch {
    pub fn create<F: PrivateFiles>(files: &F, parent: &Path) -> Result<Self, PrepareError> {
        let parent = absolute(parent).at(parent)?;
        let opened = Directory::open(&parent).at(&parent)?;
        let draws = RandomState::new();
        for attempt in 0..NAME_ATTEMPTS {
            let name = OsString::from(drawn_name(draws.hash_one(attempt)));
            if let Some(made) = create_directory_in(files, &opened, &name)? {
                return Ok(Self {
                    path: made.path().to_path_buf(),
                    held: Some(Held {
                        parent: opened,
                        name,
                        directory: made,
                    }),
                });
            }
        }
        Err(io::Error::from(io::ErrorKind::AlreadyExists)).at(&parent)
    }

    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            held: None,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn profile(&self) -> PathBuf {
        self.path.join(PROFILE_NAME)
    }

    pub fn browser_home(&self) -> PathBuf {
        self.path.join(HOME_NAME)
    }

    pub fn profile_authority(&self) -> PathBuf {
        self.path.join(AUTHORITY_NAME)
    }

    pub fn claim_profile<F: PrivateFiles>(
        &self,
        files: &F,
        installation: PreparedInstallation,
    ) -> Result<(PreparedInstallation, Vec<&'static str>), PrepareError> {
        let profile = self.profile();
        let claimed = if let Some(held) = &self.held {
            let persistent = installation.profile().directory();
            let inside = persistent
                .encloses_directory(&held.directory)
                .at(&profile)?
                || held.directory.holds(OsStr::new(PROFILE_NAME), persistent);
            if inside {
                return Err(PrepareError::PrivateProfileInsidePersistent);
            }
            let claimed = ensure_directory_in(files, &held.directory, OsStr::new(PROFILE_NAME))?;
            if persistent.encloses_directory(&claimed).at(&profile)? {
                return Err(PrepareError::PrivateProfileInsidePersistent);
            }
            claimed
        } else {
            let inside = installation
                .profile()
                .directory()
                .encloses(&resolved(&profile).at(&profile)?)
                .at(&profile)?;
            if inside {
                return Err(PrepareError::PrivateProfileInsidePersistent);
            }
            ensure_directory(files, &profile)?
        };
        let carried = carry_media_plugins(files, installation.profile().directory(), &claimed);
        Ok((installation.with_profile(claimed), carried))
    }

    pub fn retire(&mut self) {
        let stopped = self
            .path
            .file_name()
            .is_some_and(|name| name.as_encoded_bytes().ends_with(STOPPED_SUFFIX.as_bytes()));
        if stopped {
            return;
        }
        let retired = sibling(&self.path, "", STOPPED_SUFFIX);
        let renamed = match &mut self.held {
            Some(held) => {
                let mut stopped = held.name.clone();
                stopped.push(STOPPED_SUFFIX);
                let renamed = held
                    .parent
                    .rename_held(&held.name, &held.directory, &stopped);
                if renamed {
                    held.name = stopped;
                }
                renamed
            }
            None => fs::rename(&self.path, &retired).is_ok(),
        };
        if renamed {
            self.path = retired;
        }
    }

    pub fn access_list_reset(&self, platform: Platform) -> Option<Vec<OsString>> {
        match platform {
            Platform::Macos => Some(
                ACCESS_LIST_RESET
                    .iter()
                    .map(OsString::from)
                    .chain([self.path.clone().into_os_string()])
                    .collect(),
            ),
            Platform::Linux => None,
        }
    }

    pub fn remove(self) {
        if let Some(held) = self.held {
            held.parent.remove_held(&held.name, &held.directory);
        } else if let (Some(name), Ok(parent)) =
            (self.path.file_name(), Directory::open(parent(&self.path)))
        {
            parent.remove_what_it_can(name);
        }
    }
}

fn drawn_name(mut drawn: u64) -> String {
    let radix = NAME_ALPHABET.len() as u64;
    let mut name = String::from(NAME_PREFIX);
    for _ in 0..NAME_CHARACTERS {
        let index = usize::try_from(drawn % radix).unwrap_or_default();
        name.push(char::from(
            NAME_ALPHABET.get(index).copied().unwrap_or(b'_'),
        ));
        drawn /= radix;
    }
    name
}
