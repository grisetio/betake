use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use betake_firefox::preparation::{Directory, PrivateFiles, Scratch, carry_media_plugins, prepare};

use super::support::{OwnerOnlyFiles, Refusal};
use super::{OWNER_ONLY_DIRECTORY, mode, scratch};

const OPENH264: &str = "gmp-gmpopenh264";
const OPENH264_DIR: &str = "gmp-gmpopenh264/2.6.0";
const OPENH264_FILES: [&str; 2] = ["libgmpopenh264.dylib", "gmpopenh264.info"];
const OPENH264_VERSION_LINE: &str = "user_pref(\"media.gmp-gmpopenh264.version\", \"2.6.0\");";
const OPENH264_PREF_LINES: [&str; 5] = [
    "user_pref(\"media.gmp-gmpopenh264.abi\", \"aarch64-gcc3\");",
    "user_pref(\"media.gmp-gmpopenh264.hashValue\", \"d695\");",
    "user_pref(\"media.gmp-gmpopenh264.lastDownload\", 1794160023);",
    "user_pref(\"media.gmp-gmpopenh264.lastInstallStart\", 1794160023);",
    "user_pref(\"media.gmp-gmpopenh264.lastUpdate\", 1794160023);",
];
const MANAGER_PREF_LINES: [&str; 2] = [
    "user_pref(\"media.gmp-manager.buildID\", \"20261102114232\");",
    "user_pref(\"media.gmp-manager.lastCheck\", 1794160023);",
];
const SESSION_PREF_LINES: [&str; 3] = [
    "user_pref(\"browser.startup.homepage\", \"https://mail.example/\");",
    "user_pref(\"media.gmp-widevinecdm.version\", \"4.10.3112.0\");",
    "user_pref(\"privacy.sanitize.pending\", \"[]\");",
];
const OWNER_ONLY_FILE: u32 = 0o600;

struct Profiles {
    scratch: Scratch,
    main: PathBuf,
    private: PathBuf,
}

impl Profiles {
    fn new() -> io::Result<Self> {
        let scratch = scratch()?;
        let main = scratch.path().join("main");
        let private = scratch.path().join("private");
        fs::create_dir(&main)?;
        fs::create_dir(&private)?;
        Ok(Self {
            scratch,
            main,
            private,
        })
    }

    fn carry(&self) -> Result<Vec<&'static str>, Refusal> {
        self.carry_from(&self.main)
    }

    fn carry_from(&self, main: &Path) -> Result<Vec<&'static str>, Refusal> {
        let private = OwnerOnlyFiles.ensure_directory(&self.private)?;
        let main = Directory::open(main)?;
        Ok(carry_media_plugins(&OwnerOnlyFiles, &main, &private))
    }

    fn private_files(&self) -> io::Result<Vec<String>> {
        let mut found = Vec::new();
        files_below(&self.private, &self.private, &mut found)?;
        found.sort();
        Ok(found)
    }

    fn private_entries(&self) -> io::Result<usize> {
        Ok(fs::read_dir(&self.private)?.count())
    }
}

fn files_below(root: &Path, directory: &Path, found: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            files_below(root, &entry.path(), found)?;
        } else if entry.file_type()?.is_file() {
            let path = entry.path();
            found.push(
                path.strip_prefix(root)
                    .unwrap_or(&path)
                    .display()
                    .to_string(),
            );
        }
    }
    Ok(())
}

fn install_openh264(profile: &Path, version_line: &str) -> io::Result<()> {
    let installed = profile.join(OPENH264_DIR);
    fs::create_dir_all(&installed)?;
    for name in OPENH264_FILES {
        fs::write(installed.join(name), name)?;
    }
    let widevine = profile.join("gmp-widevinecdm/4.10.3112.0");
    fs::create_dir_all(&widevine)?;
    fs::write(widevine.join("libwidevinecdm.dylib"), "widevine")?;
    let storage = profile.join("gmp/Darwin_aarch64-gcc3/gmp-gmpopenh264/id");
    fs::create_dir_all(&storage)?;
    fs::write(storage.join("salt"), "origin storage")?;
    let lines: Vec<&str> = OPENH264_PREF_LINES
        .into_iter()
        .chain([version_line])
        .chain(MANAGER_PREF_LINES)
        .chain(SESSION_PREF_LINES)
        .collect();
    fs::write(
        profile.join("prefs.js"),
        format!("// Mozilla User Preferences\n\n{}\n", lines.join("\n")),
    )
}

#[test]
fn only_openh264s_files_and_install_prefs_are_carried() {
    let profiles = Profiles::new().unwrap();
    install_openh264(&profiles.main, OPENH264_VERSION_LINE).unwrap();

    assert_eq!(vec![OPENH264], profiles.carry().unwrap());

    let mut expected = vec!["prefs.js".to_owned()];
    expected.extend(OPENH264_FILES.map(|name| format!("{OPENH264_DIR}/{name}")));
    expected.sort();
    assert_eq!(expected, profiles.private_files().unwrap());
    let mut carried: Vec<String> = fs::read_to_string(profiles.private.join("prefs.js"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    carried.sort();
    let mut kept: Vec<String> = OPENH264_PREF_LINES
        .into_iter()
        .chain([OPENH264_VERSION_LINE])
        .chain(MANAGER_PREF_LINES)
        .map(str::to_owned)
        .collect();
    kept.sort();
    assert_eq!(kept, carried);
    assert_eq!(
        b"libgmpopenh264.dylib".as_slice(),
        fs::read(
            profiles
                .private
                .join(OPENH264_DIR)
                .join("libgmpopenh264.dylib")
        )
        .unwrap()
    );
    profiles.scratch.remove();
}

#[test]
fn the_carried_profile_is_owner_only() {
    let profiles = Profiles::new().unwrap();
    install_openh264(&profiles.main, OPENH264_VERSION_LINE).unwrap();

    profiles.carry().unwrap();

    let mut found = Vec::new();
    files_below(&profiles.private, &profiles.private, &mut found).unwrap();
    for name in found {
        let path = profiles.private.join(&name);
        assert_eq!(OWNER_ONLY_FILE, mode(&path).unwrap() & 0o777, "{name}");
        let mut parent = path.parent();
        while let Some(directory) = parent.filter(|directory| *directory != profiles.private) {
            assert_eq!(OWNER_ONLY_DIRECTORY, mode(directory).unwrap() & 0o777);
            parent = directory.parent();
        }
    }
    profiles.scratch.remove();
}

#[test]
fn nothing_is_carried_without_a_recorded_version() {
    let profiles = Profiles::new().unwrap();
    install_openh264(&profiles.main, "").unwrap();

    assert!(profiles.carry().unwrap().is_empty());
    assert!(profiles.private_files().unwrap().is_empty());
    profiles.scratch.remove();
}

#[test]
fn a_recorded_version_without_its_directory_is_not_carried() {
    let profiles = Profiles::new().unwrap();
    install_openh264(
        &profiles.main,
        "user_pref(\"media.gmp-gmpopenh264.version\", \"2.6.1\");",
    )
    .unwrap();

    assert!(profiles.carry().unwrap().is_empty());
    assert!(profiles.private_files().unwrap().is_empty());
    profiles.scratch.remove();
}

#[test]
fn a_missing_plugin_file_leaves_no_partial_copy() {
    let profiles = Profiles::new().unwrap();
    install_openh264(&profiles.main, OPENH264_VERSION_LINE).unwrap();
    fs::remove_file(profiles.main.join(OPENH264_DIR).join("gmpopenh264.info")).unwrap();

    assert!(profiles.carry().unwrap().is_empty());
    assert_eq!(0, profiles.private_entries().unwrap());
    profiles.scratch.remove();
}

#[test]
fn a_linked_plugin_file_is_not_followed() {
    let profiles = Profiles::new().unwrap();
    install_openh264(&profiles.main, OPENH264_VERSION_LINE).unwrap();
    let library = profiles
        .main
        .join(OPENH264_DIR)
        .join("libgmpopenh264.dylib");
    fs::remove_file(&library).unwrap();
    symlink(profiles.main.join("prefs.js"), &library).unwrap();

    assert!(profiles.carry().unwrap().is_empty());
    assert_eq!(0, profiles.private_entries().unwrap());
    profiles.scratch.remove();
}

#[test]
fn a_linked_prefs_file_or_plugin_directory_in_the_main_profile_is_not_followed() {
    let profiles = Profiles::new().unwrap();
    for (index, linked) in ["prefs.js", OPENH264, OPENH264_DIR].iter().enumerate() {
        let main = profiles.main.join(format!("main-{index}"));
        install_openh264(&main, OPENH264_VERSION_LINE).unwrap();
        let moved = profiles.scratch.path().join(format!("moved-{index}"));
        fs::rename(main.join(linked), &moved).unwrap();
        symlink(&moved, main.join(linked)).unwrap();

        assert!(profiles.carry_from(&main).unwrap().is_empty(), "{linked}");
    }
    assert_eq!(0, profiles.private_entries().unwrap());
    profiles.scratch.remove();
}

#[test]
fn a_version_that_leaves_the_plugin_directory_is_refused() {
    let profiles = Profiles::new().unwrap();
    for (index, version) in ["../../outside", "..", "2.6/../..", ""].iter().enumerate() {
        let main = profiles.main.join(format!("main-{index}"));
        fs::create_dir(&main).unwrap();
        fs::write(
            main.join("prefs.js"),
            format!("user_pref(\"media.gmp-gmpopenh264.version\", \"{version}\");\n"),
        )
        .unwrap();

        assert!(profiles.carry_from(&main).unwrap().is_empty(), "{version}");
    }
    assert_eq!(0, profiles.private_entries().unwrap());
    profiles.scratch.remove();
}

#[test]
fn a_main_profile_without_prefs_carries_nothing() {
    let profiles = Profiles::new().unwrap();

    assert!(profiles.carry().unwrap().is_empty());
    assert_eq!(0, profiles.private_entries().unwrap());
    profiles.scratch.remove();
}

#[test]
fn plugins_are_carried_from_the_profile_the_installation_checked() {
    let profiles = Profiles::new().unwrap();
    install_openh264(&profiles.main, OPENH264_VERSION_LINE).unwrap();
    let installation = prepare(&OwnerOnlyFiles, &profiles.main).unwrap();
    let checked = profiles.scratch.path().join("checked");
    fs::rename(&profiles.main, &checked).unwrap();
    fs::create_dir(&profiles.main).unwrap();
    let claiming = Scratch::at(profiles.scratch.path().join("claiming"));

    let (_, carried) = claiming
        .claim_profile(&OwnerOnlyFiles, installation)
        .unwrap();

    assert_eq!(vec![OPENH264], carried);
    for name in OPENH264_FILES {
        assert_eq!(
            fs::read(checked.join(OPENH264_DIR).join(name)).unwrap(),
            fs::read(claiming.profile().join(OPENH264_DIR).join(name)).unwrap()
        );
    }
    profiles.scratch.remove();
}

#[test]
fn a_linked_prefs_file_in_the_private_profile_is_replaced_not_followed() {
    let profiles = Profiles::new().unwrap();
    install_openh264(&profiles.main, OPENH264_VERSION_LINE).unwrap();
    let outside = profiles.scratch.path().join("outside");
    fs::write(&outside, "kept").unwrap();
    symlink(&outside, profiles.private.join("prefs.js")).unwrap();
    symlink(&outside, profiles.private.join(".prefs.js.staged")).unwrap();

    assert_eq!(vec![OPENH264], profiles.carry().unwrap());

    assert_eq!("kept", fs::read_to_string(&outside).unwrap());
    let prefs = profiles.private.join("prefs.js");
    assert!(!prefs.is_symlink());
    assert!(
        fs::read_to_string(&prefs)
            .unwrap()
            .contains(OPENH264_VERSION_LINE)
    );
    assert_eq!(OWNER_ONLY_FILE, mode(&prefs).unwrap() & 0o777);
    profiles.scratch.remove();
}
