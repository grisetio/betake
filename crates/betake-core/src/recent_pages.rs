use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
struct PageKey {
    workspace_id: String,
    url: String,
}

#[derive(Debug)]
struct Kept<P> {
    key: PageKey,
    loaded_at: f64,
    page: Rc<P>,
}

#[derive(Debug)]
pub struct RecentPages<P> {
    keep_seconds: f64,
    capacity: usize,
    pages: Vec<Kept<P>>,
}

impl<P> RecentPages<P> {
    pub fn new(keep_seconds: f64, capacity: usize) -> Self {
        Self {
            keep_seconds,
            capacity,
            pages: Vec::new(),
        }
    }

    fn position(&self, key: &PageKey) -> Option<usize> {
        self.pages.iter().position(|kept| kept.key == *key)
    }

    pub fn get(&mut self, workspace_id: &str, url: &str, now: f64) -> Option<Rc<P>> {
        let key = PageKey {
            workspace_id: workspace_id.to_owned(),
            url: url.to_owned(),
        };
        let position = self.position(&key)?;
        let kept = self.pages.get(position)?;
        if now - kept.loaded_at >= self.keep_seconds {
            self.pages.remove(position);
            return None;
        }
        Some(Rc::clone(&kept.page))
    }

    pub fn put<'a>(
        &mut self,
        workspace_id: &str,
        urls: impl IntoIterator<Item = &'a str>,
        page: &Rc<P>,
        loaded_at: f64,
    ) {
        for url in urls {
            let key = PageKey {
                workspace_id: workspace_id.to_owned(),
                url: url.to_owned(),
            };
            if let Some(position) = self.position(&key) {
                self.pages.remove(position);
            }
            self.pages.push(Kept {
                key,
                loaded_at,
                page: Rc::clone(page),
            });
        }
        let excess = self.pages.len().saturating_sub(self.capacity);
        self.pages.drain(..excess);
    }

    pub fn forget(&mut self, workspace_id: &str) {
        self.pages
            .retain(|kept| kept.key.workspace_id != workspace_id);
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::RecentPages;

    #[test]
    fn every_url_of_a_put_gives_back_the_same_page() {
        let mut pages = RecentPages::new(120.0, 3);
        let page = Rc::new("body");
        pages.put(
            "w",
            ["https://a.test/", "https://a.test/final"],
            &page,
            100.0,
        );
        let first = pages.get("w", "https://a.test/", 219.0).unwrap();
        let second = pages.get("w", "https://a.test/final", 219.0).unwrap();
        assert!(Rc::ptr_eq(&page, &first));
        assert!(Rc::ptr_eq(&page, &second));
    }
}
