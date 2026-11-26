use std::io;
use std::path::PathBuf;

use crate::environment::Variable;
use crate::python;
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
    for name in LEFTOVER_CREDENTIAL_FILES {
        match std::fs::remove_file(python::joined(data_dir.path(), &[name])) {
            Ok(()) => {}
            Err(missing) if missing.kind() == io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(LeftoverError::NotWritable {
                    data_dir: data_dir.path().to_path_buf(),
                    source,
                });
            }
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
}
