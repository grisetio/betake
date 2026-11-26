use std::io;
use std::path::{Path, PathBuf};

use rustix::io::Errno;

use crate::launch::{LaunchError, Platform};

fn is_file(path: &Path) -> Result<bool, LaunchError> {
    match std::fs::metadata(path) {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(error) if is_absent(&error) => Ok(false),
        Err(source) => Err(LaunchError::OsAt {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn is_absent(error: &io::Error) -> bool {
    error.raw_os_error().is_some_and(|number| {
        [Errno::NOENT, Errno::NOTDIR, Errno::BADF, Errno::LOOP]
            .iter()
            .any(|errno| errno.raw_os_error() == number)
    })
}

pub fn find_app(browser_dir: &Path, platform: Platform) -> Result<PathBuf, LaunchError> {
    if is_file(&platform.executable(browser_dir))? {
        return Ok(browser_dir.to_path_buf());
    }
    let mut apps = Vec::new();
    for entry in std::fs::read_dir(browser_dir)
        .into_iter()
        .flatten()
        .flatten()
    {
        let candidate = entry.path();
        if platform.names_an_app(&entry.file_name()) && is_file(&platform.executable(&candidate))? {
            apps.push(candidate);
        }
    }
    match <[PathBuf; 1]>::try_from(apps) {
        Ok([app]) => Ok(app),
        Err(_) => Err(LaunchError::failed(format!(
            "expected one Firefox app in {}",
            browser_dir.display()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::find_app;
    use crate::launch::{LaunchError, LaunchFailureCause, Platform, classify_launch_failure};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_browser_directory_without_search_permission_is_denied_at_its_executable() {
        let root = std::env::temp_dir().join(format!("betake-app-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let browser_dir = root.join("browser");
        std::fs::create_dir_all(&browser_dir).unwrap();
        std::fs::write(browser_dir.join("firefox"), b"").unwrap();
        std::fs::set_permissions(&browser_dir, std::fs::Permissions::from_mode(0o600)).unwrap();

        let reachable = std::fs::metadata(browser_dir.join("firefox")).is_ok();

        let found = find_app(&browser_dir, Platform::Linux);

        std::fs::set_permissions(&browser_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        if reachable {
            return;
        }
        let refused = found.unwrap_err();
        assert_eq!(
            LaunchFailureCause::PermissionDenied,
            classify_launch_failure(&refused)
        );
        assert!(
            matches!(&refused, LaunchError::OsAt { path, .. } if *path == browser_dir.join("firefox"))
        );
    }
}
