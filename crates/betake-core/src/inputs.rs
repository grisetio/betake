#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ByteCount(i64);

impl ByteCount {
    pub fn new(count: i64) -> Option<Self> {
        (count >= 0).then_some(Self(count))
    }

    pub fn get(self) -> i64 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownFile {
    pub url: String,
    pub media_type: String,
    pub file_name: String,
    pub size: Option<ByteCount>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Svg,
    Background,
    Poster,
    Canvas,
}

impl MediaKind {
    pub fn value(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Svg => "svg",
            Self::Background => "background",
            Self::Poster => "poster",
            Self::Canvas => "canvas",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaBody {
    pub content: Vec<u8>,
    pub declared_type: Option<String>,
}
