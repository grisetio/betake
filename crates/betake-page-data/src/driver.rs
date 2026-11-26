#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonResponse {
    pub sequence: u64,
    pub url: String,
    pub size: u64,
    pub content: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EmbeddedDataKind {
    JsonLd,
    Json,
    State,
}

impl EmbeddedDataKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::JsonLd => "json-ld",
            Self::Json => "json",
            Self::State => "state",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::JsonLd, Self::Json, Self::State]
            .into_iter()
            .find(|kind| kind.as_str() == text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedScript {
    pub kind: EmbeddedDataKind,
    pub name: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaTag {
    pub name: String,
    pub content: String,
}
