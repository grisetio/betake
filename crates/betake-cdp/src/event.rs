use serde_json::Value;

use crate::protocol::{browser, network, page, runtime, target};

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Browser(browser::Event),
    Target(target::Event),
    Page(page::Event),
    Network(network::Event),
    Runtime(runtime::Event),
    Unrecognized(Unrecognized),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unrecognized {
    pub method: String,
    pub detail: Option<String>,
}

impl Event {
    pub(crate) fn decode(method: String, params: Value) -> Self {
        let decoded = match method.split_once('.').map(|(domain, _)| domain) {
            Some("Browser") => {
                browser::Event::decode(&method, params).map(|e| e.map(Self::Browser))
            }
            Some("Target") => target::Event::decode(&method, params).map(|e| e.map(Self::Target)),
            Some("Page") => page::Event::decode(&method, params).map(|e| e.map(Self::Page)),
            Some("Network") => {
                network::Event::decode(&method, params).map(|e| e.map(Self::Network))
            }
            Some("Runtime") => {
                runtime::Event::decode(&method, params).map(|e| e.map(Self::Runtime))
            }
            Some(_) | None => None,
        };
        match decoded {
            Some(Ok(event)) => event,
            Some(Err(error)) => Self::Unrecognized(Unrecognized {
                method,
                detail: Some(error.to_string()),
            }),
            None => Self::Unrecognized(Unrecognized {
                method,
                detail: None,
            }),
        }
    }
}

macro_rules! events {
    ($($method:literal => $variant:ident),* $(,)?) => {
        #[derive(Debug, Clone, PartialEq)]
        pub enum Event {
            $($variant($variant)),*
        }

        impl Event {
            pub(crate) fn decode(
                method: &str,
                params: serde_json::Value,
            ) -> Option<Result<Self, serde_json::Error>> {
                match method {
                    $($method => Some(serde_json::from_value(params).map(Self::$variant)),)*
                    _ => None,
                }
            }
        }
    };
}

pub(crate) use events;
