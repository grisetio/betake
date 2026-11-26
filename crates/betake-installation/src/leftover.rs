use std::io;
use std::path::PathBuf;

use rustix::fs::{AtFlags, CWD, Mode, OFlags, fstat, openat, unlinkat};
use rustix::io::Errno;
use rustix::process::geteuid;

use crate::environment::Variable;
use crate::settings::DataDir;

pub const LEFTOVER_CREDENTIAL_FILES: [&str; 2] =
    ["admin.credential", "administrator-authority.json"];

#[derive(Debug, thiserror::Error)]
pub enum LeftoverError {
    #[error(
        "{} must hold a directory the broker can write: {}",
        Variable::DataDir,
        .data_dir.display()
    )]
    NotWritable {
        data_dir: PathBuf,
        #[source]
        source: io::Error,
    },
}

pub fn remove_leftover_credentials(data_dir: &DataDir) -> Result<(), LeftoverError> {
    let refused = |errno: Errno| LeftoverError::NotWritable {
        data_dir: data_dir.path().to_path_buf(),
        source: errno.into(),
    };
    let directory = match openat(
        CWD,
        data_dir.path(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(directory) => directory,
        Err(Errno::NOENT) => return Ok(()),
        Err(errno) => return Err(refused(errno)),
    };
    if fstat(&directory).map_err(refused)?.st_uid != geteuid().as_raw() {
        return Err(refused(Errno::PERM));
    }
    for name in LEFTOVER_CREDENTIAL_FILES {
        match unlinkat(&directory, name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => {}
            Err(errno) => return Err(refused(errno)),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::{LEFTOVER_CREDENTIAL_FILES, remove_leftover_credentials};
    use crate::prepare::tests::settings_under;
    use crate::{Environment, FirefoxSettings, Sources};

    #[test]
    fn a_data_directory_the_broker_cannot_write_is_refused_in_one_line() {
        let root = std::env::temp_dir().join(format!("betake-leftover-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let data_dir = root.join("data");
        fs::create_dir_all(&data_dir).unwrap();
        for name in LEFTOVER_CREDENTIAL_FILES {
            fs::write(data_dir.join(name), b"leftover\n").unwrap();
        }
        fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o500)).unwrap();
        let writable = fs::write(data_dir.join("probe"), b"").is_ok();

        let settings = settings_under(&root, "");

        let removed = remove_leftover_credentials(&settings.data_dir);
        let left: Vec<bool> = LEFTOVER_CREDENTIAL_FILES
            .iter()
            .map(|name| data_dir.join(name).exists())
            .collect();

        fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_dir_all(&root).unwrap();
        if writable {
            return;
        }
        assert_eq!(
            format!(
                "BETAKE_DATA_DIR must hold a directory the broker can write: {}",
                data_dir.display()
            ),
            removed.unwrap_err().to_string()
        );
        assert_eq!(vec![true, true], left);
    }

    #[test]
    fn a_linked_data_directory_is_refused_before_its_target_is_touched() {
        let root =
            std::env::temp_dir().join(format!("betake-leftover-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let target = root.join("elsewhere");
        fs::create_dir_all(&target).unwrap();
        for name in LEFTOVER_CREDENTIAL_FILES {
            fs::write(target.join(name), b"leftover\n").unwrap();
        }
        std::os::unix::fs::symlink(&target, root.join("data")).unwrap();

        let settings = settings_under(&root, "");

        let removed = remove_leftover_credentials(&settings.data_dir);
        let left: Vec<bool> = LEFTOVER_CREDENTIAL_FILES
            .iter()
            .map(|name| target.join(name).exists())
            .collect();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            format!(
                "BETAKE_DATA_DIR must hold a directory the broker can write: {}",
                root.join("data").display()
            ),
            removed.unwrap_err().to_string()
        );
        assert_eq!(vec![true, true], left);
    }

    #[test]
    fn a_data_directory_another_user_owns_is_refused_before_anything_in_it_is_removed() {
        use std::os::unix::fs::MetadataExt;

        let me = rustix::process::geteuid().as_raw();
        let Some(foreign) = ["/", "/etc", "/bin", "/nix"].into_iter().find(|path| {
            fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && meta.uid() != me)
        }) else {
            return;
        };
        let environment: Environment = [
            ("BETAKE_DATA_DIR", foreign),
            ("BETAKE_RUNTIME_DIR", "/nonexistent/betake/runtime"),
            (
                "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
                "/nonexistent/betake/browser",
            ),
        ]
        .into_iter()
        .collect();
        let sources = Sources::<()> {
            registrable_site: &|_| None,
            read_file: &|path| fs::read(path),
            load_identity: &|_| Err(String::new()),
            search_engines: &[],
        };
        let settings = FirefoxSettings::from_env(&environment, &sources).unwrap();

        assert_eq!(
            format!("BETAKE_DATA_DIR must hold a directory the broker can write: {foreign}"),
            remove_leftover_credentials(&settings.data_dir)
                .unwrap_err()
                .to_string()
        );
    }
}
