use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::types::{
    DownloadFailure as ProtocolFailure, DownloadWait as ProtocolWait, DownloadedFile,
};
use betake_adapter_protocol::{Bytes, ops};
use betake_core::downloads::{DOWNLOAD_MAX_BYTES, download_name, download_type};
use betake_firefox::state::downloads::{AwaitPlan, Collected, Outcome, Pending};
use betake_firefox::state::standin::DownloadFailure;
use betake_firefox::wire::command::Command as FirefoxCommand;
use betake_firefox::wire::ids::TabHandle;
use rustix::fs::{Mode, OFlags, openat};

use crate::adapter::Adapter;
use crate::channel::ExtensionChannel;
use crate::clock::within;
use crate::dialogs::{state_tab_id, wire_command};
use crate::failure::Failure;
use crate::private::BrowserKind;
use crate::request::Request;
use crate::tabs::TabBinding;

pub const DOWNLOAD_FOLDER: &str = "betake-downloads";

fn protocol_failure(failure: DownloadFailure) -> ProtocolFailure {
    match failure {
        DownloadFailure::TooLarge => ProtocolFailure::TooLarge,
        DownloadFailure::Failed => ProtocolFailure::Failed,
        DownloadFailure::Unfinished => ProtocolFailure::Unfinished,
    }
}

pub(crate) fn bounded_count(ms: i64) -> Duration {
    Duration::from_millis(ms.max(0).unsigned_abs())
}

pub fn read_download(
    folder: &Path,
    reported: &Path,
    max_bytes: usize,
) -> io::Result<Option<Vec<u8>>> {
    let refused = || io::Error::from(io::ErrorKind::PermissionDenied);
    let parent = reported.parent().ok_or_else(refused)?;
    let folder = folder.canonicalize()?;
    if parent.canonicalize()? != folder {
        return Err(refused());
    }
    let name = reported.file_name().ok_or_else(refused)?;
    let directory = File::open(&folder)?;
    let opened = openat(
        &directory,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let file = File::from(opened);
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(refused());
    }
    let Ok(size) = usize::try_from(metadata.len()) else {
        return Ok(None);
    };
    if size > max_bytes {
        return Ok(None);
    }
    let mut content = Vec::with_capacity(size.saturating_add(1));
    file.take(
        u64::try_from(max_bytes)
            .unwrap_or(u64::MAX)
            .saturating_add(1),
    )
    .read_to_end(&mut content)?;
    Ok((content.len() <= max_bytes).then_some(content))
}

async fn read_reported(folder: PathBuf, reported: String) -> Result<Vec<u8>, DownloadFailure> {
    let read = tokio::task::spawn_blocking(move || {
        read_download(&folder, Path::new(&reported), DOWNLOAD_MAX_BYTES)
    })
    .await;
    match read {
        Ok(Ok(Some(content))) => Ok(content),
        Ok(Ok(None)) => Err(DownloadFailure::TooLarge),
        Ok(Err(_)) | Err(_) => Err(DownloadFailure::Failed),
    }
}

impl Adapter {
    fn download_folder_for(&self, browser: BrowserKind) -> Option<PathBuf> {
        match browser {
            BrowserKind::Main => Some(self.config.profile_dir().join(DOWNLOAD_FOLDER)),
            BrowserKind::Private => self
                .private
                .borrow()
                .profile_dir()
                .map(|profile| profile.join(DOWNLOAD_FOLDER)),
        }
    }

    fn all_finished(&self, browser: BrowserKind, taken: &[Pending]) -> bool {
        self.bookkeeping_for(browser)
            .borrow()
            .downloads
            .all_finished(taken)
    }

    fn lost(
        &self,
        browser: BrowserKind,
        channel: Option<&Rc<ExtensionChannel>>,
        taken: &[Pending],
    ) -> bool {
        channel.is_none_or(|channel| {
            !channel.is_open() || !self.is_active_channel_for(browser, channel)
        }) || self
            .bookkeeping_for(browser)
            .borrow()
            .downloads
            .ended(taken)
    }

    async fn discard_on(
        self: &Rc<Self>,
        browser: BrowserKind,
        request: &Request,
        command: FirefoxCommand,
    ) -> Result<(), Failure> {
        let budget = request.deadline().remaining_ms();
        let Ok(mut pending) = self
            .channel_for(browser)
            .and_then(|channel| Ok(channel.request_command_with_timeout(&command, Some(budget))?))
        else {
            return Ok(());
        };
        match self.awaited(request, &mut pending).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(failure)) => {
                if browser == BrowserKind::Private && failure.is_browser_crashed() {
                    self.probe_private_soon();
                }
                Ok(())
            }
            Err(Failure::DeadlineExpired) => {
                pending.abandon();
                Ok(())
            }
            Err(failure) => {
                pending.abandon();
                Err(failure)
            }
        }
    }

    fn abandon_downloads(&self, browser: BrowserKind, taken: impl IntoIterator<Item = Pending>) {
        for pending in taken {
            let collected = self
                .bookkeeping_for(browser)
                .borrow_mut()
                .downloads
                .collect(pending);
            if let Some(discard) = collected.discard {
                self.send_unasked_on(browser, &wire_command(discard));
            }
        }
    }

    async fn hand_over(
        &self,
        browser: BrowserKind,
        request: &Request,
        filename: &str,
        declared: &str,
        outcome: Outcome,
    ) -> Result<DownloadedFile, Failure> {
        let name = download_name(filename);
        let mime_type = download_type(Some(declared), &name);
        let read = match outcome {
            Outcome::Failed(failure) => Err(failure),
            Outcome::Stored { path } => match self.download_folder_for(browser) {
                Some(folder) => {
                    self.cancellable(request, read_reported(folder, path))
                        .await?
                }
                None => Err(DownloadFailure::Failed),
            },
        };
        let (content, failure) = match read {
            Ok(content) => (Bytes::from(content), None),
            Err(failure) => (Bytes::new(), Some(protocol_failure(failure))),
        };
        Ok(DownloadedFile {
            name: name.as_str().to_owned(),
            mime_type,
            content,
            failure,
        })
    }
}

pub async fn take_downloads(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::TakeDownloads,
) -> Result<Vec<DownloadedFile>, Failure> {
    let tab = state_tab_id(&call.tab_id);
    let main_taken = adapter.bookkeeping.borrow_mut().downloads.take_batch(&tab);
    let (browser, taken) = if !main_taken.is_empty() {
        (BrowserKind::Main, main_taken)
    } else {
        let private_taken = adapter
            .private_bookkeeping
            .borrow_mut()
            .downloads
            .take_batch(&tab);
        if private_taken.is_empty() {
            return Ok(Vec::new());
        }
        (BrowserKind::Private, private_taken)
    };
    let _private_active = (browser == BrowserKind::Private).then(|| adapter.hold_private_active());
    let channel = adapter.channel_for(browser).ok();
    let waited = adapter
        .bounded(&request, async {
            within(
                bounded_count(call.timeout_ms),
                adapter.changed_until(|adapter| {
                    adapter.all_finished(browser, &taken)
                        || adapter.lost(browser, channel.as_ref(), &taken)
                }),
            )
            .await;
            Ok(())
        })
        .await;
    if let Err(failure) = waited {
        adapter.abandon_downloads(browser, taken);
        return Err(failure);
    }
    let lost =
        !adapter.all_finished(browser, &taken) && adapter.lost(browser, channel.as_ref(), &taken);
    let mut files = Vec::with_capacity(taken.len());
    let mut remaining = taken.into_iter();
    while let Some(pending) = remaining.next() {
        let Collected {
            filename,
            declared,
            outcome,
            discard,
        } = {
            let mut bookkeeping = adapter.bookkeeping_for(browser).borrow_mut();
            if lost {
                bookkeeping.downloads.collect_lost(pending)
            } else {
                bookkeeping.downloads.collect(pending)
            }
        };
        let discard = discard.map(wire_command);
        let handed = adapter
            .hand_over(browser, &request, &filename, &declared, outcome)
            .await;
        let discarded = match (&handed, discard) {
            (Err(_), Some(discard)) => {
                adapter.send_unasked_on(browser, &discard);
                Ok(())
            }
            (Ok(_), Some(discard)) => adapter.discard_on(browser, &request, discard).await,
            (_, None) => Ok(()),
        };
        match handed.and_then(|file| discarded.map(|()| file)) {
            Ok(file) => files.push(file),
            Err(failure) => {
                adapter.abandon_downloads(browser, remaining);
                return Err(failure);
            }
        }
    }
    Ok(files)
}

pub async fn await_download(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::AwaitDownload,
) -> Result<ProtocolWait, Failure> {
    let tab = state_tab_id(&call.tab_id);
    if adapter.bookkeeping.borrow().downloads.pending(&tab)
        || adapter.private_bookkeeping.borrow().downloads.pending(&tab)
    {
        return Ok(ProtocolWait {
            started: true,
            loading: None,
        });
    }
    let TabBinding { browser, handle } = adapter.tabs.borrow().binding(&call.tab_id)?;
    let plan = adapter
        .bookkeeping_for(browser)
        .borrow()
        .downloads
        .await_plan(&tab, call.since_ms, call.timeout_ms);
    let AwaitPlan::Ask { since_ms, wait_ms } = plan else {
        return Ok(ProtocolWait {
            started: true,
            loading: None,
        });
    };
    let command = FirefoxCommand::DownloadAwait {
        tab: TabHandle::new(handle),
        since_ms,
        wait_ms,
    };
    let waited = adapter
        .run_for_browser(browser, async {
            adapter.call_command_on(browser, &request, &command).await
        })
        .await?;
    let loading = waited
        .as_object()
        .and_then(|waited| waited.text("loading"))
        .map(str::to_owned);
    let wait = adapter
        .bookkeeping_for(browser)
        .borrow()
        .downloads
        .awaited(&tab, loading);
    Ok(ProtocolWait {
        started: wait.started,
        loading: wait.loading,
    })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("bt-dl-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join(DOWNLOAD_FOLDER)).unwrap();
            Self(root)
        }

        fn folder(&self) -> PathBuf {
            self.0.join(DOWNLOAD_FOLDER)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_download_in_the_folder_is_read_up_to_its_limit() {
        let root = Folder::new("read");
        std::fs::write(root.folder().join("a.txt"), b"hello").unwrap();
        let reported = root.folder().join("a.txt");
        assert_eq!(
            read_download(&root.folder(), &reported, 5).unwrap(),
            Some(b"hello".to_vec())
        );
        assert_eq!(read_download(&root.folder(), &reported, 4).unwrap(), None);
    }

    #[test]
    fn a_download_outside_the_folder_or_behind_a_link_is_refused() {
        let root = Folder::new("refuse");
        std::fs::write(root.0.join("secret"), b"secret").unwrap();
        let outside = root.0.join("secret");
        assert!(read_download(&root.folder(), &outside, 64).is_err());
        let linked = root.folder().join("linked");
        symlink(&outside, &linked).unwrap();
        assert!(read_download(&root.folder(), &linked, 64).is_err());
        let escaped = root.folder().join("..").join("secret");
        assert!(read_download(&root.folder(), &escaped, 64).is_err());
        std::fs::create_dir(root.folder().join("nested")).unwrap();
        assert!(read_download(&root.folder(), &root.folder().join("nested"), 64).is_err());
        let moved = root.0.join("elsewhere");
        std::fs::create_dir(&moved).unwrap();
        std::fs::write(moved.join("b.txt"), b"b").unwrap();
        symlink(&moved, root.folder().join("hop")).unwrap();
        assert!(
            read_download(&root.folder(), &root.folder().join("hop").join("b.txt"), 64).is_err()
        );
    }

    #[test]
    fn a_missing_download_or_a_fifo_is_refused_without_waiting() {
        let root = Folder::new("special");
        let missing = read_download(&root.folder(), &root.folder().join("gone.txt"), 64);
        assert_eq!(missing.unwrap_err().kind(), io::ErrorKind::NotFound);
        let fifo = root.folder().join("pipe");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let read = read_download(&root.folder(), &fifo, 64);
        assert_eq!(read.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }
}
