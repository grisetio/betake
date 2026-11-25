use std::collections::{BTreeMap, VecDeque};

use betake_firefox::state::standin::{Dialog, Event, PageLoad, TabId};

pub const MAX_PENDING_DIALOGS_PER_TAB: usize = 8;
pub const MAX_EXTERNAL_APP_SCHEMES_PER_TAB: usize = 8;
pub const MAX_PENDING_LOADS_PER_TAB: usize = 16;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Taken {
    pub dialogs: Vec<Dialog>,
    pub file_chooser: bool,
    pub external_apps: Vec<String>,
    pub print: bool,
    pub page_loads: Vec<PageLoad>,
}

#[derive(Debug, Default)]
struct Mirrored {
    dialogs: VecDeque<Dialog>,
    file_chooser: bool,
    external_apps: Vec<String>,
    print: bool,
    page_loads: VecDeque<PageLoad>,
}

#[derive(Debug, Default)]
pub struct Mirrors {
    tabs: BTreeMap<TabId, Mirrored>,
}

impl Mirrors {
    pub fn mirror(&mut self, event: &Event) {
        match event {
            Event::DialogOpened {
                tab_id,
                dialog,
                held: false,
            } => keep_newest(
                &mut self.tab(tab_id).dialogs,
                dialog.clone(),
                MAX_PENDING_DIALOGS_PER_TAB,
            ),
            Event::FileChooserOpened { tab_id } => self.tab(tab_id).file_chooser = true,
            Event::ExternalAppRequested { tab_id, scheme } => {
                let schemes = &mut self.tab(tab_id).external_apps;
                if !schemes.contains(scheme) && schemes.len() < MAX_EXTERNAL_APP_SCHEMES_PER_TAB {
                    schemes.push(scheme.clone());
                }
            }
            Event::PrintRequested { tab_id } => self.tab(tab_id).print = true,
            Event::PageLoaded { tab_id, load } => keep_newest(
                &mut self.tab(tab_id).page_loads,
                load.clone(),
                MAX_PENDING_LOADS_PER_TAB,
            ),
            Event::DialogOpened { held: true, .. }
            | Event::DialogClosed { .. }
            | Event::DownloadStarted { .. }
            | Event::NetworkRequestStarted { .. }
            | Event::NetworkRequestEnded { .. } => {}
        }
    }

    pub fn take(&mut self, tab: &TabId) -> Taken {
        let mirrored = self.tabs.remove(tab).unwrap_or_default();
        Taken {
            dialogs: mirrored.dialogs.into(),
            file_chooser: mirrored.file_chooser,
            external_apps: mirrored.external_apps,
            print: mirrored.print,
            page_loads: mirrored.page_loads.into(),
        }
    }

    pub fn forget(&mut self, tab: &TabId) {
        self.tabs.remove(tab);
    }

    pub fn reset(&mut self) {
        self.tabs.clear();
    }

    fn tab(&mut self, tab: &TabId) -> &mut Mirrored {
        self.tabs.entry(tab.clone()).or_default()
    }
}

fn keep_newest<T>(queue: &mut VecDeque<T>, entry: T, bound: usize) {
    queue.push_back(entry);
    while queue.len() > bound {
        queue.pop_front();
    }
}
