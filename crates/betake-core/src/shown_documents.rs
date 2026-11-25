use betake_protocol::{Integer, Object, Value};

use crate::downloads::{DownloadName, declared_media_type, download_name, download_type};
use crate::inputs::{ByteCount, ShownFile};
use crate::python::mimetypes::guess_extension;
use crate::python::url::{UrlError, unquote, urlsplit};

pub const DOCUMENT_PAGE_TYPES: [&str; 2] = ["application/xhtml+xml", "text/html"];
pub const DOCUMENT_FALLBACK_STEM: &str = "document";

pub fn is_page_type(declared: Option<&str>) -> bool {
    declared.is_some_and(|declared| {
        DOCUMENT_PAGE_TYPES.contains(&declared_media_type(Some(declared)).as_str())
    })
}

pub fn document_file(
    url: &str,
    file_name: &str,
    declared: Option<&str>,
) -> Result<(DownloadName, String), UrlError> {
    let stem = if file_name.is_empty() {
        let path = urlsplit(url, "")?.path;
        unquote(path.rsplit('/').next().unwrap_or_default())
    } else {
        file_name.to_owned()
    };
    let name = download_name(if stem.is_empty() {
        DOCUMENT_FALLBACK_STEM
    } else {
        &stem
    });
    let media_type = download_type(declared, &name);
    match guess_extension(&media_type) {
        Some(extension) if !name.as_str().contains('.') => Ok((
            download_name(&format!("{}{extension}", name.as_str())),
            media_type,
        )),
        Some(_) | None => Ok((name, media_type)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownFileEntry {
    pub name: DownloadName,
    pub media_type: String,
    pub size: Option<ByteCount>,
}

impl ShownFileEntry {
    pub fn to_object(&self) -> Object {
        let mut object = Object::new();
        object.insert("name", Value::String(self.name.as_str().into()));
        object.insert("type", Value::String(self.media_type.as_str().into()));
        if let Some(size) = self.size {
            object.insert("size", Value::Integer(Integer::from(size.get())));
        }
        object
    }
}

pub fn shown_file_entry(shown: &ShownFile) -> Result<ShownFileEntry, UrlError> {
    let (name, media_type) = document_file(&shown.url, &shown.file_name, Some(&shown.media_type))?;
    Ok(ShownFileEntry {
        name,
        media_type,
        size: shown.size,
    })
}
