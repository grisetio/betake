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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectEncoding {
    Plain,
    Base64A1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RedirectWrapper {
    pub path: &'static str,
    pub parameter: &'static str,
    pub encoding: RedirectEncoding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchEngine {
    pub name: &'static str,
    pub host: &'static str,
    pub url_template: &'static str,
    pub wrappers: &'static [RedirectWrapper],
}

pub const SEARCH_ENGINES: [SearchEngine; 2] = [
    SearchEngine {
        name: "duckduckgo",
        host: "duckduckgo.com",
        url_template: "https://duckduckgo.com/?q={query}",
        wrappers: &[RedirectWrapper {
            path: "/l/",
            parameter: "uddg",
            encoding: RedirectEncoding::Plain,
        }],
    },
    SearchEngine {
        name: "bing",
        host: "bing.com",
        url_template: "https://www.bing.com/search?q={query}&mkt=en-US&setlang=en-US",
        wrappers: &[RedirectWrapper {
            path: "/ck/a",
            parameter: "u",
            encoding: RedirectEncoding::Base64A1,
        }],
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchLimits {
    pub snippet_chars: usize,
    pub title_chars: usize,
}

pub const SEARCH_LIMITS: SearchLimits = SearchLimits {
    snippet_chars: 240,
    title_chars: 160,
};

pub const LOOK_MAX_EDGE: f64 = 1280.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

pub const PAGE_ORIGIN: Point = Point { x: 0.0, y: 0.0 };

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub page_box: PageBox,
    pub view: Point,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Geometry {
    pub placements: Vec<Option<Placement>>,
    pub viewport: Option<Point>,
}

pub const CLICK_COMMAND: [&str; 2] = ["betake", "click"];
