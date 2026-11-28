pub fn dirname(path: &str) -> &str {
    let head = path
        .rfind('/')
        .map_or("", |index| path.get(..=index).unwrap_or(""));
    let trimmed = head.trim_end_matches('/');
    if trimmed.is_empty() { head } else { trimmed }
}

pub fn join(directory: &str, path: &str) -> String {
    if path.starts_with('/') {
        path.to_owned()
    } else if directory.is_empty() || directory.ends_with('/') {
        format!("{directory}{path}")
    } else {
        format!("{directory}/{path}")
    }
}

pub fn normalize(path: &str) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let absolute = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => {
                parts.pop();
            }
            ".." if absolute => {}
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    match (absolute, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".to_owned(),
        (false, false) => joined,
    }
}

pub fn file_name(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

pub fn suffix(path: &str) -> &str {
    let name = file_name(path);
    match name.rfind('.') {
        Some(index) if index > 0 && index + 1 < name.len() => name.get(index..).unwrap_or(""),
        _ => "",
    }
}

pub fn stem(path: &str) -> &str {
    let name = file_name(path);
    name.strip_suffix(suffix(name)).unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::{dirname, join, normalize, stem, suffix};

    #[test]
    fn paths_follow_python_posixpath() {
        assert_eq!("pkg", dirname("pkg/AGENTS.md"));
        assert_eq!("", dirname("AGENTS.md"));
        assert_eq!("/", dirname("/AGENTS.md"));
        assert_eq!("pkg/tool.py", join("pkg", "tool.py"));
        assert_eq!("tool.py", join("", "tool.py"));
        assert_eq!("AGENTS.md", normalize("pkg/../AGENTS.md"));
        assert_eq!("../outside.md", normalize("pkg/../../outside.md"));
        assert_eq!(".", normalize("pkg/.."));
        assert_eq!("", suffix(".work"));
        assert_eq!(".rs", suffix("crates/a/src/bin/tool.rs"));
        assert_eq!("tool", stem("crates/a/src/bin/tool.rs"));
    }
}
