#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub url: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabSlot {
    Loaded { page: Page, last_url: String },
    Unloaded { last_url: String, title: String },
    Restoring { opened: Page, last_url: String },
}

impl TabSlot {
    pub fn opened(page: Page) -> Self {
        Self::Loaded {
            last_url: page.url.clone(),
            page,
        }
    }

    pub const fn has_page(&self) -> bool {
        match self {
            Self::Loaded { .. } | Self::Restoring { .. } => true,
            Self::Unloaded { .. } => false,
        }
    }

    pub fn url(&self) -> &str {
        match self {
            Self::Loaded { page, .. } | Self::Restoring { opened: page, .. } => &page.url,
            Self::Unloaded { last_url, .. } => last_url,
        }
    }

    pub fn title(&self) -> &str {
        match self {
            Self::Loaded { page, .. } | Self::Restoring { opened: page, .. } => &page.title,
            Self::Unloaded { title, .. } => title,
        }
    }

    pub fn last_url(&self) -> &str {
        match self {
            Self::Loaded { last_url, .. }
            | Self::Unloaded { last_url, .. }
            | Self::Restoring { last_url, .. } => last_url,
        }
    }

    pub fn is_stale(&self) -> bool {
        match self {
            Self::Loaded { page, last_url, .. } => *last_url != page.url,
            Self::Unloaded { .. } | Self::Restoring { .. } => false,
        }
    }

    pub fn navigated(&mut self, url: &str) {
        match self {
            Self::Loaded { last_url, .. } => url.clone_into(last_url),
            Self::Unloaded { .. } | Self::Restoring { .. } => {}
        }
    }

    pub fn refreshed(&mut self, shown: Page) {
        match self {
            Self::Loaded { page, last_url }
            | Self::Restoring {
                opened: page,
                last_url,
            } => {
                last_url.clone_from(&shown.url);
                *page = shown;
            }
            Self::Unloaded { .. } => {}
        }
    }

    pub fn record_navigation(&mut self, shown: Page) {
        *self = match self {
            Self::Loaded { .. } | Self::Restoring { .. } => Self::opened(shown),
            Self::Unloaded { .. } => Self::Unloaded {
                last_url: shown.url,
                title: shown.title,
            },
        };
    }

    pub fn unload(&mut self) {
        *self = Self::Unloaded {
            last_url: self.last_url().to_owned(),
            title: self.title().to_owned(),
        };
    }

    pub fn reopen(&mut self, opened: Page) -> bool {
        match self {
            Self::Unloaded { last_url, .. } => {
                *self = Self::Restoring {
                    opened,
                    last_url: std::mem::take(last_url),
                };
                true
            }
            Self::Loaded { .. } | Self::Restoring { .. } => false,
        }
    }

    pub fn settle(&mut self) {
        match self {
            Self::Restoring { opened, last_url } => {
                *self = Self::Loaded {
                    page: opened.clone(),
                    last_url: std::mem::take(last_url),
                };
            }
            Self::Loaded { .. } | Self::Unloaded { .. } => {}
        }
    }

    pub fn abandon(&mut self) -> bool {
        match self {
            Self::Restoring { .. } => {
                self.unload();
                true
            }
            Self::Loaded { .. } | Self::Unloaded { .. } => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Page, TabSlot};

    fn page(url: &str, title: &str) -> Page {
        Page {
            url: url.to_owned(),
            title: title.to_owned(),
        }
    }

    #[test]
    fn a_page_the_tab_navigates_to_is_stale_until_refreshed() {
        let mut slot = TabSlot::opened(page("https://one.example/", "One"));
        slot.navigated("https://one.example/next");
        assert!(slot.is_stale());
        assert_eq!("https://one.example/", slot.url());
        slot.refreshed(page("https://one.example/next", "Next"));
        assert!(!slot.is_stale());
        assert_eq!("Next", slot.title());
    }

    #[test]
    fn a_blank_reopen_keeps_the_address_to_restore() {
        let mut slot = TabSlot::opened(page("https://one.example/", "One"));
        slot.unload();
        assert!(!slot.has_page());
        assert!(!slot.reopen(page("about:blank", "")) || slot.has_page());
        slot.settle();
        assert_eq!("about:blank", slot.url());
        assert_eq!("https://one.example/", slot.last_url());
        assert!(slot.is_stale());
    }

    #[test]
    fn an_abandoned_reopen_keeps_the_opened_title() {
        let mut slot = TabSlot::opened(page("https://one.example/", "One"));
        slot.unload();
        assert!(slot.reopen(page("about:blank", "Blank")));
        assert!(!slot.reopen(page("about:blank", "")));
        slot.navigated("https://elsewhere.example/");
        assert!(slot.abandon());
        assert_eq!(
            TabSlot::Unloaded {
                last_url: "https://one.example/".to_owned(),
                title: "Blank".to_owned(),
            },
            slot
        );
    }

    #[test]
    fn a_navigation_recorded_while_unloaded_keeps_the_tab_unloaded() {
        let mut slot = TabSlot::opened(page("https://one.example/", "One"));
        slot.unload();
        slot.record_navigation(page("https://two.example/", "Two"));
        assert_eq!(
            TabSlot::Unloaded {
                last_url: "https://two.example/".to_owned(),
                title: "Two".to_owned(),
            },
            slot
        );
    }
}
