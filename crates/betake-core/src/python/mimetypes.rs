use super::tables;
use super::text::lower;

fn lookup(table: &'static [(&'static str, &'static str)], key: &str) -> Option<&'static str> {
    table
        .binary_search_by(|&(known, _)| known.cmp(key))
        .ok()
        .and_then(|index| table.get(index))
        .map(|&(_, value)| value)
}

fn splitext(path: &str) -> (&str, &str) {
    let name_start = path.rfind('/').map_or(0, |slash| slash + 1);
    match path.rfind('.') {
        Some(dot)
            if dot >= name_start
                && path
                    .get(name_start..dot)
                    .is_some_and(|leading| leading.chars().any(|character| character != '.')) =>
        {
            path.split_at(dot)
        }
        Some(_) | None => (path, ""),
    }
}

fn split_owned(path: &str) -> (String, String) {
    let (base, extension) = splitext(path);
    (base.to_owned(), extension.to_owned())
}

pub fn guess_file_type(path: &str) -> Option<&'static str> {
    let (mut base, mut extension) = split_owned(path);
    while let Some(replacement) = lookup(tables::MIME_SUFFIXES, &lower(&extension)) {
        (base, extension) = split_owned(&format!("{base}{replacement}"));
    }
    if lookup(tables::MIME_ENCODINGS, &extension).is_some() {
        extension = splitext(&base).1.to_owned();
    }
    let extension = lower(&extension);
    lookup(tables::MIME_TYPES, &extension).or_else(|| lookup(tables::MIME_COMMON_TYPES, &extension))
}

pub fn guess_extension(media_type: &str) -> Option<&'static str> {
    lookup(tables::MIME_EXTENSIONS, &lower(media_type))
}
