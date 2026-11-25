mod addons;
mod directory;
mod error;
mod install;
mod installation;
mod media_plugins;
mod paths;
mod platform;
mod policies;
mod private_files;
mod profile;
mod python_json;
mod python_text;
mod scratch;

pub use addons::{Addon, AddonId, UBLOCK_ID, install_addons, installed_addons};
pub use directory::{Directory, PrivateDirectory};
pub use error::PrepareError;
pub use install::{app_copy, launch_install, prepare_launch_install};
pub use installation::{CheckedProfile, PreparedInstallation, prepare};
pub use media_plugins::carry_media_plugins;
pub use platform::Platform;
pub use policies::{Policies, PolicyError, policies_document};
pub use private_files::PrivateFiles;
pub use profile::{
    EXTENSION_ID, LaunchFiles, Pref, ProfileLayout, experiment_path, prepare_profile, user_js,
};
pub use scratch::Scratch;
