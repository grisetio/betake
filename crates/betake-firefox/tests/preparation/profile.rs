use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use betake_firefox::extension;
use betake_firefox::preparation::{
    AddonId, EXTENSION_ID, LaunchFiles, Platform, Policies, Pref, PrepareError,
    PreparedInstallation, ProfileLayout, Scratch, UBLOCK_ID, experiment_path, policies_document,
    prepare, prepare_profile, user_js,
};

use super::support::OwnerOnlyFiles;
use super::{OWNER_ONLY_DIRECTORY, make_removable, mode, scratch};

const POLICY_ARGUMENTS: [&str; 4] = [
    "-DisableAppUpdate",
    "true",
    "-ExtensionSettings__driver@betake.invalid__updates_disabled",
    "true",
];

struct Launch {
    scratch: Scratch,
    app: PathBuf,
    platform: Platform,
    prefs: Vec<(String, Pref)>,
    policies: Policies,
}

impl Launch {
    fn macos() -> io::Result<Self> {
        let scratch = scratch()?;
        let app = scratch.path().join("browser/Firefox.app");
        let executable = app.join(Platform::Macos.executable());
        fs::create_dir_all(executable.parent().unwrap_or(&app))?;
        fs::write(&executable, "")?;
        let resources = app.join(Platform::Macos.resources());
        fs::create_dir_all(&resources)?;
        fs::write(
            resources.join("application.ini"),
            "[App]\nVersion=1.0\nBuildID=1\n",
        )?;
        Self::with(scratch, app, Platform::Macos)
    }

    fn linux() -> io::Result<Self> {
        let scratch = scratch()?;
        let app = scratch.path().join("lib/firefox");
        fs::create_dir_all(app.join("distribution/extensions"))?;
        fs::write(app.join("firefox"), "launcher")?;
        fs::write(app.join("libxul.so"), "xul")?;
        fs::write(
            app.join("application.ini"),
            "[App]\nVersion=1.0\nBuildID=1\n",
        )?;
        Self::with(scratch, app, Platform::Linux)
    }

    fn with(scratch: Scratch, app: PathBuf, platform: Platform) -> io::Result<Self> {
        Ok(Self {
            scratch,
            app,
            platform,
            prefs: vec![
                (
                    "xpinstall.signatures.required".to_owned(),
                    Pref::Bool(false),
                ),
                ("extensions.autoDisableScopes".to_owned(), Pref::Integer(0)),
                ("media.navigator.streams.fake".to_owned(), Pref::Bool(true)),
                (
                    "browser.startup.homepage".to_owned(),
                    Pref::Text("about:blank".to_owned()),
                ),
            ],
            policies: policies_document(&POLICY_ARGUMENTS).map_err(io::Error::other)?,
        })
    }

    fn profile(&self) -> PathBuf {
        self.scratch.path().join("profile")
    }

    fn home(&self) -> PathBuf {
        self.scratch.path().join("profile-home")
    }

    fn install(&self) -> PathBuf {
        self.home().join("install")
    }

    fn prepare(&self) -> Result<PathBuf, PrepareError> {
        self.prepare_checked(prepare(&OwnerOnlyFiles, &self.profile())?)
    }

    fn prepare_checked(&self, installation: PreparedInstallation) -> Result<PathBuf, PrepareError> {
        let home = self.home();
        prepare_profile(
            &OwnerOnlyFiles,
            installation,
            &ProfileLayout {
                browser_home: &home,
                app_copy_home: None,
                app: &self.app,
                platform: self.platform,
                addons: &[],
                phishing_list: None,
            },
            &LaunchFiles {
                prefs: &self.prefs,
                policies: &self.policies,
            },
        )
    }

    fn written_policies(&self) -> io::Result<Vec<u8>> {
        fs::read(
            self.install()
                .join(self.platform.distribution())
                .join("policies.json"),
        )
    }

    fn remove(self) -> io::Result<()> {
        make_removable(self.scratch.path())?;
        self.scratch.remove();
        Ok(())
    }
}

fn modified(path: &Path) -> io::Result<(i64, i64)> {
    let found = fs::metadata(path)?;
    Ok((found.mtime(), found.mtime_nsec()))
}

#[test]
fn the_profile_sideloads_the_experiment_and_writes_its_prefs() {
    let launch = Launch::macos().unwrap();

    launch.prepare().unwrap();
    let xpi = experiment_path(&launch.profile());
    let first = modified(&xpi).unwrap();
    launch.prepare().unwrap();

    assert_eq!(
        launch
            .profile()
            .join(format!("extensions/{EXTENSION_ID}.xpi")),
        xpi
    );
    assert_eq!(first, modified(&xpi).unwrap());
    let archive = fs::read(&xpi).unwrap();
    assert_eq!(extension::archive(), archive);
    let user_prefs = fs::read_to_string(launch.profile().join("user.js")).unwrap();
    assert_eq!(user_js(&launch.prefs), user_prefs);
    for line in [
        "user_pref(\"xpinstall.signatures.required\", false);",
        "user_pref(\"extensions.autoDisableScopes\", 0);",
        "user_pref(\"media.navigator.streams.fake\", true);",
        "user_pref(\"browser.startup.homepage\", \"about:blank\");",
    ] {
        assert!(user_prefs.lines().any(|found| found == line), "{line}");
    }
    assert!(!user_prefs.contains("marionette"));
    assert!(!user_prefs.contains("remote."));
    assert_eq!(
        OWNER_ONLY_DIRECTORY,
        mode(&launch.profile()).unwrap() & 0o777
    );
    launch.remove().unwrap();
}

#[test]
fn the_policies_reach_firefox_through_the_copied_apps_distribution() {
    let launch = Launch::macos().unwrap();

    let executable = launch.prepare().unwrap();

    assert_eq!(
        launch.install().join(Platform::Macos.executable()),
        executable
    );
    assert!(!executable.is_symlink());
    assert_eq!(
        launch
            .install()
            .join("Contents/Resources/distribution/policies.json"),
        launch
            .install()
            .join(Platform::Macos.distribution())
            .join("policies.json")
    );
    assert_eq!(
        launch.policies.payload(),
        launch.written_policies().unwrap()
    );
    launch.remove().unwrap();
}

#[test]
fn the_browser_starts_from_a_private_install_carrying_the_policies() {
    let launch = Launch::linux().unwrap();

    let executable = launch.prepare().unwrap();

    assert_eq!(launch.install().join("firefox"), executable);
    assert_eq!(
        launch.policies.payload(),
        launch.written_policies().unwrap()
    );
    assert!(!executable.is_symlink());
    assert_eq!(b"launcher".as_slice(), fs::read(&executable).unwrap());
    assert_eq!(
        launch.app.join("libxul.so"),
        fs::read_link(launch.install().join("libxul.so")).unwrap()
    );
    launch.remove().unwrap();
}

#[test]
fn an_addon_id_that_is_not_one_file_name_is_refused() {
    for id in [
        "/etc/passwd",
        "/",
        "../outside",
        "..",
        ".",
        "",
        "a/../../b",
        "a/b",
        "a\0b",
    ] {
        let refused = AddonId::new(id).unwrap_err();

        assert!(
            matches!(&refused, PrepareError::AddonIdNotAFileName(found) if found == id),
            "{refused:?}"
        );
        assert!(refused.refuses_the_launch_as_a_crash(), "{id}");
        assert!(refused.to_string().contains("not one file name"), "{id}");
    }
    assert_eq!(UBLOCK_ID, AddonId::new(UBLOCK_ID).unwrap().as_str());
    assert_eq!("..x", AddonId::new("..x").unwrap().as_str());
}

#[test]
fn links_planted_at_the_staged_and_written_names_are_not_followed() {
    let mut launch = Launch::linux().unwrap();
    launch.prepare().unwrap();
    let outside = launch.scratch.path().join("outside");
    fs::write(&outside, "kept").unwrap();
    let extensions = launch.profile().join("extensions");
    for planted in [
        launch.profile().join(".user.js.staged"),
        launch.profile().join("user.js"),
        extensions.join(format!(".{EXTENSION_ID}.xpi.staged")),
        experiment_path(&launch.profile()),
        launch.install().join(".firefox.staged"),
        launch.install().join("firefox"),
    ] {
        fs::remove_file(&planted).ok();
        std::os::unix::fs::symlink(&outside, &planted).unwrap();
    }
    launch
        .prefs
        .push(("browser.startup.page".to_owned(), Pref::Integer(1)));

    launch.prepare().unwrap();

    assert_eq!("kept", fs::read_to_string(&outside).unwrap());
    for written in [
        launch.profile().join("user.js"),
        experiment_path(&launch.profile()),
        launch.install().join("firefox"),
    ] {
        assert!(!written.is_symlink(), "{}", written.display());
    }
    assert_eq!(
        user_js(&launch.prefs),
        fs::read_to_string(launch.profile().join("user.js")).unwrap()
    );
    assert_eq!(
        extension::archive(),
        fs::read(experiment_path(&launch.profile())).unwrap()
    );
    assert_eq!(
        b"launcher".as_slice(),
        fs::read(launch.install().join("firefox")).unwrap()
    );
    launch.remove().unwrap();
}

#[test]
fn preparation_writes_through_the_profile_the_installation_checked() {
    let launch = Launch::linux().unwrap();
    let installation = prepare(&OwnerOnlyFiles, &launch.profile()).unwrap();
    let checked = launch.scratch.path().join("checked");
    fs::rename(launch.profile(), &checked).unwrap();
    let outside = launch.scratch.path().join("outside");
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, launch.profile()).unwrap();

    launch.prepare_checked(installation).unwrap();

    assert_eq!(0, fs::read_dir(&outside).unwrap().count());
    assert_eq!(
        user_js(&launch.prefs),
        fs::read_to_string(checked.join("user.js")).unwrap()
    );
    assert!(experiment_path(&checked).is_file());
    launch.remove().unwrap();
}
