use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs::{self, DirBuilder};
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use betake_installation::{DataDir, Environment, RuntimeDir, Settings, Sources, Variable};
use betake_machine::{
    Area, ColourDepth, MachineSetup, MeasuredDisplay, MeasuredMachine, Size, identity_path,
    reset_time_zone_path,
};
use betake_profile_guard::{Authority, ProfileGuardError, SystemProbe};
use serde_json::{Value, json};

type Outcome<T = ()> = Result<T, Box<dyn Error>>;

const PROFILE_IN_USE: &str = "refused: profile_in_use";
static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileKind {
    MachineIdentity,
    ProfileAuthority,
}

impl FileKind {
    const ALL: [Self; 2] = [Self::MachineIdentity, Self::ProfileAuthority];

    fn name(self) -> &'static str {
        match self {
            Self::MachineIdentity => "machine-identity",
            Self::ProfileAuthority => "profile-authority",
        }
    }

    fn directories(self, installation: &Installation) -> Vec<PathBuf> {
        match self {
            Self::ProfileAuthority => vec![installation.data().firefox_profile_dir()],
            Self::MachineIdentity => Vec::new(),
        }
    }

    fn files(self, installation: &Installation) -> Vec<PathBuf> {
        match self {
            Self::MachineIdentity => vec![installation.data().machine_identity_path()],
            Self::ProfileAuthority => vec![installation.runtime().firefox_profile_authority_path()],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Writer {
    Python,
    Rust,
}

const ORDERS: [[Writer; 2]; 2] = [
    [Writer::Rust, Writer::Python],
    [Writer::Python, Writer::Rust],
];

type Versions = BTreeMap<&'static str, i64>;

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn private_directory(path: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(path)
}

struct Installation {
    root: PathBuf,
    environment: BTreeMap<String, String>,
    settings: Settings<()>,
}

fn path_text(path: &Path) -> Outcome<String> {
    Ok(path
        .to_str()
        .ok_or("the scratch path is not UTF-8")?
        .to_owned())
}

impl Installation {
    fn new(name: &str) -> Outcome<Self> {
        let base = std::env::temp_dir();
        let base = if base.is_absolute() {
            base
        } else {
            std::env::current_dir()?.join(base)
        };
        let root = base.join(format!(
            "betake-both-directions-{}-{}-{name}",
            std::process::id(),
            NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed)
        ));
        private_directory(&root)?;
        let (data, runtime) = (root.join("data"), root.join("runtime"));
        private_directory(&data)?;
        private_directory(&runtime)?;
        let environment = BTreeMap::from([
            (Variable::DataDir.name().to_owned(), path_text(&data)?),
            (Variable::RuntimeDir.name().to_owned(), path_text(&runtime)?),
            (
                Variable::FirefoxPatchedBrowserDir.name().to_owned(),
                path_text(&root.join("browser"))?,
            ),
        ]);
        let sources = Sources {
            registrable_site: &|_| None,
            read_file: &|_| Err(io::ErrorKind::NotFound.into()),
            load_identity: &|_| Ok(()),
            search_engines: &[],
        };
        let settings = Settings::from_env(&environment.iter().collect::<Environment>(), &sources)?;
        Ok(Self {
            root,
            environment,
            settings,
        })
    }

    fn data(&self) -> &DataDir {
        &self.settings.data_dir
    }

    fn runtime(&self) -> &RuntimeDir {
        &self.settings.runtime_dir
    }

    fn spawn_python(&self, kind: FileKind, request: Value) -> Outcome<(Child, Vec<u8>)> {
        let Value::Object(mut fields) = request else {
            return Err("a Python request is an object".into());
        };
        fields.insert("kind".into(), json!(kind.name()));
        fields.insert("environment".into(), json!(self.environment));
        let mut line = Value::Object(fields).to_string().into_bytes();
        line.push(b'\n');
        let child = Command::new("python")
            .args(["-m", "tests.disk_steps"])
            .current_dir(repository())
            .env("PYTHONPATH", repository().join("src"))
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        Ok((child, line))
    }

    fn python(&self, kind: FileKind, request: Value) -> Outcome<Value> {
        let (mut child, line) = self.spawn_python(kind, request)?;
        let written = match child.stdin.take() {
            Some(mut stdin) => stdin.write_all(&line),
            None => Err(io::ErrorKind::BrokenPipe.into()),
        };
        let output = child.wait_with_output()?;
        if !output.status.success() {
            return Err(format!(
                "python {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        written?;
        Ok(serde_json::from_slice(&output.stdout)?)
    }
}

struct PythonHolder(Child);

impl PythonHolder {
    fn start(
        installation: &Installation,
        kind: FileKind,
        request: Value,
    ) -> Outcome<(Self, Value)> {
        let (child, line) = installation.spawn_python(kind, request)?;
        let mut holder = Self(child);
        holder
            .0
            .stdin
            .as_mut()
            .ok_or("python has no stdin")?
            .write_all(&line)?;
        let mut reply = String::new();
        BufReader::new(holder.0.stdout.take().ok_or("python has no stdout")?)
            .read_line(&mut reply)?;
        if reply.is_empty() {
            let status = holder.stop()?;
            let mut stderr = String::new();
            if let Some(mut pipe) = holder.0.stderr.take() {
                pipe.read_to_string(&mut stderr)?;
            }
            return Err(format!("the Python holder stopped with {status}: {stderr}").into());
        }
        let reply = serde_json::from_str(&reply)?;
        Ok((holder, reply))
    }

    fn stop(&mut self) -> io::Result<ExitStatus> {
        drop(self.0.stdin.take());
        self.0.wait()
    }
}

impl Drop for PythonHolder {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

impl Drop for Installation {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn versions_in(text: &str, field: &'static str) -> Outcome<Versions> {
    let document: Value = serde_json::from_str(text)?;
    let version = document[field]
        .as_i64()
        .ok_or_else(|| format!("no whole {field} in {text}"))?;
    Ok(Versions::from([(field, version)]))
}

fn both_directions(
    kind: FileKind,
    steps: usize,
    step: impl Fn(Writer, &Installation, usize) -> Outcome<Value>,
    written: impl Fn(&Installation) -> Outcome<Versions>,
) -> Outcome {
    let python_writes = {
        let installation = Installation::new(kind.name())?;
        step(Writer::Python, &installation, 0)?;
        written(&installation)?
    };
    let mut observed = Vec::new();
    for order in ORDERS {
        let installation = Installation::new(kind.name())?;
        let mut seen = Vec::new();
        for index in 0..steps {
            let writer = order[index % order.len()];
            seen.push(step(writer, &installation, index)?);
            if writer == Writer::Rust {
                no_newer_than_python(kind, &written(&installation)?, &python_writes)?;
            }
        }
        observed.push(seen);
    }
    assert_eq!(
        observed[0],
        observed[1],
        "{}: Python first and Rust first saw different files",
        kind.name()
    );
    Ok(())
}

fn no_newer_than_python(kind: FileKind, rust: &Versions, python: &Versions) -> Outcome {
    for (field, written) in rust {
        let read = python
            .get(field)
            .ok_or_else(|| format!("{}: Python has written no {field} yet", kind.name()))?;
        assert!(
            written <= read,
            "{}: Rust wrote {field} {written}, newer than the {read} Python writes, so the Python that runs again on this data directory cannot read it",
            kind.name()
        );
    }
    Ok(())
}

fn text<'a>(value: &'a Value, key: &str) -> Outcome<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("no text {key} in {value}").into())
}

fn machine_spec(index: usize) -> Value {
    let display = json!({
        "screen": {"width": 2560, "height": 1440},
        "available": {"left": 0, "top": 25, "width": 2560, "height": 1415},
        "pixel_ratio": 2,
        "colour_depth": 24,
        "hdr": false,
        "refresh_rate": 120,
    });
    [
        json!({"display": null, "fonts": ["Noto Serif", "DejaVu Sans"], "logical_cores": 4, "time_zone": "UTC", "languages": ["en-US"]}),
        json!({"display": display, "fonts": ["Noto Serif", "DejaVu Sans", "Fira Mono"], "logical_cores": 8, "time_zone": "Europe/Paris", "languages": ["fr-FR", "en-US"]}),
        json!({"display": display, "fonts": ["DejaVu Sans"], "logical_cores": 8, "time_zone": "Europe/Berlin", "languages": ["de-DE"]}),
    ]
    .get(index)
    .cloned()
    .unwrap_or(Value::Null)
}

fn number(value: &Value, key: &str) -> Outcome<u64> {
    value[key]
        .as_u64()
        .ok_or_else(|| format!("no number {key} in {value}").into())
}

fn names(value: &Value, key: &str) -> Outcome<Vec<String>> {
    value[key]
        .as_array()
        .ok_or_else(|| format!("no list {key} in {value}"))?
        .iter()
        .map(|name| Ok(name.as_str().ok_or("not a name")?.to_owned()))
        .collect()
}

fn measured(spec: &Value) -> Outcome<MeasuredMachine> {
    let display = &spec["display"];
    let (screen, available) = (&display["screen"], &display["available"]);
    Ok(MeasuredMachine {
        display: if display.is_null() {
            None
        } else {
            Some(MeasuredDisplay {
                screen: Size::new(number(screen, "width")?, number(screen, "height")?)?,
                available: Area::new(
                    number(available, "left")?,
                    number(available, "top")?,
                    number(available, "width")?,
                    number(available, "height")?,
                )?,
                pixel_ratio: number(display, "pixel_ratio")?,
                colour_depth: ColourDepth::new(number(display, "colour_depth")?)?,
                hdr: display["hdr"].as_bool().ok_or("no hdr flag")?,
                refresh_rate: u32::try_from(number(display, "refresh_rate")?)?,
            })
        },
        fonts: names(spec, "fonts")?,
        logical_cores: u32::try_from(number(spec, "logical_cores")?)?,
        time_zone: text(spec, "time_zone")?.to_owned(),
        languages: names(spec, "languages")?,
    })
}

fn machine_step(writer: Writer, installation: &Installation, index: usize) -> Outcome<Value> {
    let spec = machine_spec(index);
    match writer {
        Writer::Python => installation.python(FileKind::MachineIdentity, json!({"measured": spec})),
        Writer::Rust => {
            reset_time_zone_path(Some(vec![repository().join("fixtures/machine/zoneinfo")]));
            let machine = measured(&spec)?;
            let mut setup =
                MachineSetup::new(installation.data().path(), Some(repository()), move || {
                    Ok(machine.clone())
                });
            let report = setup.apply()?;
            let previous = report
                .previous()
                .map(|identity| serde_json::from_slice::<Value>(&identity.encoded()))
                .transpose()?;
            Ok(json!({
                "previous": previous,
                "stored": fs::read_to_string(installation.data().machine_identity_path())?,
            }))
        }
    }
}

fn machine_versions(installation: &Installation) -> Outcome<Versions> {
    versions_in(
        &fs::read_to_string(installation.data().machine_identity_path())?,
        "version",
    )
}

fn rust_claim(installation: &Installation) -> Result<Authority, ProfileGuardError> {
    Authority::claim(
        &installation.data().firefox_profile_dir(),
        &installation.runtime().firefox_profile_authority_path(),
        &SystemProbe::from_process_environment(),
    )
}

fn stored_authority(installation: &Installation) -> Outcome<String> {
    Ok(fs::read_to_string(
        installation.runtime().firefox_profile_authority_path(),
    )?)
}

fn pid_in(record: &str) -> Outcome<u64> {
    let document: Value = serde_json::from_str(record)?;
    document["pid"]
        .as_u64()
        .ok_or_else(|| format!("no pid in {record}").into())
}

fn without_owner(record: &str) -> Outcome<Value> {
    let mut document: Value = serde_json::from_str(record)?;
    let fields = document
        .as_object_mut()
        .ok_or("the record is not an object")?;
    fields.remove("pid");
    fields.remove("process_start");
    Ok(document)
}

#[test]
fn the_machine_identity_continues_in_both_directions() {
    both_directions(FileKind::MachineIdentity, 3, machine_step, machine_versions).unwrap();
}

#[test]
fn the_profile_authority_record_continues_in_both_directions() {
    let reference = Installation::new("profile-authority-python").unwrap();
    let written_by_python = reference
        .python(FileKind::ProfileAuthority, json!({}))
        .unwrap();
    let installation = Installation::new(FileKind::ProfileAuthority.name()).unwrap();
    let authority_path = installation.runtime().firefox_profile_authority_path();
    let python = |request: Value| {
        installation
            .python(FileKind::ProfileAuthority, request)
            .unwrap()
    };
    let rust_pid = u64::from(std::process::id());

    let taken_by_rust = rust_claim(&installation).unwrap();
    let written_by_rust = stored_authority(&installation).unwrap();
    no_newer_than_python(
        FileKind::ProfileAuthority,
        &versions_in(&written_by_rust, "version").unwrap(),
        &versions_in(text(&written_by_python, "stored").unwrap(), "version").unwrap(),
    )
    .unwrap();
    let while_rust_holds = python(json!({}));
    let after_rust_is_gone = python(json!({"gone_pid": rust_pid}));
    drop(taken_by_rust);
    let left_by_python = stored_authority(&installation).unwrap();
    let retaken_by_rust = rust_claim(&installation).unwrap();
    let written_again = stored_authority(&installation).unwrap();
    drop(retaken_by_rust);
    let released = !authority_path.exists();

    let (mut holder, held) = PythonHolder::start(
        &installation,
        FileKind::ProfileAuthority,
        json!({"hold": true}),
    )
    .unwrap();
    let held_record = stored_authority(&installation).unwrap();
    let refused_while_python_holds = matches!(
        rust_claim(&installation),
        Err(ProfileGuardError::ProfileInUse)
    );
    let untouched = stored_authority(&installation).unwrap();
    let holder_exit = holder.stop().unwrap();
    let taken_from_holder = rust_claim(&installation).unwrap();
    let written_after_holder = stored_authority(&installation).unwrap();
    drop(taken_from_holder);

    assert_eq!("claimed", written_by_python["outcome"]);
    assert_eq!(rust_pid, pid_in(&written_by_rust).unwrap());
    assert_eq!(PROFILE_IN_USE, while_rust_holds["outcome"]);
    assert_eq!(json!(written_by_rust), while_rust_holds["stored"]);
    assert_eq!("claimed", after_rust_is_gone["outcome"]);
    assert_eq!(
        json!(left_by_python),
        after_rust_is_gone["stored"],
        "Rust's lost claim removed the record Python took over"
    );
    assert_eq!(
        after_rust_is_gone["pid"],
        json!(pid_in(&left_by_python).unwrap())
    );
    assert_eq!(
        without_owner(&left_by_python).unwrap(),
        without_owner(&written_by_rust).unwrap()
    );
    assert_eq!(rust_pid, pid_in(&written_again).unwrap());
    assert!(released, "Rust kept the record it released");
    assert_eq!("claimed", held["outcome"]);
    assert_eq!(json!(held_record), held["stored"]);
    assert_eq!(held["pid"], json!(pid_in(&held_record).unwrap()));
    assert!(
        refused_while_python_holds,
        "Rust claimed a profile a live Python holder owns"
    );
    assert_eq!(held_record, untouched);
    assert!(holder_exit.success(), "{holder_exit}");
    assert_eq!(rust_pid, pid_in(&written_after_holder).unwrap());
    assert!(!authority_path.exists());
}

#[test]
fn the_kinds_are_every_entry_python_writes_in_the_installation() {
    let installation = Installation::new("inventory").unwrap();
    machine_step(Writer::Python, &installation, 0).unwrap();
    installation
        .python(FileKind::ProfileAuthority, json!({}))
        .unwrap();
    let data = installation.data().path().to_owned();
    let runtime = installation.runtime().path().to_owned();
    let entries = |path: &Path| -> BTreeSet<PathBuf> {
        fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect()
    };
    let under = |root: &Path, paths: &[PathBuf]| -> BTreeSet<PathBuf> {
        paths
            .iter()
            .filter_map(|path| {
                let first = path.strip_prefix(root).ok()?.components().next()?;
                Some(root.join(first))
            })
            .collect()
    };
    let directories: Vec<PathBuf> = FileKind::ALL
        .into_iter()
        .flat_map(|kind| kind.directories(&installation))
        .collect();
    let files: Vec<PathBuf> = FileKind::ALL
        .into_iter()
        .flat_map(|kind| kind.files(&installation))
        .collect();
    let named: Vec<PathBuf> = directories.iter().chain(&files).cloned().collect();

    assert_eq!(under(&data, &named), entries(&data));
    assert_eq!(under(&runtime, &named), entries(&runtime));
    for directory in &directories {
        assert!(
            fs::symlink_metadata(directory).unwrap().is_dir(),
            "{}",
            directory.display()
        );
    }
    for file in &files {
        assert!(
            fs::symlink_metadata(file).unwrap().is_file(),
            "{}",
            file.display()
        );
    }
    assert_eq!(
        identity_path(&data),
        installation.data().machine_identity_path()
    );
}
