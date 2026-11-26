use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

pub fn source_repository(module: &Path) -> Option<PathBuf> {
    resolved(module)
        .ancestors()
        .skip(1)
        .find(|parent| parent.join(".git").exists())
        .map(Path::to_path_buf)
}

pub(crate) fn inside_repository(path: &Path, repository: Option<&Path>) -> bool {
    repository.is_some_and(|repository| resolved(path).starts_with(resolved(repository)))
}

enum Walked {
    Resolved(PathBuf),
    Looped(PathBuf),
}

fn resolved(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    match walk(PathBuf::from("/"), &absolute, &mut HashMap::new()) {
        Walked::Resolved(real) | Walked::Looped(real) => real,
    }
}

fn walk(mut path: PathBuf, rest: &Path, seen: &mut HashMap<PathBuf, Option<PathBuf>>) -> Walked {
    let mut components = rest.components();
    while let Some(component) = components.next() {
        let name = match component {
            Component::RootDir => {
                path = PathBuf::from("/");
                continue;
            }
            Component::ParentDir => {
                path.pop();
                continue;
            }
            Component::CurDir | Component::Prefix(_) => continue,
            Component::Normal(name) => name,
        };
        let next = path.join(name);
        let Ok(target) = fs::read_link(&next) else {
            path = next;
            continue;
        };
        match seen.get(&next) {
            Some(Some(real)) => {
                path = real.clone();
                continue;
            }
            Some(None) => return Walked::Looped(next.join(components.as_path())),
            None => {}
        }
        seen.insert(next.clone(), None);
        match walk(path, &target, seen) {
            Walked::Resolved(real) => {
                seen.insert(next, Some(real.clone()));
                path = real;
            }
            Walked::Looped(real) => return Walked::Looped(real.join(components.as_path())),
        }
    }
    Walked::Resolved(path)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    use super::{inside_repository, resolved};

    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("betake-repository-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn a_link_after_a_missing_parent_is_resolved_into_the_checkout() {
        let root = scratch("missing-parent");
        let checkout = root.join("checkout");
        fs::create_dir(&checkout).unwrap();
        symlink(&checkout, root.join("alias")).unwrap();
        let data = root.join("missing").join("..").join("alias").join("data");

        let found = resolved(&data);
        let inside = inside_repository(&data, Some(&checkout));
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(checkout.join("data"), found);
        assert!(inside);
    }

    #[test]
    fn a_link_loop_ends_the_walk_without_hanging() {
        let root = scratch("loop");
        symlink(root.join("second"), root.join("first")).unwrap();
        symlink(root.join("first"), root.join("second")).unwrap();

        let found = resolved(&root.join("first").join("data"));
        fs::remove_dir_all(&root).unwrap();

        assert!(found.ends_with("data"));
    }
}
