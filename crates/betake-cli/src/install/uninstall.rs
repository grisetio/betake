use std::ffi::OsString;
use std::fs::{self, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use betake_client::install_config::InstallConfig;

use crate::install::launchd::{
    BROKER_LABEL, SECURITY_WATCH_LABEL, bootout_agent, broker_plist_path, security_watch_plist_path,
};
use crate::install::{
    InstallArgError, InstallError, InstallPaths, OPTIONAL_TAILNET_BINARY, REQUIRED_BINARIES,
    install_paths_from_env, is_our_broker_plist, remove_file_if_present, report, resolve_bin_dir,
    socket_is_listening,
};
use crate::run::USAGE_STATUS;
use crate::skill_cmd::{
    AGENT_SKILL_ROOTS, NIX_STORE_PREFIX, externally_managed_skill_target, skill_file_in,
};

pub const UNINSTALL_COMMAND: &str = "uninstall";
pub const UNINSTALL_HELP: &str = "Usage:\n  betake uninstall [--purge] [--no-service]\n  betake help [COMMAND...]\n\nMaintenance commands:\n  betake uninstall [--purge] [--no-service]\n      Unload and remove the LaunchAgents, install.json, and the SKILL.md files that betake skill --install wrote, keeping the profile; --purge also deletes the profile, the downloaded browser and add-ons, and the runtime directory.\n";
const OWNER_ACCESS: u32 = 0o700;
const SHELL_SAFE: &str = "/._-+@%:,=";
const OPTIONAL_LAB_BINARIES: [&str; 4] = [
    "betake-chrome-adapter",
    "betake-webkit-adapter",
    "betake-lab-init",
    "betake-lab-proxy",
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UninstallOptions {
    pub purge: bool,
    pub no_service: bool,
}

pub fn parse_uninstall_args(tokens: &[String]) -> Result<UninstallOptions, InstallArgError> {
    let mut options = UninstallOptions::default();
    for token in tokens {
        let seen = match token.as_str() {
            "--purge" => &mut options.purge,
            "--no-service" => &mut options.no_service,
            other if other.starts_with('-') => {
                return Err(InstallArgError::UnrecognizedOption(other.to_owned()));
            }
            _ => return Err(InstallArgError::Positionals),
        };
        if *seen {
            return Err(InstallArgError::RepeatedOption(token.clone()));
        }
        *seen = true;
    }
    Ok(options)
}

fn remove_agent_skills(home: &Path, lines: &mut Vec<String>) -> Result<(), InstallError> {
    for root in AGENT_SKILL_ROOTS {
        let path = skill_file_in(home, root);
        if fs::symlink_metadata(&path).is_err() {
            continue;
        }
        if let Some(target) = externally_managed_skill_target(&path) {
            lines.push(format!(
                "skipped {} (externally managed at {})",
                path.display(),
                target.display()
            ));
            continue;
        }
        if remove_file_if_present(&path)? {
            lines.push(format!("removed {}", path.display()));
        }
        if let Some(parent) = path.parent() {
            let _ = fs::remove_dir(parent);
        }
    }
    Ok(())
}

fn grant_owner_access(dir: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    if !meta.file_type().is_dir() {
        return Ok(());
    }
    let mode = meta.permissions().mode();
    fs::set_permissions(dir, Permissions::from_mode(mode | OWNER_ACCESS))?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            grant_owner_access(&entry.path())?;
        }
    }
    Ok(())
}

fn strip_macos_acls(dir: &Path) {
    if cfg!(target_os = "macos")
        && fs::symlink_metadata(dir).is_ok_and(|meta| meta.file_type().is_dir())
    {
        let _ = Command::new("/bin/chmod")
            .arg("-RN")
            .arg(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn purge_dir(path: &Path) -> Result<bool, InstallError> {
    let purge_error = |source| InstallError::Purge {
        path: path.to_path_buf(),
        source,
    };
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            grant_owner_access(path).map_err(purge_error)?;
            strip_macos_acls(path);
            fs::remove_dir_all(path).map_err(purge_error)?;
            Ok(true)
        }
        Err(source) => Err(purge_error(source)),
    }
}

pub(crate) fn shell_word(path: &Path) -> String {
    let text = path.display().to_string();
    if !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || SHELL_SAFE.contains(c))
    {
        return text;
    }
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn program_lines(bin_dir: &Path) -> Vec<String> {
    let (in_store, loose): (Vec<PathBuf>, Vec<PathBuf>) = std::iter::once("betake")
        .chain(REQUIRED_BINARIES)
        .chain([OPTIONAL_TAILNET_BINARY])
        .chain(OPTIONAL_LAB_BINARIES)
        .map(|name| bin_dir.join(name))
        .filter(|path| fs::symlink_metadata(path).is_ok())
        .partition(|path| {
            fs::canonicalize(path).is_ok_and(|target| target.starts_with(NIX_STORE_PREFIX))
        });
    let mut lines = Vec::new();
    if !loose.is_empty() {
        let words: Vec<String> = loose.iter().map(|path| shell_word(path)).collect();
        lines.push(format!(
            "next: remove the programs with rm -f {}",
            words.join(" ")
        ));
    }
    if !in_store.is_empty() {
        lines.push(format!(
            "next: remove betake from your Nix profile or configuration; its programs live in {NIX_STORE_PREFIX}"
        ));
    }
    lines
}

pub fn execute_uninstall(
    options: UninstallOptions,
    paths: &InstallPaths,
    bin_dir: &Path,
) -> Result<String, InstallError> {
    let mut candidate_sockets = vec![paths.socket_path.clone()];
    if let Ok(config) = InstallConfig::read(&paths.config_path) {
        let configured = PathBuf::from(config.socket_path);
        if configured != paths.socket_path {
            candidate_sockets.push(configured);
        }
    }
    if !is_our_broker_plist(&paths.home) {
        for socket_path in candidate_sockets {
            if socket_is_listening(&socket_path) {
                return Err(InstallError::ExternalBrokerListeningForUninstall { socket_path });
            }
        }
    }

    let mut lines = Vec::new();
    if cfg!(target_os = "macos") && !options.no_service {
        bootout_agent(BROKER_LABEL);
        bootout_agent(SECURITY_WATCH_LABEL);
        lines.push("unloaded launchd agents".to_owned());
    }
    for plist in [
        broker_plist_path(&paths.home),
        security_watch_plist_path(&paths.home),
    ] {
        if remove_file_if_present(&plist)? {
            lines.push(format!("removed {}", plist.display()));
        }
    }
    if remove_file_if_present(&paths.config_path)? {
        lines.push(format!("removed {}", paths.config_path.display()));
    }
    remove_agent_skills(&paths.home, &mut lines)?;
    if options.purge {
        for dir in [
            paths.data_dir.clone(),
            paths
                .runtime_dir
                .parent()
                .map_or_else(|| paths.runtime_dir.clone(), Path::to_path_buf),
            paths.support_dir.clone(),
        ] {
            if purge_dir(&dir)? {
                lines.push(format!("purged {}", dir.display()));
            }
        }
    } else {
        lines.push(format!(
            "kept profile data at {} (pass --purge to remove)",
            paths.data_dir.display()
        ));
    }
    lines.extend(program_lines(bin_dir));
    Ok(format!("{}\n", lines.join("\n")))
}

pub fn run_uninstall_with(
    tokens: &[String],
    env: &dyn Fn(&str) -> Option<OsString>,
    bin_dir: &Path,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let options = match parse_uninstall_args(tokens) {
        Ok(options) => options,
        Err(error) => {
            let _ = writeln!(err, "betake: error: {error}");
            return USAGE_STATUS;
        }
    };
    let outcome = install_paths_from_env(env, UNINSTALL_COMMAND)
        .and_then(|paths| execute_uninstall(options, &paths, bin_dir));
    report(outcome, out, err)
}

pub fn run_uninstall(tokens: &[String], out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    run_uninstall_with(
        tokens,
        &|name| std::env::var_os(name),
        &resolve_bin_dir(),
        out,
        err,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{UninstallOptions, parse_uninstall_args, run_uninstall_with, shell_word};
    use crate::install::launchd::{broker_plist_path, security_watch_plist_path};
    use crate::install::{InstallArgError, InstallPaths, REQUIRED_BINARIES};

    static SCRATCHES: AtomicUsize = AtomicUsize::new(0);

    fn scratch(name: &str) -> PathBuf {
        let id = SCRATCHES.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "betake-uninstall-{name}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn write_file(path: &Path, contents: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn installed_home(root: &Path) -> (PathBuf, InstallPaths) {
        let home = root.join("home");
        let paths = InstallPaths::for_home(&home);
        write_file(&paths.config_path, "{}");
        write_file(&broker_plist_path(&home), "plist");
        write_file(&security_watch_plist_path(&home), "plist");
        write_file(&paths.data_dir.join("profile/prefs.js"), "prefs");
        write_file(&paths.runtime_dir.join("state"), "state");
        write_file(&paths.assets_dir.join("firefox/application.ini"), "ini");
        (home, paths)
    }

    fn uninstall(
        tokens: &[&str],
        vars: &HashMap<&str, OsString>,
        bin_dir: &Path,
    ) -> (u8, String, String) {
        let tokens: Vec<String> = tokens.iter().map(|token| (*token).to_owned()).collect();
        let env = |name: &str| vars.get(name).cloned();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let status = run_uninstall_with(&tokens, &env, bin_dir, &mut out, &mut err);
        (
            status,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    #[test]
    fn uninstall_args_accept_purge_and_no_service_once() {
        assert_eq!(Ok(UninstallOptions::default()), parse_uninstall_args(&[]));
        assert_eq!(
            Ok(UninstallOptions {
                purge: true,
                no_service: true,
            }),
            parse_uninstall_args(&["--no-service".to_owned(), "--purge".to_owned()])
        );
        assert_eq!(
            Err(InstallArgError::UnrecognizedOption("--bogus".to_owned())),
            parse_uninstall_args(&["--bogus".to_owned()])
        );
        assert_eq!(
            Err(InstallArgError::Positionals),
            parse_uninstall_args(&["extra".to_owned()])
        );
        assert_eq!(
            Err(InstallArgError::RepeatedOption("--purge".to_owned())),
            parse_uninstall_args(&["--purge".to_owned(), "--purge".to_owned()])
        );
    }

    #[test]
    fn uninstall_removes_services_config_and_written_skills_but_keeps_managed_skills_and_profile() {
        let root = scratch("skills");
        let (home, paths) = installed_home(&root);
        let claude_skill = home.join(".claude/skills/betake/SKILL.md");
        write_file(&claude_skill, "skill");
        let codex_skill = home.join(".codex/skills/betake/SKILL.md");
        fs::create_dir_all(codex_skill.parent().unwrap()).unwrap();
        symlink(
            "/nix/store/00000000000000000000000000000000-betake/SKILL.md",
            &codex_skill,
        )
        .unwrap();
        let bin_dir = root.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();

        let mut vars: HashMap<&str, OsString> = HashMap::new();
        vars.insert("HOME", OsString::from(&home));
        let (status, out, err) = uninstall(&["--no-service"], &vars, &bin_dir);

        assert_eq!(0, status, "stderr: {err}");
        assert_eq!("", err);
        for removed in [
            broker_plist_path(&home),
            security_watch_plist_path(&home),
            paths.config_path.clone(),
            claude_skill.clone(),
        ] {
            assert!(fs::symlink_metadata(&removed).is_err(), "{removed:?}");
            assert!(out.contains(&format!("removed {}\n", removed.display())));
        }
        assert!(!home.join(".claude/skills/betake").exists());
        assert!(home.join(".claude/skills").is_dir());
        assert!(fs::symlink_metadata(&codex_skill).is_ok());
        assert!(out.contains(&format!(
            "skipped {} (externally managed at /nix/store/",
            codex_skill.display()
        )));
        assert!(out.contains(&format!(
            "kept profile data at {} (pass --purge to remove)",
            paths.data_dir.display()
        )));
        assert!(paths.data_dir.join("profile/prefs.js").exists());
        assert!(paths.assets_dir.exists());
        assert!(!out.contains("next:"));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn uninstall_purge_removes_read_only_profile_dirs_and_names_programs_to_delete() {
        let root = scratch("purge");
        let (home, paths) = installed_home(&root);
        let locked = paths
            .data_dir
            .join("firefox-profile-home/Library/Application Support");
        write_file(&locked.join("Firefox/profiles.ini"), "ini");
        fs::set_permissions(&locked, Permissions::from_mode(0o500)).unwrap();
        let bin_dir = root.join("local bin");
        for name in std::iter::once("betake").chain(REQUIRED_BINARIES) {
            write_file(&bin_dir.join(name), "#!/bin/sh\n");
        }

        let mut vars: HashMap<&str, OsString> = HashMap::new();
        vars.insert("HOME", OsString::from(&home));
        let (status, out, err) = uninstall(&["--purge", "--no-service"], &vars, &bin_dir);

        assert_eq!(0, status, "stderr: {err}");
        for purged in [
            paths.data_dir.clone(),
            paths.runtime_dir.parent().unwrap().to_path_buf(),
            paths.support_dir.clone(),
        ] {
            assert!(!purged.exists(), "{purged:?}");
            assert!(out.contains(&format!("purged {}\n", purged.display())));
        }
        assert!(!paths.assets_dir.exists());
        let words: Vec<String> = std::iter::once("betake")
            .chain(REQUIRED_BINARIES)
            .map(|name| shell_word(&bin_dir.join(name)))
            .collect();
        assert!(out.ends_with(&format!(
            "next: remove the programs with rm -f {}\n",
            words.join(" ")
        )));
        assert!(words.iter().all(|word| word.starts_with('\'')));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn uninstall_refuses_externally_managed_environment_without_touching_files() {
        let root = scratch("managed");
        let (home, paths) = installed_home(&root);
        let mut vars: HashMap<&str, OsString> = HashMap::new();
        vars.insert("HOME", OsString::from(&home));
        vars.insert("BETAKE_DATA_DIR", OsString::from(&paths.data_dir));

        let (status, out, err) = uninstall(&["--purge", "--no-service"], &vars, &root);

        assert_eq!(1, status);
        assert_eq!("", out);
        assert_eq!(
            "betake: betake is already managed by environment (BETAKE_DATA_DIR); unset those variables or manage this installation through your system configuration instead of betake uninstall\n",
            err
        );
        assert!(paths.config_path.exists());
        assert!(broker_plist_path(&home).exists());
        assert!(paths.data_dir.exists());

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn uninstall_refuses_install_config_linked_into_nix_store_without_touching_files() {
        let root = scratch("nix-store-config");
        let (home, paths) = installed_home(&root);
        fs::remove_file(&paths.config_path).unwrap();
        symlink(
            "/nix/store/00000000000000000000000000000000-home-manager-files/Library/Application Support/betake/install.json",
            &paths.config_path,
        )
        .unwrap();
        let mut vars: HashMap<&str, OsString> = HashMap::new();
        vars.insert("HOME", OsString::from(&home));

        let (status, out, err) = uninstall(&["--purge", "--no-service"], &vars, &root);

        assert_eq!(1, status);
        assert_eq!("", out);
        assert_eq!(
            format!(
                "betake: betake is managed by your Nix or Home Manager configuration ({} links into /nix/store); change that configuration instead of running betake uninstall\n",
                paths.config_path.display()
            ),
            err
        );
        assert!(fs::symlink_metadata(&paths.config_path).is_ok());
        assert!(broker_plist_path(&home).exists());
        assert!(paths.data_dir.exists());
        assert!(paths.assets_dir.exists());

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn shell_word_quotes_only_paths_that_need_it() {
        assert_eq!(
            "/Users/a/.local/bin/betake",
            shell_word(Path::new("/Users/a/.local/bin/betake"))
        );
        assert_eq!(
            r"'/Users/it'\''s me/bin/betake'",
            shell_word(Path::new("/Users/it's me/bin/betake"))
        );
    }

    #[test]
    fn purge_error_quotes_paths_with_spaces_and_orders_chmod_steps() {
        let error = super::InstallError::Purge {
            path: PathBuf::from("/Users/a/Library/Application Support/betake"),
            source: std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied"),
        };
        let message = error.to_string();
        assert!(
            message.contains(
                "run chmod -R u+rwx '/Users/a/Library/Application Support/betake' && /bin/chmod -RN '/Users/a/Library/Application Support/betake'"
            ),
            "unexpected purge error: {message}"
        );
    }

    #[test]
    fn program_lines_includes_shipped_lab_binaries_when_present() {
        let root = scratch("lab-bins");
        let bin_dir = root.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        for name in [
            "betake",
            "betake-broker",
            "betake-chrome-adapter",
            "betake-lab-proxy",
        ] {
            fs::write(bin_dir.join(name), b"").unwrap();
        }
        let lines = super::program_lines(&bin_dir);
        assert_eq!(1, lines.len());
        assert!(lines[0].contains("betake-chrome-adapter"));
        assert!(lines[0].contains("betake-lab-proxy"));
        assert!(!lines[0].contains("betake-webkit-adapter"));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn grant_owner_access_does_not_follow_top_level_symlink() {
        let root = scratch("symlink-guard");
        let target = root.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::set_permissions(&target, Permissions::from_mode(0o500)).unwrap();
        let link = root.join("link");
        symlink(&target, &link).unwrap();

        super::grant_owner_access(&link).unwrap();

        let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(0o500, mode);
        fs::set_permissions(&target, Permissions::from_mode(0o700)).unwrap();
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn purge_dir_clears_macos_deny_delete_acl() {
        let root = scratch("macos-acl");
        let locked = root.join("profile");
        let child = locked.join("Library");
        fs::create_dir_all(&child).unwrap();
        fs::write(child.join("state"), b"x").unwrap();
        let status = std::process::Command::new("/bin/chmod")
            .args(["+a", "everyone deny delete"])
            .arg(&child)
            .status()
            .unwrap();
        assert!(status.success());

        assert!(super::purge_dir(&locked).unwrap());
        assert!(!locked.exists());
        fs::remove_dir_all(&root).unwrap();
    }
}
