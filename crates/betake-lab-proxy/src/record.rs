use std::io::{self, Write};
use std::thread;
use std::time::Duration;

use betake_lab_targets::Host;
use tokio::sync::mpsc;
use tokio::time::timeout;

const INVALID: &str = "invalid";
const MAX_NAME_LENGTH: usize = 253;
const QUEUED_RECORDS: usize = 1024;
const QUEUE_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum Unrecorded {
    #[error(transparent)]
    Sink(io::Error),
    #[error("the records went unread for 5 seconds")]
    Stalled,
}

pub(crate) struct Halted;

pub(crate) struct Refusals {
    queue: mpsc::Sender<String>,
    failures: mpsc::Sender<Unrecorded>,
    clock: fn() -> u64,
}

impl Refusals {
    pub(crate) fn new(
        sink: Box<dyn Write + Send>,
        clock: fn() -> u64,
    ) -> io::Result<(Self, mpsc::Receiver<Unrecorded>)> {
        let (queue, lines) = mpsc::channel(QUEUED_RECORDS);
        let (failures, failed) = mpsc::channel(1);
        let writer = failures.clone();
        thread::Builder::new()
            .name("betake-lab-proxy refusals".to_owned())
            .spawn(move || write_records(sink, lines, &writer))?;
        Ok((
            Self {
                queue,
                failures,
                clock,
            },
            failed,
        ))
    }

    pub(crate) async fn record(&self, host: &str, port: u16) -> Result<(), Halted> {
        let line = format!(
            "{{\"host\":\"{}\",\"port\":{port},\"time_ms\":{}}}\n",
            recorded_host(host),
            (self.clock)()
        );
        match timeout(QUEUE_WAIT, self.queue.send(line)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(Halted),
            Err(_) => {
                let _ = self.failures.try_send(Unrecorded::Stalled);
                Err(Halted)
            }
        }
    }
}

fn write_records(
    mut sink: Box<dyn Write + Send>,
    mut lines: mpsc::Receiver<String>,
    failures: &mpsc::Sender<Unrecorded>,
) {
    while let Some(line) = lines.blocking_recv() {
        if let Err(error) = sink.write_all(line.as_bytes()).and_then(|()| sink.flush()) {
            let _ = failures.try_send(Unrecorded::Sink(error));
            return;
        }
    }
}

pub(crate) fn recorded_host(text: &str) -> String {
    let plain = !text.is_empty()
        && text.len() <= MAX_NAME_LENGTH
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'));
    if plain {
        return text.to_ascii_lowercase();
    }
    match Host::parse(text) {
        Ok(address) if text.starts_with('[') => address.to_string(),
        Ok(_) | Err(_) => INVALID.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};
    use std::sync::mpsc;

    use super::{QUEUED_RECORDS, Refusals, Unrecorded, recorded_host};

    struct Stalled(mpsc::Receiver<()>);

    impl Write for Stalled {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            let _ = self.0.recv();
            Err(io::Error::other("released"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_queue_that_stays_full_for_five_seconds_halts_instead_of_dropping_the_record() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap();
        let (release, stalled) = mpsc::channel();
        runtime.block_on(async {
            let (refusals, mut failures) = Refusals::new(Box::new(Stalled(stalled)), || 7).unwrap();
            let mut queued = 0;
            while refusals.record("blocked.test", 443).await.is_ok() {
                queued += 1;
                assert!(queued <= QUEUED_RECORDS + 1, "{queued}");
            }
            assert!(queued >= QUEUED_RECORDS, "{queued}");
            assert!(matches!(failures.recv().await, Some(Unrecorded::Stalled)));
        });
        drop(release);
    }

    #[test]
    fn a_record_holds_a_plain_name_or_an_address_and_nothing_else_a_page_chose() {
        let cases = [
            ("Fonts.GoogleAPIs.com", "fonts.googleapis.com"),
            ("xn--bcher-kva.example", "xn--bcher-kva.example"),
            ("192.0.2.1", "192.0.2.1"),
            ("127.1", "127.1"),
            ("[2001:DB8::1]", "[2001:db8::1]"),
            ("[0:0:0:0:0:0:0:1]", "invalid"),
            ("under_score.test", "invalid"),
            ("a\"b.test", "invalid"),
            ("a\\u0041.test", "invalid"),
            ("a b.test", "invalid"),
            ("a\n{\"host\":\"x\"}", "invalid"),
            ("b\u{fc}cher.example", "invalid"),
            ("", "invalid"),
        ];
        for (text, expected) in cases {
            assert_eq!(expected, recorded_host(text), "{text:?}");
        }
        assert_eq!(253, recorded_host(&"a".repeat(253)).len());
        assert_eq!("invalid", recorded_host(&"a".repeat(254)));
    }
}
