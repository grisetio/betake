use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

const LOW_SURROGATE_BASE: u16 = 0xdc00;
const LINK_BUDGET: usize = 40;

pub(crate) fn text_units(path: &Path) -> Vec<u16> {
    let mut units = Vec::new();
    let mut bytes = path.as_os_str().as_bytes();
    while !bytes.is_empty() {
        let (valid, rest) = match std::str::from_utf8(bytes) {
            Ok(text) => (text, &[][..]),
            Err(error) => {
                let (valid, rest) = bytes.split_at(error.valid_up_to());
                (std::str::from_utf8(valid).unwrap_or_default(), rest)
            }
        };
        units.extend(valid.encode_utf16());
        if let Some((&escaped, rest)) = rest.split_first() {
            units.push(LOW_SURROGATE_BASE + u16::from(escaped));
            bytes = rest;
        } else {
            bytes = rest;
        }
    }
    units
}

pub(crate) fn normalized(path: &Path) -> PathBuf {
    path.components().collect()
}

pub(crate) fn parent(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        Some(_) | None => Path::new("."),
    }
}

pub(crate) fn sibling(path: &Path, prefix: &str, suffix: &str) -> PathBuf {
    let mut name = OsString::from(prefix);
    name.push(path.file_name().unwrap_or(OsStr::new("")));
    name.push(suffix);
    path.with_file_name(name)
}

pub(crate) fn absolute(path: &Path) -> io::Result<PathBuf> {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut absolute = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::Prefix(_) | Component::CurDir => {}
            Component::RootDir | Component::Normal(_) => absolute.push(component),
            Component::ParentDir => {
                absolute.pop();
            }
        }
    }
    Ok(absolute)
}

pub(crate) fn resolved(path: &Path) -> io::Result<PathBuf> {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut resolved = PathBuf::new();
    follow(&mut resolved, &joined, &mut LINK_BUDGET.clone());
    Ok(resolved)
}

fn follow(resolved: &mut PathBuf, rest: &Path, budget: &mut usize) {
    for component in rest.components() {
        match component {
            Component::Prefix(_) | Component::CurDir => {}
            Component::RootDir => *resolved = PathBuf::from(component.as_os_str()),
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(name) => {
                let candidate = resolved.join(name);
                match std::fs::read_link(&candidate) {
                    Ok(target) if *budget > 0 => {
                        *budget -= 1;
                        follow(resolved, &target, budget);
                    }
                    Ok(_) | Err(_) => *resolved = candidate,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use super::{absolute, sibling, text_units};

    #[test]
    fn bytes_that_are_not_utf8_become_the_surrogates_python_escapes_them_to() {
        let path = Path::new(OsStr::from_bytes(b"/a\xff\xc3\xa9"));
        assert_eq!(vec![0x2f, 0x61, 0xdcff, 0xe9], text_units(path),);
    }

    #[test]
    fn an_absolute_path_drops_dots_without_reading_links() {
        assert_eq!(
            Path::new("/a/c"),
            absolute(Path::new("/a/./b/../c/")).unwrap()
        );
        assert_eq!(Path::new("/"), absolute(Path::new("/../..")).unwrap());
    }

    #[test]
    fn a_sibling_keeps_the_directory_and_wraps_the_name() {
        assert_eq!(
            Path::new("/home/.app.staged"),
            sibling(Path::new("/home/app"), ".", ".staged")
        );
    }
}
