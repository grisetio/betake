use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use betake_registry::Installed;

use crate::run::{FAILURE_STATUS, USAGE_STATUS, print};
use crate::skill::render_skill;

pub const SKILL_COMMAND: &str = "skill";
pub const AGENT_SKILL_ROOTS: [&str; 2] = [".claude", ".codex"];
pub(crate) const NIX_STORE_PREFIX: &str = "/nix/store";
pub const SKILL_HELP: &str = "Usage:\n  betake skill [--out PATH] [--install]\n  betake help [COMMAND...]\n\nMaintenance commands:\n  betake skill [--out PATH] [--install]\n      Render SKILL.md to stdout, write it atomically to PATH, or install it into detected agent skill directories under HOME.\n";

static WRITE_SEQUENCE: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillTarget {
    Stdout,
    Out(PathBuf),
    Install,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SkillArgError {
    #[error("unrecognized option: {0}")]
    UnrecognizedOption(String),
    #[error("option used more than once: {0}")]
    RepeatedOption(String),
    #[error("option requires a value: {0}")]
    OptionWithoutValue(String),
    #[error("--out and --install cannot be used together")]
    ConflictingOptions,
    #[error("positional arguments do not match the command syntax")]
    Positionals,
}

pub fn parse_skill_args(tokens: &[String]) -> Result<SkillTarget, SkillArgError> {
    let mut out_path: Option<PathBuf> = None;
    let mut install = false;
    let mut rest = tokens.iter().map(String::as_str);
    while let Some(token) = rest.next() {
        match token {
            "--out" => {
                if out_path.is_some() {
                    return Err(SkillArgError::RepeatedOption("--out".to_owned()));
                }
                let Some(value) = rest.next() else {
                    return Err(SkillArgError::OptionWithoutValue("--out".to_owned()));
                };
                if value.is_empty() || value.starts_with('-') {
                    return Err(SkillArgError::OptionWithoutValue("--out".to_owned()));
                }
                out_path = Some(PathBuf::from(value));
            }
            "--install" => {
                if install {
                    return Err(SkillArgError::RepeatedOption("--install".to_owned()));
                }
                install = true;
            }
            other if other.starts_with('-') => {
                return Err(SkillArgError::UnrecognizedOption(other.to_owned()));
            }
            _ => return Err(SkillArgError::Positionals),
        }
    }
    match (out_path, install) {
        (Some(_), true) => Err(SkillArgError::ConflictingOptions),
        (Some(path), false) => Ok(SkillTarget::Out(path)),
        (None, true) => Ok(SkillTarget::Install),
        (None, false) => Ok(SkillTarget::Stdout),
    }
}

pub fn skill_file_in(home: &Path, agent_dir: &str) -> PathBuf {
    home.join(agent_dir)
        .join("skills")
        .join("betake")
        .join("SKILL.md")
}

pub fn detected_skill_targets(home: &Path) -> Vec<PathBuf> {
    let mut targets: Vec<PathBuf> = AGENT_SKILL_ROOTS
        .iter()
        .filter(|root| home.join(root).is_dir())
        .map(|root| skill_file_in(home, root))
        .collect();
    if targets.is_empty() {
        targets.push(skill_file_in(home, AGENT_SKILL_ROOTS[0]));
    }
    targets
}

pub fn externally_managed_skill_target(path: &Path) -> Option<PathBuf> {
    for (depth, ancestor) in path.ancestors().take(4).enumerate() {
        let Ok(meta) = fs::symlink_metadata(ancestor) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            let target = fs::canonicalize(ancestor)
                .ok()
                .or_else(|| fs::read_link(ancestor).ok())?;
            if target.starts_with(NIX_STORE_PREFIX)
                || fs::metadata(&target)
                    .is_ok_and(|target_meta| target_meta.permissions().readonly())
            {
                return Some(target);
            }
        } else if depth > 0 && meta.is_dir() && meta.permissions().readonly() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

pub fn write_atomic(path: &Path, contents: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let name = path
        .file_name()
        .and_then(|file_name| file_name.to_str())
        .unwrap_or("SKILL.md");
    let seq = WRITE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temporary = parent.join(format!(".{name}.tmp.{}.{seq}", std::process::id()));
    let result = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(contents)?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

pub fn run_skill_with(
    tokens: &[String],
    installed: Installed,
    home: Option<OsString>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let target = match parse_skill_args(tokens) {
        Ok(target) => target,
        Err(error) => {
            let _ = writeln!(err, "betake: error: {error}");
            return USAGE_STATUS;
        }
    };
    let content = render_skill(installed);
    match target {
        SkillTarget::Stdout => print(out, &content),
        SkillTarget::Out(path) => match write_atomic(&path, content.as_bytes()) {
            Ok(()) => print(out, &format!("{}\n", path.display())),
            Err(error) => {
                let _ = writeln!(err, "betake: cannot write {}: {error}", path.display());
                FAILURE_STATUS
            }
        },
        SkillTarget::Install => {
            let Some(home) = home.filter(|value| !value.is_empty()) else {
                let _ = writeln!(
                    err,
                    "betake: HOME is not set; set HOME or run betake skill --out PATH"
                );
                return FAILURE_STATUS;
            };
            let targets = detected_skill_targets(Path::new(&home));
            let mut written = String::new();
            for path in targets {
                if let Some(target) = externally_managed_skill_target(&path) {
                    written.push_str(&format!(
                        "skipped {} (externally managed at {})\n",
                        path.display(),
                        target.display()
                    ));
                    continue;
                }
                if let Err(error) = write_atomic(&path, content.as_bytes()) {
                    let _ = writeln!(err, "betake: cannot write {}: {error}", path.display());
                    return FAILURE_STATUS;
                }
                written.push_str(&format!("{}\n", path.display()));
            }
            print(out, &written)
        }
    }
}

pub fn run_skill(
    tokens: &[String],
    installed: Installed,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    run_skill_with(tokens, installed, std::env::var_os("HOME"), out, err)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use betake_registry::Installed;

    use super::{
        SkillArgError, SkillTarget, detected_skill_targets, parse_skill_args, run_skill_with,
    };
    use crate::skill::render_skill;

    static SCRATCHES: AtomicUsize = AtomicUsize::new(0);

    fn scratch(name: &str) -> PathBuf {
        let id = SCRATCHES.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "betake-skill-cmd-{name}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn skill_args_parse_and_reject_conflicts() {
        assert_eq!(Ok(SkillTarget::Stdout), parse_skill_args(&[]));
        assert_eq!(
            Ok(SkillTarget::Out(PathBuf::from("/tmp/SKILL.md"))),
            parse_skill_args(&["--out".to_owned(), "/tmp/SKILL.md".to_owned()])
        );
        assert_eq!(
            Ok(SkillTarget::Install),
            parse_skill_args(&["--install".to_owned()])
        );
        assert_eq!(
            Err(SkillArgError::ConflictingOptions),
            parse_skill_args(&[
                "--out".to_owned(),
                "/tmp/SKILL.md".to_owned(),
                "--install".to_owned()
            ])
        );
        assert_eq!(
            Err(SkillArgError::OptionWithoutValue("--out".to_owned())),
            parse_skill_args(&["--out".to_owned()])
        );
        assert_eq!(
            Err(SkillArgError::UnrecognizedOption("--bogus".to_owned())),
            parse_skill_args(&["--bogus".to_owned()])
        );
    }

    #[test]
    fn skill_out_writes_atomically_and_creates_parents() {
        let root = scratch("out");
        let dest = root.join("nested/dir/SKILL.md");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let status = run_skill_with(
            &["--out".to_owned(), dest.display().to_string()],
            Installed::SIGNED_IN,
            None,
            &mut out,
            &mut err,
        );
        assert_eq!(0, status);
        assert!(err.is_empty());
        assert_eq!(
            format!("{}\n", dest.display()),
            String::from_utf8(out).unwrap()
        );
        assert_eq!(
            render_skill(Installed::SIGNED_IN),
            fs::read_to_string(&dest).unwrap()
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn skill_install_targets_detected_agent_directories_or_defaults_to_claude() {
        let root = scratch("install-default");
        assert_eq!(
            vec![root.join(".claude/skills/betake/SKILL.md")],
            detected_skill_targets(&root)
        );
        let mut out = Vec::new();
        let mut err = Vec::new();
        let status = run_skill_with(
            &["--install".to_owned()],
            Installed::SIGNED_IN,
            Some(OsString::from(&root)),
            &mut out,
            &mut err,
        );
        assert_eq!(0, status);
        assert!(err.is_empty());
        let claude_skill = root.join(".claude/skills/betake/SKILL.md");
        assert_eq!(
            format!("{}\n", claude_skill.display()),
            String::from_utf8(out).unwrap()
        );
        assert_eq!(
            render_skill(Installed::SIGNED_IN),
            fs::read_to_string(&claude_skill).unwrap()
        );

        fs::create_dir_all(root.join(".codex")).unwrap();
        let mut out_both = Vec::new();
        let mut err_both = Vec::new();
        let status = run_skill_with(
            &["--install".to_owned()],
            Installed::SIGNED_IN,
            Some(OsString::from(&root)),
            &mut out_both,
            &mut err_both,
        );
        assert_eq!(0, status);
        let codex_skill = root.join(".codex/skills/betake/SKILL.md");
        assert_eq!(
            format!("{}\n{}\n", claude_skill.display(), codex_skill.display()),
            String::from_utf8(out_both).unwrap()
        );
        assert_eq!(
            render_skill(Installed::SIGNED_IN),
            fs::read_to_string(&codex_skill).unwrap()
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn skill_install_skips_externally_managed_symlinks_and_writes_remaining_targets() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let root = scratch("install-managed");
        let home = root.join("home");
        let ro_store = root.join("ro-store");
        fs::create_dir_all(&ro_store).unwrap();
        let ro_skill = ro_store.join("SKILL.md");
        fs::write(&ro_skill, "managed skill").unwrap();
        fs::set_permissions(&ro_skill, fs::Permissions::from_mode(0o444)).unwrap();
        fs::set_permissions(&ro_store, fs::Permissions::from_mode(0o555)).unwrap();

        let claude_skill = home.join(".claude/skills/betake/SKILL.md");
        fs::create_dir_all(claude_skill.parent().unwrap()).unwrap();
        symlink(&ro_skill, &claude_skill).unwrap();
        fs::create_dir_all(home.join(".codex")).unwrap();

        let mut out = Vec::new();
        let mut err = Vec::new();
        let status = run_skill_with(
            &["--install".to_owned()],
            Installed::SIGNED_IN,
            Some(OsString::from(&home)),
            &mut out,
            &mut err,
        );
        assert_eq!(0, status, "stderr: {}", String::from_utf8_lossy(&err));
        assert!(err.is_empty());
        let stdout = String::from_utf8(out).unwrap();
        assert!(stdout.contains("skipped "));
        assert!(stdout.contains("externally managed"));
        let codex_skill = home.join(".codex/skills/betake/SKILL.md");
        assert!(stdout.contains(&codex_skill.display().to_string()));
        assert_eq!("managed skill", fs::read_to_string(&claude_skill).unwrap());
        assert_eq!(
            render_skill(Installed::SIGNED_IN),
            fs::read_to_string(&codex_skill).unwrap()
        );

        let nix_home = root.join("nix-home");
        let nix_link = nix_home.join(".claude/skills/betake/SKILL.md");
        fs::create_dir_all(nix_link.parent().unwrap()).unwrap();
        symlink(
            "/nix/store/00000000000000000000000000000000-betake/SKILL.md",
            &nix_link,
        )
        .unwrap();
        let mut out_nix = Vec::new();
        let mut err_nix = Vec::new();
        let status_nix = run_skill_with(
            &["--install".to_owned()],
            Installed::SIGNED_IN,
            Some(OsString::from(&nix_home)),
            &mut out_nix,
            &mut err_nix,
        );
        assert_eq!(0, status_nix);
        assert!(
            String::from_utf8(out_nix)
                .unwrap()
                .contains("externally managed")
        );

        fs::set_permissions(&ro_store, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&ro_skill, fs::Permissions::from_mode(0o644)).unwrap();
        fs::remove_dir_all(&root).unwrap();
    }
}
