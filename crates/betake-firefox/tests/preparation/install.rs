use std::collections::BTreeSet;
use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use betake_firefox::preparation::{
    Platform, Policies, PolicyError, PrepareError, Scratch, app_copy, policies_document,
    prepare_launch_install,
};
use serde_json::{Value, json};

use super::support::OwnerOnlyFiles;
use super::{OWNER_ONLY_DIRECTORY, machine, make_removable, mode, scratch};

const OWNER_ONLY_FILE: u32 = 0o600;
const READ_ONLY: u32 = 0o555;
const POLICIES: &str = "policies.json";
const NO_POLICIES: [&str; 0] = [];

fn written_policies(distribution: &Path) -> io::Result<Value> {
    serde_json::from_slice(&fs::read(distribution.join(POLICIES))?).map_err(io::Error::other)
}

struct LinkedInstall {
    scratch: Scratch,
    app: PathBuf,
    install: PathBuf,
}

impl LinkedInstall {
    fn new() -> io::Result<Self> {
        let scratch = scratch()?;
        let app = scratch.path().join("app");
        fs::create_dir_all(app.join("browser"))?;
        fs::create_dir_all(app.join("distribution/extensions"))?;
        fs::write(app.join("distribution").join(POLICIES), "{}")?;
        fs::write(app.join("firefox"), "launcher")?;
        fs::write(app.join("libxul.so"), "xul")?;
        let install = scratch.path().join("home/install");
        Ok(Self {
            scratch,
            app,
            install,
        })
    }

    fn prepare(&self, policies: &Policies) -> Result<PathBuf, PrepareError> {
        prepare_launch_install(
            &OwnerOnlyFiles,
            &self.app,
            &self.install,
            policies,
            Platform::Linux,
            None,
        )
    }
}

#[test]
fn only_the_launcher_and_the_policies_are_private_copies() {
    let linked = LinkedInstall::new().unwrap();

    let executable = linked
        .prepare(&policies_document(&["-DisableAppUpdate", "true"]).unwrap())
        .unwrap();

    assert_eq!(linked.install.join("firefox"), executable);
    assert!(!executable.is_symlink());
    assert_eq!(0o700, mode(&executable).unwrap());
    for name in ["browser", "libxul.so"] {
        assert_eq!(
            linked.app.join(name),
            fs::read_link(linked.install.join(name)).unwrap()
        );
    }
    let distribution = linked.install.join("distribution");
    assert!(!distribution.is_symlink());
    assert_eq!(
        linked.app.join("distribution/extensions"),
        fs::read_link(distribution.join("extensions")).unwrap()
    );
    assert_eq!(OWNER_ONLY_FILE, mode(&distribution.join(POLICIES)).unwrap());
    assert_eq!(
        json!({"policies": {"DisableAppUpdate": true}}),
        written_policies(&distribution).unwrap()
    );
    linked.scratch.remove();
}

#[test]
fn a_new_build_and_new_policies_replace_the_previous_install() {
    let linked = LinkedInstall::new().unwrap();
    linked
        .prepare(&policies_document(&["-DisableAppUpdate", "true"]).unwrap())
        .unwrap();
    fs::write(linked.install.join("scratch"), "left over").unwrap();
    fs::remove_file(linked.app.join("libxul.so")).unwrap();
    fs::write(linked.app.join("libmozgtk.so"), "gtk").unwrap();
    fs::write(linked.app.join("firefox"), "newer launcher").unwrap();

    linked
        .prepare(&policies_document(&NO_POLICIES).unwrap())
        .unwrap();

    assert!(!linked.install.join("scratch").exists());
    assert!(!linked.install.join("libxul.so").is_symlink());
    assert_eq!(
        linked.app.join("libmozgtk.so"),
        fs::read_link(linked.install.join("libmozgtk.so")).unwrap()
    );
    assert_eq!(
        b"newer launcher".as_slice(),
        fs::read(linked.install.join("firefox")).unwrap()
    );
    assert_eq!(
        json!({"policies": {}}),
        written_policies(&linked.install.join("distribution")).unwrap()
    );
    linked.scratch.remove();
}

struct CopiedInstall {
    scratch: Scratch,
    app: PathBuf,
    copy: PathBuf,
    install: PathBuf,
}

fn xul(app: &Path) -> PathBuf {
    app.join("Contents/MacOS/XUL")
}

fn read_only_app(app: &Path) -> io::Result<()> {
    let macos = app.join("Contents/MacOS");
    let resources = app.join("Contents/Resources");
    fs::create_dir_all(macos.join("plugin-container.app/Contents"))?;
    fs::create_dir_all(resources.join("distribution"))?;
    fs::write(resources.join("distribution").join(POLICIES), "{}")?;
    fs::write(resources.join("omni.ja"), "omni")?;
    fs::write(macos.join("firefox"), "launcher")?;
    fs::write(macos.join("XUL"), "xul")?;
    for file in [
        macos.join("firefox"),
        macos.join("XUL"),
        resources.join("omni.ja"),
    ] {
        fs::set_permissions(file, Permissions::from_mode(READ_ONLY))?;
    }
    for directory in [
        macos.join("plugin-container.app/Contents"),
        macos.join("plugin-container.app"),
        macos,
        resources.join("distribution"),
        resources,
        app.join("Contents"),
        app.to_path_buf(),
    ] {
        fs::set_permissions(directory, Permissions::from_mode(READ_ONLY))?;
    }
    Ok(())
}

impl CopiedInstall {
    fn new() -> io::Result<Self> {
        let scratch = scratch()?;
        let app = scratch.path().join("Nightly.app");
        read_only_app(&app)?;
        let home = scratch.path().join("home");
        Ok(Self {
            app,
            copy: app_copy(&home),
            install: home.join("install"),
            scratch,
        })
    }

    fn prepare(&self, policies: &Policies) -> Result<PathBuf, PrepareError> {
        self.prepare_into(policies, &self.install)
    }

    fn prepare_into(&self, policies: &Policies, install: &Path) -> Result<PathBuf, PrepareError> {
        prepare_launch_install(
            &OwnerOnlyFiles,
            &self.app,
            install,
            policies,
            Platform::Macos,
            Some(&self.copy),
        )
    }

    fn remove(self) -> io::Result<()> {
        make_removable(self.scratch.path())?;
        self.scratch.remove();
        Ok(())
    }
}

fn symlinks_below(directory: &Path, found: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_type()?.is_symlink() {
            found.push(entry.path());
        } else if entry.file_type()?.is_dir() {
            symlinks_below(&entry.path(), found)?;
        }
    }
    Ok(())
}

#[test]
fn the_app_is_copied_so_its_sandbox_covers_every_file() {
    let copied = CopiedInstall::new().unwrap();

    let executable = copied
        .prepare(&policies_document(&["-DisableAppUpdate", "true"]).unwrap())
        .unwrap();

    assert_eq!(
        copied.install.join(Platform::Macos.executable()),
        executable
    );
    let mut links = Vec::new();
    symlinks_below(&copied.install, &mut links).unwrap();
    assert_eq!(Vec::<PathBuf>::new(), links);
    assert_eq!(b"xul".as_slice(), fs::read(xul(&copied.install)).unwrap());
    assert_eq!(OWNER_ONLY_DIRECTORY, mode(&copied.install).unwrap());
    let distribution = copied.install.join(Platform::Macos.distribution());
    assert_eq!(OWNER_ONLY_FILE, mode(&distribution.join(POLICIES)).unwrap());
    assert_eq!(
        json!({"policies": {"DisableAppUpdate": true}}),
        written_policies(&distribution).unwrap()
    );
    assert_eq!(
        "{}",
        fs::read_to_string(
            copied
                .copy
                .join(Platform::Macos.distribution())
                .join(POLICIES)
        )
        .unwrap()
    );
    copied.remove().unwrap();
}

#[test]
fn one_copy_per_build_serves_every_install() {
    let copied = CopiedInstall::new().unwrap();
    copied
        .prepare(&policies_document(&NO_POLICIES).unwrap())
        .unwrap();
    let in_copy = fs::metadata(xul(&copied.copy)).unwrap().ino();
    let kept = fs::metadata(xul(&copied.install)).unwrap().ino();
    let private = copied.scratch.path().join("scratch/home/install");

    copied
        .prepare(&policies_document(&["-DisableAppUpdate", "true"]).unwrap())
        .unwrap();
    copied
        .prepare_into(
            &policies_document(&["-DisableAppUpdate", "true"]).unwrap(),
            &private,
        )
        .unwrap();

    assert_eq!(in_copy, fs::metadata(xul(&copied.copy)).unwrap().ino());
    assert_eq!(kept, fs::metadata(xul(&copied.install)).unwrap().ino());
    assert_eq!(b"xul".as_slice(), fs::read(xul(&private)).unwrap());
    assert_eq!(
        json!({"policies": {"DisableAppUpdate": true}}),
        written_policies(&private.join(Platform::Macos.distribution())).unwrap()
    );
    copied.remove().unwrap();
}

#[test]
fn a_new_build_replaces_the_copy_and_the_installs() {
    let mut copied = CopiedInstall::new().unwrap();
    copied
        .prepare(&policies_document(&NO_POLICIES).unwrap())
        .unwrap();
    let newer = copied.scratch.path().join("Newer.app");
    fs::create_dir_all(newer.join("Contents/MacOS")).unwrap();
    fs::write(newer.join(Platform::Macos.executable()), "newer launcher").unwrap();

    copied.app = newer;
    copied
        .prepare(&policies_document(&NO_POLICIES).unwrap())
        .unwrap();

    for app in [&copied.copy, &copied.install] {
        assert_eq!(
            b"newer launcher".as_slice(),
            fs::read(app.join(Platform::Macos.executable())).unwrap()
        );
        assert!(!xul(app).exists());
    }
    copied.remove().unwrap();
}

#[test]
fn on_one_volume_every_install_is_a_copy_of_its_own() {
    let copied = CopiedInstall::new().unwrap();
    let other = copied.scratch.path().join("scratch/install");

    copied
        .prepare(&policies_document(&NO_POLICIES).unwrap())
        .unwrap();
    copied
        .prepare_into(&policies_document(&NO_POLICIES).unwrap(), &other)
        .unwrap();

    let inodes = [&copied.copy, &copied.install, &other]
        .map(|app| fs::symlink_metadata(xul(app)).unwrap().ino());
    assert_eq!(3, inodes.into_iter().collect::<BTreeSet<_>>().len());
    assert_eq!(b"xul".as_slice(), fs::read(xul(&other)).unwrap());
    copied.remove().unwrap();
}

#[test]
fn a_failed_copy_is_not_hidden() {
    if machine().unwrap().privileged {
        return;
    }
    let copied = CopiedInstall::new().unwrap();
    let macos = copied.app.join("Contents/MacOS");
    fs::set_permissions(&macos, Permissions::from_mode(OWNER_ONLY_DIRECTORY)).unwrap();
    fs::set_permissions(xul(&copied.app), Permissions::from_mode(0o000)).unwrap();

    let refused = copied.prepare(&policies_document(&NO_POLICIES).unwrap());

    assert!(
        matches!(
            &refused,
            Err(PrepareError::Io { source, .. })
                if source.kind() == io::ErrorKind::PermissionDenied
        ),
        "{refused:?}"
    );
    fs::set_permissions(xul(&copied.app), Permissions::from_mode(READ_ONLY)).unwrap();
    copied.remove().unwrap();
}

#[test]
fn the_install_is_removable_with_its_scratch() {
    let copied = CopiedInstall::new().unwrap();
    let scratch = copied.scratch.path().join("scratch");
    copied
        .prepare_into(
            &policies_document(&NO_POLICIES).unwrap(),
            &scratch.join("home/install"),
        )
        .unwrap();

    fs::remove_dir_all(&scratch).unwrap();

    assert!(!scratch.exists());
    copied.remove().unwrap();
}

#[test]
fn the_macos_policy_arguments_become_the_same_policies_document() {
    let document = policies_document(&[
        "-DisableAppUpdate",
        "true",
        "-ExtensionSettings__driver@betake.invalid__updates_disabled",
        "true",
        "-DefaultSerialGuardSetting",
        "<integer>3</integer>",
        "-3rdparty__Extensions__uBlock0@raymondhill.net__toOverwrite__filterLists__0",
        "user-filters",
        "-3rdparty__Extensions__uBlock0@raymondhill.net__toOverwrite__filterLists__1",
        "curben-phishing",
    ])
    .unwrap();

    assert_eq!(
        json!({"policies": {
            "DisableAppUpdate": true,
            "DefaultSerialGuardSetting": 3,
            "ExtensionSettings": {"driver@betake.invalid": {"updates_disabled": true}},
            "3rdparty": {"Extensions": {"uBlock0@raymondhill.net": {
                "toOverwrite": {"filterLists": ["user-filters", "curben-phishing"]}
            }}},
        }}),
        serde_json::from_slice::<Value>(&document.payload()).unwrap()
    );
}

#[test]
fn arguments_that_are_not_policies_are_refused() {
    let unpaired = policies_document(&["-DisableAppUpdate"]).unwrap_err();
    let unnamed = policies_document(&["DisableAppUpdate", "true"]).unwrap_err();

    assert_eq!(PolicyError::Unpaired, unpaired);
    assert!(unpaired.to_string().contains("pairs"));
    assert!(matches!(unnamed, PolicyError::NotAPolicy(_)));
    assert!(unnamed.to_string().contains("not a policy"));
}

#[test]
fn a_linked_contents_or_resources_directory_cannot_redirect_the_policies() {
    for linked in ["Contents", "Contents/Resources"] {
        let copied = CopiedInstall::new().unwrap();
        copied
            .prepare(&policies_document(&NO_POLICIES).unwrap())
            .unwrap();
        let outside = copied.scratch.path().join("outside");
        fs::create_dir_all(outside.join("Resources/distribution")).unwrap();
        let planted = copied.install.join(linked);
        fs::remove_dir_all(&planted).unwrap();
        std::os::unix::fs::symlink(&outside, &planted).unwrap();

        let refused = copied.prepare(&policies_document(&["-DisableAppUpdate", "true"]).unwrap());

        assert!(
            matches!(&refused, Err(PrepareError::Io { path, .. }) if *path == planted),
            "{linked}: {refused:?}"
        );
        for redirected in [
            outside.join("distribution").join(POLICIES),
            outside.join("Resources/distribution").join(POLICIES),
        ] {
            assert!(!redirected.exists(), "{linked}: {}", redirected.display());
        }
        copied.remove().unwrap();
    }
}

#[test]
fn a_link_planted_at_the_staged_copy_is_not_followed() {
    let copied = CopiedInstall::new().unwrap();
    let outside = copied.scratch.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let home = copied.install.parent().unwrap().to_path_buf();
    fs::create_dir_all(&home).unwrap();
    std::os::unix::fs::symlink(&outside, home.join(".app.staged")).unwrap();
    std::os::unix::fs::symlink(&outside, home.join(".install.staged")).unwrap();

    copied
        .prepare(&policies_document(&NO_POLICIES).unwrap())
        .unwrap();

    assert_eq!(0, fs::read_dir(&outside).unwrap().count());
    assert_eq!(b"xul".as_slice(), fs::read(xul(&copied.install)).unwrap());
    copied.remove().unwrap();
}

#[test]
fn concurrent_prepare_launch_installs_share_one_app_copy_without_missing_the_lock() {
    let copied = CopiedInstall::new().unwrap();
    let policies = policies_document(&["-DisableAppUpdate", "true"]).unwrap();
    for round in 0..32 {
        let round_root = copied.scratch.path().join(format!("round-{round}"));
        let shared_copy = app_copy(&round_root.join("shared"));
        let barrier = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for worker in 0..4 {
                let app = &copied.app;
                let shared_copy = &shared_copy;
                let policies = &policies;
                let install = round_root.join(format!("worker-{worker}/install"));
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    let executable = prepare_launch_install(
                        &OwnerOnlyFiles,
                        app,
                        &install,
                        policies,
                        Platform::Macos,
                        Some(shared_copy),
                    )
                    .unwrap();
                    assert_eq!(install.join(Platform::Macos.executable()), executable);
                    assert_eq!(b"xul".as_slice(), fs::read(xul(&install)).unwrap());
                });
            }
        });
    }
    copied.remove().unwrap();
}

#[cfg(target_os = "macos")]
const SIGNED_INFO: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<plist version=\"1.0\"><dict>\
<key>CFBundleExecutable</key><string>firefox</string>\
<key>CFBundleIdentifier</key><string>invalid.betake.signed</string>\
<key>CFBundlePackageType</key><string>APPL</string>\
</dict></plist>\n";

#[cfg(target_os = "macos")]
const STRICT: [&str; 4] = ["--verify", "--deep", "--strict", "-vvvv"];

#[cfg(target_os = "macos")]
const ADDED_TO_THE_SEAL: &str = "file added: ";

#[cfg(target_os = "macos")]
fn codesign(arguments: &[&str], app: &Path) -> io::Result<bool> {
    Ok(std::process::Command::new("codesign")
        .args(arguments)
        .arg(app)
        .output()?
        .status
        .success())
}

#[cfg(target_os = "macos")]
fn added_to_the_seal(app: &Path) -> io::Result<Vec<PathBuf>> {
    let verified = std::process::Command::new("codesign")
        .args(STRICT)
        .arg(app)
        .output()?;
    Ok(String::from_utf8_lossy(&verified.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix(ADDED_TO_THE_SEAL))
        .map(PathBuf::from)
        .collect())
}

#[cfg(target_os = "macos")]
fn signed_app(root: &Path) -> io::Result<PathBuf> {
    let app = root.join("Signed.app");
    let macos = app.join("Contents/MacOS");
    fs::create_dir_all(&macos)?;
    fs::create_dir_all(app.join("Contents/Resources"))?;
    for name in ["firefox", "XUL"] {
        fs::copy("/usr/bin/true", macos.join(name))?;
    }
    fs::write(app.join("Contents/Resources/omni.ja"), "omni")?;
    fs::write(app.join("Contents/Info.plist"), SIGNED_INFO)?;
    if !codesign(&["--force", "--deep", "--sign", "-"], &app)? {
        return Err(io::Error::other("codesign could not sign the test app"));
    }
    Ok(app)
}

#[cfg(target_os = "macos")]
#[test]
fn the_cached_copy_keeps_the_seal_and_the_install_adds_only_its_policies() {
    let scratch = scratch().unwrap();
    let app = signed_app(scratch.path()).unwrap();
    let home = scratch.path().join("home");
    let (copy, install) = (app_copy(&home), home.join("install"));
    assert!(app.join("Contents/_CodeSignature/CodeResources").is_file());
    assert!(codesign(&STRICT, &app).unwrap());

    prepare_launch_install(
        &OwnerOnlyFiles,
        &app,
        &install,
        &policies_document(&["-DisableAppUpdate", "true"]).unwrap(),
        Platform::Macos,
        Some(&copy),
    )
    .unwrap();

    let added = fs::canonicalize(install.join(Platform::Macos.distribution()))
        .unwrap()
        .join(POLICIES);
    assert!(codesign(&STRICT, &copy).unwrap());
    assert!(!codesign(&STRICT, &install).unwrap());
    assert_eq!(vec![added.clone()], added_to_the_seal(&install).unwrap());
    for name in [
        "Contents/MacOS/firefox",
        "Contents/MacOS/XUL",
        "Contents/_CodeSignature/CodeResources",
    ] {
        let signed = fs::read(app.join(name)).unwrap();
        assert_eq!(signed, fs::read(copy.join(name)).unwrap(), "{name}");
        assert_eq!(signed, fs::read(install.join(name)).unwrap(), "{name}");
        assert_eq!(
            fs::metadata(app.join(name)).unwrap().permissions().mode(),
            fs::metadata(install.join(name))
                .unwrap()
                .permissions()
                .mode(),
            "{name}"
        );
    }
    fs::remove_file(&added).unwrap();
    assert!(codesign(&STRICT, &install).unwrap());
    make_removable(scratch.path()).unwrap();
    scratch.remove();
}
