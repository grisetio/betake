use std::collections::BTreeSet;

use super::standin::{Event, TabId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Upload {
    Answered,
    Unanswered,
}

#[derive(Debug, Default)]
pub struct FileChoosers {
    armed: BTreeSet<TabId>,
    withheld: BTreeSet<TabId>,
}

impl FileChoosers {
    pub fn arm(&mut self, tab: &TabId) {
        self.armed.insert(tab.clone());
    }

    pub fn disarm(&mut self, tab: &TabId, upload: Upload) -> Option<Event> {
        self.armed.remove(tab);
        let withheld = self.withheld.remove(tab);
        match upload {
            Upload::Answered => None,
            Upload::Unanswered => withheld.then(|| Event::FileChooserOpened {
                tab_id: tab.clone(),
            }),
        }
    }

    pub fn opened(&mut self, tab: &TabId) -> Option<Event> {
        if self.armed.contains(tab) {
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
