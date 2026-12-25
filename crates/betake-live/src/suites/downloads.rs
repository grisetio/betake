use std::io::{self, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{Value, json};

use crate::clock;
use crate::fixtures::{LOOPBACK, Request, read_request};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, shown,
};
use crate::suites::slice3_helpers::paper::{
    ATTACHED_PATH, LANDING_PATH, PAPER_NAME, PaperSite, paper,
};
use crate::suites::slice3_helpers::studio::{
    Evidence, INVOICE, INVOICE_NAME, INVOICE_PATH, STATEMENT, STATEMENT_NAME, STATEMENT_PATH,
    STATEMENTS_PATH, StudioSite, assert_task_passes,
};
use crate::suites::slice3_helpers::{
    assert_below, at_ref, count_f64, deadline_after, ends_after_token, fixture_page, interactive,
    items, locked, os_error, read_file, text, without,
};

pub(super) const DOWNLOAD_MAX_BYTES: usize = 45 * 1024 * 1024;
const ENDLESS_LIMIT: usize = 4 * DOWNLOAD_MAX_BYTES;
const CHUNK: usize = 65536;

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_downloads",
    "LiveDownloadTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_a_clicked_attachment_link_is_stored_and_reported",
            a_clicked_attachment_link_is_stored_and_reported,
        ),
        LiveCaseSpec::new(
            "test_a_script_made_download_is_stored_and_reported",
            a_script_made_download_is_stored_and_reported,
        ),
        LiveCaseSpec::new(
            "test_opening_a_download_url_stores_the_file_instead_of_failing",
            opening_a_download_url_stores_the_file_instead_of_failing,
        ),
        LiveCaseSpec::new(
            "test_fetching_a_download_url_stores_the_file_instead_of_an_empty_page",
            fetching_a_download_url_stores_the_file_instead_of_an_empty_page,
        ),
        LiveCaseSpec::new(
            "test_a_download_a_link_opens_in_a_new_tab_is_kept_by_its_opener",
            a_download_a_link_opens_in_a_new_tab_is_kept_by_its_opener,
        ),
        LiveCaseSpec::new(
            "test_a_pdf_served_as_an_attachment_is_kept_rather_than_opened",
            a_pdf_served_as_an_attachment_is_kept_rather_than_opened,
        ),
        LiveCaseSpec::new(
            "test_a_download_at_the_limit_keeps_every_byte",
            a_download_at_the_limit_keeps_every_byte,
        ),
        LiveCaseSpec::new(
            "test_a_download_past_the_limit_is_cancelled_and_not_kept",
            a_download_past_the_limit_is_cancelled_and_not_kept,
        ),
    ],
)
.weight(22.0)
.shared_broker();

struct EndlessDownload {
    server: StreamServer,
    sent: Arc<AtomicUsize>,
    closed: Arc<Flag>,
}

impl EndlessDownload {
    fn start() -> CaseOutcome<Self> {
        let sent = Arc::new(AtomicUsize::new(0));
        let closed = Arc::new(Flag::default());
        let server = {
            let sent = Arc::clone(&sent);
            let closed = Arc::clone(&closed);
            StreamServer::start(move |connection, _request| {
                let chunk = vec![0_u8; CHUNK];
                let mut streamed = || -> std::io::Result<()> {
                    connection.write_all(
                        b"HTTP/1.0 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"a.bin\"\r\n\r\n",
                    )?;
                    while sent.load(Ordering::SeqCst) < ENDLESS_LIMIT {
                        connection.write_all(&chunk)?;
                        sent.fetch_add(chunk.len(), Ordering::SeqCst);
                        clock::pause(Duration::from_millis(1));
                    }
                    Ok(())
                };
                let _ = streamed();
                closed.set();
                Ok(())
            })?
        };
        Ok(Self {
            server,
            sent,
            closed,
        })
    }

    fn url(&self) -> String {
        self.server.url("/a.bin")
    }
}

fn studio<T>(
    ctx: &mut CaseContext<'_>,
    body: impl FnOnce(&mut CaseContext<'_>, &StudioSite, &str) -> CaseOutcome<T>,
) -> CaseOutcome<T> {
    let server = StudioSite::start()?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        body(ctx, &server, &session)
    })
}

fn open_studio(
    ctx: &CaseContext<'_>,
    server: &StudioSite,
    session: &str,
    path: &str,
) -> CaseOutcome<String> {
    ctx.session_result(
        session,
        &["tab", "new", &format!("{}{path}", server.base_url())],
    )?;
    interactive(ctx, session, None)
}

fn only_download(ctx: &CaseContext<'_>, result: &Value) -> CaseOutcome<Value> {
    let downloads = items(&result["downloads"]);
    ctx.assert_eq_msg(1, downloads.len(), &shown(&downloads))?;
    downloads
        .first()
        .cloned()
        .ok_or_else(|| CaseError::error("IndexError", "list index out of range"))
}

fn private_mode(ctx: &CaseContext<'_>, path: &Path) -> CaseOutcome {
    let mode = std::fs::symlink_metadata(path)
        .map_err(|error| os_error(path, &error))?
        .permissions()
        .mode()
        & 0o7777;
    ctx.assert_eq(0o600, mode)
}

fn assert_stored(
    ctx: &CaseContext<'_>,
    download: &Value,
    name: &str,
    kind: &str,
    content: &str,
) -> CaseOutcome<PathBuf> {
    let path = PathBuf::from(text(&download["path"]));
    ctx.assert_eq(
        json!({"name": name, "type": kind, "size": content.len()}),
        without(download, "path"),
    )?;
    ctx.assert_eq(
        ctx.data_dir.join("downloads").display().to_string(),
        path.ancestors()
            .nth(2)
            .map(|store| store.display().to_string()),
    )?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    ctx.assert_true(file_name.ends_with(&format!("-{name}")), "")?;
    ctx.assert_eq(
        content,
        String::from_utf8_lossy(&read_file(&path)?).into_owned(),
    )?;
    private_mode(ctx, &path)?;
    Ok(path)
}

fn studio_evidence(server: &StudioSite, answer: String) -> Evidence {
    let (submissions, requests) = server.snapshot();
    Evidence {
        answer,
        submissions,
        requests,
    }
}

fn read_text(path: &Path) -> CaseOutcome<String> {
    Ok(String::from_utf8_lossy(&read_file(path)?).into_owned())
}

fn downloaded_line(output: &str) -> bool {
    let Some(rest) = output.strip_prefix("downloaded: ") else {
        return false;
    };
    let tail = format!(" \"{STATEMENT_NAME}\" text/csv {} bytes\n", STATEMENT.len());
    rest.strip_suffix(&tail)
        .is_some_and(|token| ends_after_token(token, &format!("-{STATEMENT_NAME}")))
}

fn assert_downloaded_line(ctx: &CaseContext<'_>, output: &str) -> CaseOutcome {
    if downloaded_line(output) {
        return Ok(());
    }
    ctx.fail(format!(
        "Regex didn't match: downloaded line not found in {}",
        shown(&output)
    ))
}

fn a_clicked_attachment_link_is_stored_and_reported(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    studio(ctx, |ctx, server, session| {
        let content = open_studio(ctx, server, session, STATEMENTS_PATH)?;

        let result =
            ctx.session_result(session, &["click", &at_ref(&content, "Download March")?])?;

        ctx.assert_eq(json!(true), &result["changed"])?;
        let path = assert_stored(
            ctx,
            &only_download(ctx, &result)?,
            STATEMENT_NAME,
            "text/csv",
            STATEMENT,
        )?;
        assert_task_passes(
            ctx,
            "studio-statement",
            &studio_evidence(server, read_text(&path)?),
        )?;
        let plain = ctx.cli(
            Some(session),
            &["click", &at_ref(&content, "Download March")?],
        )?;
        ctx.assert_eq_msg(0, plain.status, &plain.stderr)?;
        assert_downloaded_line(ctx, &plain.stdout)?;
        let wait = ["wait", "--download", "--timeout", "500ms"];
        let waited = ctx.cli(Some(session), &wait)?;
        ctx.assert_eq_msg(0, waited.status, &waited.stderr)?;
        ctx.assert_eq(&plain.stdout, &waited.stdout)?;
        let again = ctx.session_error(session, &wait)?;
        ctx.assert_eq("wait_timeout", &again["code"])
    })
}

fn a_script_made_download_is_stored_and_reported(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    studio(ctx, |ctx, server, session| {
        let content = open_studio(ctx, server, session, INVOICE_PATH)?;

        let result =
            ctx.session_result(session, &["click", &at_ref(&content, "Export invoice")?])?;

        let path = assert_stored(
            ctx,
            &only_download(ctx, &result)?,
            INVOICE_NAME,
            "text/plain",
            INVOICE,
        )?;
        assert_task_passes(
            ctx,
            "studio-invoice",
            &studio_evidence(server, read_text(&path)?),
        )
    })
}

fn opening_a_download_url_stores_the_file_instead_of_failing(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    studio(ctx, |ctx, server, session| {
        open_studio(ctx, server, session, STATEMENTS_PATH)?;
        let base = server.base_url();

        let result = ctx.session_result(session, &["open", &format!("{base}{STATEMENT_PATH}")])?;

        ctx.assert_eq(format!("{base}{STATEMENTS_PATH}"), &result["final_url"])?;
        assert_stored(
            ctx,
            &only_download(ctx, &result)?,
            STATEMENT_NAME,
            "text/csv",
            STATEMENT,
        )?;
        let created =
            ctx.session_result(session, &["tab", "new", &format!("{base}{STATEMENT_PATH}")])?;
        assert_stored(
            ctx,
            &only_download(ctx, &created)?,
            STATEMENT_NAME,
            "text/csv",
            STATEMENT,
        )?;
        ctx.session_result(session, &["open", &format!("{base}{INVOICE_PATH}")])?;
        ctx.session_result(session, &["wait", "--text", "Export invoice"])?;
        Ok(())
    })
}

fn fetching_a_download_url_stores_the_file_instead_of_an_empty_page(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    studio(ctx, |ctx, server, session| {
        let url = format!("{}{STATEMENT_PATH}", server.base_url());

        let fetched = ctx.session_result(session, &["fetch", &url, "--full"])?;
        let [page] = items(&fetched["pages"]) else {
            return Err(CaseError::error("ValueError", "expected one fetched page"));
        };

        let keys: Vec<&str> = page
            .as_object()
            .map(|object| object.keys().map(String::as_str).collect())
            .unwrap_or_default();
        ctx.assert_eq(json!(["downloads", "url"]), keys)?;
        ctx.assert_eq(&url, &page["url"])?;
        let path = assert_stored(
            ctx,
            &only_download(ctx, page)?,
            STATEMENT_NAME,
            "text/csv",
            STATEMENT,
        )?;
        assert_task_passes(
            ctx,
            "studio-statement",
            &studio_evidence(server, read_text(&path)?),
        )?;
        let plain = ctx.cli(Some(session), &["fetch", &url, "--full"])?;
        ctx.assert_eq_msg(0, plain.status, &plain.stderr)?;
        let downloaded = plain.stdout.strip_prefix(&format!("== {url}\n"));
        if downloaded.is_some_and(downloaded_line) {
            return Ok(());
        }
        ctx.fail(format!(
            "Regex didn't match: fetched download not found in {}",
            shown(&plain.stdout)
        ))
    })
}

fn a_download_a_link_opens_in_a_new_tab_is_kept_by_its_opener(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    studio(ctx, |ctx, server, session| {
        open_studio(ctx, server, session, STATEMENTS_PATH)?;
        let url = fixture_page(
            ctx,
            "popup-download.html",
            format!(
                "<html><head><title>Popup download</title></head><body><a href=\"{}{STATEMENT_PATH}\" target=\"_blank\">Statement in a new tab</a></body></html>",
                server.base_url()
            )
            .as_bytes(),
        )?;
        ctx.session_result(session, &["open", &url])?;
        let content = interactive(ctx, session, None)?;

        let result = ctx.session_result(session, &["click", &at_ref(&content, "Statement in")?])?;

        assert_stored(
            ctx,
            &only_download(ctx, &result)?,
            STATEMENT_NAME,
            "text/csv",
            STATEMENT,
        )?;
        Ok(())
    })
}

fn a_pdf_served_as_an_attachment_is_kept_rather_than_opened(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let site = PaperSite::start()?;
    studio(ctx, |ctx, _server, session| {
        ctx.session_result(session, &["tab", "new", &site.url(LANDING_PATH)])?;

        let result = ctx.session_result(session, &["open", &site.url(ATTACHED_PATH)])?;

        ctx.assert_eq(site.url(LANDING_PATH), &result["final_url"])?;
        let download = only_download(ctx, &result)?;
        let path = PathBuf::from(text(&download["path"]));
        let document = paper();
        ctx.assert_eq(
            json!({"name": PAPER_NAME, "type": "application/pdf", "size": document.len()}),
            without(&download, "path"),
        )?;
        ctx.assert_eq(&document, read_file(&path)?)?;
        private_mode(ctx, &path)?;
        let tabs = ctx.session_result(session, &["tab", "list"])?["tabs"].clone();
        ctx.assert_eq_msg(1, items(&tabs).len(), &tabs.to_string())?;
        ctx.assert_eq(1, site.served(ATTACHED_PATH))
    })
}

fn a_download_at_the_limit_keeps_every_byte(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let download = StreamServer::start(|connection, _| {
        write!(
            connection,
            "HTTP/1.0 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"full.bin\"\r\nContent-Length: {DOWNLOAD_MAX_BYTES}\r\n\r\n"
        )?;
        for n in 0..DOWNLOAD_MAX_BYTES / CHUNK {
            connection.write_all(&[n.to_le_bytes()[0]; CHUNK])?;
        }
        Ok(())
    })?;
    studio(ctx, |ctx, server, session| {
        open_studio(ctx, server, session, STATEMENTS_PATH)?;
        let result = ctx.session_result(session, &["open", &download.url("/full.bin")])?;
        let saved = only_download(ctx, &result)?;
        ctx.assert_eq_msg(json!(DOWNLOAD_MAX_BYTES), &saved["size"], &shown(&saved))?;
        let path = PathBuf::from(text(&saved["path"]));
        private_mode(ctx, &path)?;
        let bytes = read_file(&path)?;
        ctx.assert_eq(DOWNLOAD_MAX_BYTES, bytes.len())?;
        ctx.assert_true(
            bytes
                .chunks(CHUNK)
                .enumerate()
                .all(|(n, chunk)| chunk.iter().all(|&byte| byte == n.to_le_bytes()[0])),
            "saved bytes differ from the attachment",
        )
    })
}

fn a_download_past_the_limit_is_cancelled_and_not_kept(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut endless = EndlessDownload::start()?;
    let result = studio(ctx, |ctx, server, session| {
        open_studio(ctx, server, session, STATEMENTS_PATH)?;

        let result = ctx.session_result(session, &["open", &endless.url()])?;

        ctx.assert_eq(
            json!({"name": "a.bin", "type": "application/octet-stream", "error": "too_large"}),
            only_download(ctx, &result)?,
        )?;
        ctx.assert_true(endless.closed.wait(Duration::from_secs(10)), "")?;
        assert_below(
            ctx,
            count_f64(endless.sent.load(Ordering::SeqCst)),
            count_f64(ENDLESS_LIMIT),
            "",
        )?;
        let left: Vec<String> = ctx
            .stored_files("downloads")?
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        ctx.assert_eq(Vec::<String>::new(), left)
    });
    endless.server.close();
    result
}

pub(crate) struct StreamServer {
    address: SocketAddr,
    stopped: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
}

impl StreamServer {
    pub fn start(
        answer: impl Fn(&mut TcpStream, &Request) -> io::Result<()> + Send + Sync + 'static,
    ) -> CaseOutcome<Self> {
        let listener =
            TcpListener::bind((LOOPBACK, 0)).map_err(|error| CaseError::error("OSError", error))?;
        let address = listener
            .local_addr()
            .map_err(|error| CaseError::error("OSError", error))?;
        let stopped = Arc::new(AtomicBool::new(false));
        let answer = Arc::new(answer);
        let accept = {
            let stopped = Arc::clone(&stopped);
            thread::spawn(move || {
                for connection in listener.incoming() {
                    if stopped.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(mut connection) = connection else {
                        continue;
                    };
                    let answer = Arc::clone(&answer);
                    thread::spawn(move || {
                        if let Ok(Some(request)) = read_request(&mut connection) {
                            let _ = answer(&mut connection, &request);
                        }
                    });
                }
            })
        };
        Ok(Self {
            address,
            stopped,
            accept: Some(accept),
        })
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{LOOPBACK}:{}{path}", self.address.port())
    }

    pub fn close(&mut self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = TcpStream::connect_timeout(&self.address, Duration::from_secs(5));
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
    }
}

impl Drop for StreamServer {
    fn drop(&mut self) {
        self.close();
    }
}

#[derive(Debug, Default)]
pub(crate) struct Flag {
    set: Mutex<bool>,
    changed: Condvar,
}

impl Flag {
    pub fn set(&self) {
        *locked(&self.set) = true;
        self.changed.notify_all();
    }

    pub fn wait(&self, timeout: Duration) -> bool {
        let deadline = deadline_after(timeout);
        let mut set = locked(&self.set);
        while !*set {
            let now = clock::now();
            if now >= deadline {
                return false;
            }
            set = self
                .changed
                .wait_timeout(set, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{STATEMENT, downloaded_line};

    #[test]
    fn a_downloaded_line_names_the_stored_file_and_its_size() {
        let size = STATEMENT.len();
        assert!(downloaded_line(&format!(
            "downloaded: /d/12-statement-2026-03.csv \"statement-2026-03.csv\" text/csv {size} bytes\n"
        )));
        assert!(!downloaded_line(&format!(
            "downloaded: -statement-2026-03.csv \"statement-2026-03.csv\" text/csv {size} bytes\n"
        )));
        assert!(!downloaded_line(&format!(
            "downloaded: /d/12-statement-2026-03.csv \"statement-2026-03.csv\" text/csv {size} bytes"
        )));
    }
}
