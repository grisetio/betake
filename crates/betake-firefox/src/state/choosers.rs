use std::collections::{BTreeMap, BTreeSet};

use super::standin::{Event, TabId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Upload {
    Answered,
    Unanswered,
}

#[derive(Debug, Default)]
pub struct FileChoosers {
    armed: BTreeMap<TabId, usize>,
    withheld: BTreeSet<TabId>,
}

impl FileChoosers {
    pub fn arm(&mut self, tab: &TabId) {
        *self.armed.entry(tab.clone()).or_default() += 1;
    }

    pub fn disarm(&mut self, tab: &TabId, upload: Upload) -> Option<Event> {
        match self.armed.get_mut(tab) {
            Some(count) if *count > 1 => {
                *count -= 1;
                return None;
            }
            Some(_) | None => {
                self.armed.remove(tab);
            }
        }
        let withheld = self.withheld.remove(tab);
        match upload {
            Upload::Answered => None,
            Upload::Unanswered => withheld.then(|| Event::FileChooserOpened {
                tab_id: tab.clone(),
            }),
        }
    }

    pub fn opened(&mut self, tab: &TabId) -> Option<Event> {
        if self.armed.contains_key(tab) {
            self.withheld.insert(tab.clone());
            return None;
        }
        Some(Event::FileChooserOpened {
            tab_id: tab.clone(),
        })
    }

    pub fn forget(&mut self, tab: &TabId) {
        self.withheld.remove(tab);
    }

    pub fn reset(&mut self) {
        self.withheld.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chooser_stays_withheld_until_the_last_overlapping_upload_ends() {
        let tab = TabId::new("tab-1");
        let mut choosers = FileChoosers::default();
        choosers.arm(&tab);
        choosers.arm(&tab);
        assert_eq!(choosers.opened(&tab), None);
        assert_eq!(choosers.disarm(&tab, Upload::Unanswered), None);
        assert_eq!(choosers.opened(&tab), None);
        assert_eq!(
            choosers.disarm(&tab, Upload::Unanswered),
            Some(Event::FileChooserOpened {
                tab_id: tab.clone()
            })
        );
        assert_eq!(
            choosers.opened(&tab),
            Some(Event::FileChooserOpened { tab_id: tab })
        );
    }
}
