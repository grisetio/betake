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

fn resolved(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut missing = Vec::new();
    for ancestor in absolute.ancestors() {
        if let Ok(mut real) = ancestor.canonicalize() {
            for component in missing.into_iter().rev() {
                match component {
                    Component::ParentDir => {
                        real.pop();
                    }
                    Component::Normal(name) => real.push(name),
                    Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
                }
            }
            return real;
        }
        missing.extend(ancestor.components().next_back());
    }
    absolute
}
