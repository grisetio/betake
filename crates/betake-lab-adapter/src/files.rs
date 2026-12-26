use betake_protocol::MAX_FILE_BYTES as UPLOAD_MAX_BYTES;
use std::sync::Arc;
use std::time::Duration;

use betake_adapter_protocol::types::{DownloadFailure, DownloadWait, DownloadedFile};
use betake_adapter_protocol::{Bytes, ops};
use betake_core::downloads::{download_name, download_type, take_download_batch};

use crate::backend::{Backend, DownloadEnd, DownloadKey};
use crate::input::VisibleInput;
use crate::page::Runner;
use crate::reads::{element_failure, scoped};
use crate::refusal::Refusal;
use crate::server::Shared;
use crate::tabs::Download;

const UPLOAD_MAX_NAME_BYTES: usize = 255;
const UNRECEIVABLE: &str = "the file has a name or size a page cannot receive";
const NO_FILE_CHOOSER: &str = "the element is no file input and opened no file chooser";
const UPLOAD_FAILURE: &str = "the file could not be given to the element";

fn receivable(name: &str, bytes: usize) -> bool {
    !matches!(name, "" | "." | "..")
        && !name.contains(['/', '\0'])
        && name.len() <= UPLOAD_MAX_NAME_BYTES
        && bytes <= UPLOAD_MAX_BYTES
}

pub(crate) async fn upload<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Upload,
    visible: VisibleInput,
) -> Result<(), Refusal> {
    if !receivable(&call.file.name, call.file.content.len()) {
        return Err(Refusal::InvalidTarget(UNRECEIVABLE));
    }
    let target = scoped(&call.target)?;
    let _serial = Arc::clone(&core.input).lock_owned().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
    match runner.upload(&target, call.file, || visible.mark()).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(Refusal::InvalidTarget(NO_FILE_CHOOSER)),
        Err(ran) => Err(element_failure(&runner, ran, Some(&target), UPLOAD_FAILURE).await),
    }
}

pub(crate) fn millis(value: i64) -> Duration {
    Duration::from_millis(value.max(0).unsigned_abs())
}

struct Taken<B: Backend> {
    core: Arc<Shared<B>>,
    downloads: Vec<(DownloadKey, Download)>,
}

impl<B: Backend> Drop for Taken<B> {
    fn drop(&mut self) {
        for (key, _) in self.downloads.drain(..) {
            self.core.tabs().take_download(&key);
            let core = Arc::clone(&self.core);
            self.core
                .clean_up(async move { core.backend.discard_download(&key).await });
        }
    }
}

pub(crate) async fn take_downloads<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::TakeDownloads,
) -> Result<Vec<DownloadedFile>, Refusal> {
    let downloads = {
        let mut tabs = core.tabs();
        let keys = take_download_batch(&mut tabs.get_mut(&call.tab_id)?.downloads);
        keys.into_iter()
            .filter_map(|key| {
                let download = tabs.download(&key)?.clone();
                Some((key, download))
            })
            .collect::<Vec<_>>()
    };
    let mut taken = Taken {
        core: Arc::clone(&core),
        downloads,
    };
    let keys: Vec<_> = taken.downloads.iter().map(|(key, _)| key.clone()).collect();
    let mut ends = core.tabs().download_ends();
    let settled = async {
        while !core.tabs().ended(&keys) {
            if ends.changed().await.is_err() {
                break;
            }
        }
    };
    drop(tokio::time::timeout(millis(call.timeout_ms), settled).await);
    let mut files = Vec::with_capacity(keys.len());
    while let Some((key, download)) = taken.downloads.first().cloned() {
        files.push(collect(&core, &key, download).await);
        taken.downloads.remove(0);
    }
    Ok(files)
}

async fn collect<B: Backend>(
    core: &Shared<B>,
    key: &DownloadKey,
    download: Download,
) -> DownloadedFile {
    let name = download_name(&download.suggested);
    let mime_type = download_type(download.declared.as_deref(), &name);
    let end = core.tabs().take_download(key).map(|taken| taken.end);
    let read = match end {
        Some(Some(DownloadEnd::Completed)) => match core.backend.read_download(key).await {
            Ok(Some(content)) => Ok(content),
            Ok(None) => Err(DownloadFailure::TooLarge),
            Err(_) => Err(DownloadFailure::Failed),
        },
        Some(Some(DownloadEnd::TooLarge)) => Err(DownloadFailure::TooLarge),
        Some(Some(DownloadEnd::Failed)) | None => Err(DownloadFailure::Failed),
        Some(None) => Err(DownloadFailure::Unfinished),
    };
    core.backend.discard_download(key).await;
    let (content, failure) = match read {
        Ok(content) => (content, None),
        Err(failure) => (Bytes::new(), Some(failure)),
    };
    DownloadedFile {
        name: name.as_str().to_owned(),
        mime_type,
        content,
        failure,
    }
}

fn started<B: Backend>(core: &Shared<B>, call: &ops::AwaitDownload) -> Result<bool, Refusal> {
    Ok(!core.tabs().get(&call.tab_id)?.downloads.is_empty())
}

pub(crate) async fn await_download<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::AwaitDownload,
) -> Result<DownloadWait, Refusal> {
    let began = DownloadWait {
        started: true,
        loading: None,
    };
    if started(&core, &call)? {
        return Ok(began);
    }
    let page = core.page(&call.tab_id)?;
    let waited = core
        .backend
        .await_download(page, millis(call.since_ms), millis(call.timeout_ms))
        .await?;
    if waited.started || started(&core, &call)? {
        return Ok(began);
    }
    Ok(waited)
}

#[cfg(test)]
mod tests {
    use super::{UPLOAD_MAX_BYTES, receivable};

    #[test]
    fn a_file_a_page_cannot_receive_is_refused_before_it_reaches_the_engine() {
        assert!(receivable("report.pdf", UPLOAD_MAX_BYTES));
        assert!(receivable(&"é".repeat(127), 0));
        for name in ["", ".", "..", "a/b", "a\0b", &"é".repeat(128)] {
            assert!(!receivable(name, 0), "{name:?}");
        }
        assert!(!receivable("big.bin", UPLOAD_MAX_BYTES + 1));
    }
}
