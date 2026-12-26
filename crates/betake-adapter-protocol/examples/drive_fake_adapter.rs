use std::error::Error;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};

use betake_adapter_protocol::types::LoadState;
use betake_adapter_protocol::{
    BrokerSession, Call, DeadlineMs, FromAdapter, MINORS, StreamId, TabId, Ticket, ops,
};

type Failure = Box<dyn Error>;

struct Pipe {
    session: BrokerSession,
    input: ChildStdin,
    output: ChildStdout,
}

impl Pipe {
    fn flush(&mut self) -> Result<(), Failure> {
        while let Some(encoded) = self.session.poll_transmit() {
            for chunk in encoded.chunks() {
                self.input.write_all(chunk)?;
            }
        }
        self.input.flush()?;
        self.session.transmitted();
        Ok(())
    }

    fn next(&mut self) -> Result<FromAdapter, Failure> {
        loop {
            if let Some(message) = self.session.poll_message()? {
                return Ok(message);
            }
            let buffer = self.session.buffer_mut();
            let filled = buffer.len();
            buffer.resize(filled + 64 * 1024, 0);
            let read = self.output.read(&mut buffer[filled..])?;
            buffer.truncate(filled + read);
            if read == 0 {
                return Err("the adapter closed its output".into());
            }
        }
    }

    fn call<C: Call>(&mut self, call: C) -> Result<Ticket<C>, Failure>
    where
        C::Output: std::fmt::Debug,
    {
        let deadline = DeadlineMs::new(30_000).ok_or("deadline")?;
        let ticket = self.session.send(call, Some(deadline))?;
        println!("-> request {} {}", ticket.id(), C::OPERATION);
        self.flush()?;
        self.until(&ticket)?;
        Ok(ticket)
    }

    fn until<C: Call>(&mut self, ticket: &Ticket<C>) -> Result<(), Failure>
    where
        C::Output: std::fmt::Debug,
    {
        loop {
            match self.next()? {
                FromAdapter::Completed(completion) => match ticket.claim(completion) {
                    Ok(outcome) => {
                        println!("<- result {} {outcome:?}", ticket.id());
                        return Ok(());
                    }
                    Err(other) => println!("<- result {} for another request", other.id()),
                },
                FromAdapter::Event(event) => println!("<- event {event:?}"),
                message @ (FromAdapter::Welcomed(_)
                | FromAdapter::Refused(_)
                | FromAdapter::Violation(_)) => {
                    return Err(format!("unexpected {message:?}").into());
                }
            }
        }
    }
}

fn main() -> Result<(), Failure> {
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fake_adapter = std::env::current_exe()?
        .parent()
        .and_then(Path::parent)
        .map(|built| built.join("betake-fake-adapter"))
        .filter(|path| path.is_file())
        .ok_or("betake-fake-adapter is not built; run cargo build --locked --bin betake-fake-adapter first")?;
    let record = std::env::args().nth(1).map_or_else(
        || std::env::temp_dir().join("betake-fake-adapter-record.jsonl"),
        PathBuf::from,
    );
    let mut child = Command::new(fake_adapter)
        .arg(crate_root.join("examples/fake_adapter_script.json"))
        .arg("--record")
        .arg(&record)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut pipe = Pipe {
        session: BrokerSession::new(MINORS.to_vec())?,
        input: child.stdin.take().ok_or("no stdin")?,
        output: child.stdout.take().ok_or("no stdout")?,
    };

    println!("-> hello {MINORS:?}");
    pipe.flush()?;
    match pipe.next()? {
        FromAdapter::Welcomed(welcome) => println!(
            "<- welcome {} {} minor {} capabilities {:?}",
            welcome.engine.name,
            welcome.engine.version,
            welcome.protocol.minor,
            welcome
                .capabilities
                .iter()
                .map(|capability| capability.as_str())
                .collect::<Vec<_>>()
        ),
        message @ (FromAdapter::Refused(_)
        | FromAdapter::Event(_)
        | FromAdapter::Completed(_)
        | FromAdapter::Violation(_)) => return Err(format!("no welcome: {message:?}").into()),
    }
    println!("<- event {:?}", pipe.next()?);

    let tab = TabId::new("tab-1");
    pipe.call(ops::Navigate {
        tab_id: tab.clone(),
        url: "https://example.test/".into(),
        wait_until: LoadState::Domcontentloaded,
    })?;
    let open = pipe.call(ops::StreamFramesOpen {
        tab_id: tab.clone(),
    })?;
    let stream = StreamId::from(open.id());
    println!(
        "   stream {stream} open: {}",
        pipe.session.is_stream_open(stream)
    );

    let settle = pipe.session.send(
        ops::Settle {
            tab_id: tab,
            include_frames: false,
            quiet_ms: 500,
            timeout_ms: 10_000,
        },
        Some(DeadlineMs::new(30_000).ok_or("deadline")?),
    )?;
    println!("-> request {} settle", settle.id());
    pipe.session.cancel(&settle)?;
    println!("-> cancel {}", settle.id());
    pipe.flush()?;
    pipe.until(&settle)?;

    pipe.call(ops::Sync {})?;
    pipe.call(ops::StreamClose { stream })?;
    println!(
        "   stream {stream} open: {}",
        pipe.session.is_stream_open(stream)
    );

    drop(pipe);
    println!("   adapter exited with {}", child.wait()?);
    println!("   the adapter recorded:");
    print!("{}", std::fs::read_to_string(&record)?);
    Ok(())
}
