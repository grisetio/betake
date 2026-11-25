use std::fs::{self, DirBuilder};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use betake_artifacts::{ArtifactId, ArtifactStore, Captures, Downloads, Layout, Looks, Wall};
use serde_json::{Value, json};

type Outcome<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_790_251_200_000_000;
const HOUR: i64 = 60 * 60 * 1_000_000;
const DAY: i64 = 24 * HOUR;
static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(0);

fn at(micros: i64) -> Wall {
    Wall::from_micros(micros)
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(test: &str) -> io::Result<Self> {
        let base = std::env::temp_dir();
        let base = if base.is_absolute() {
            base
        } else {
            std::env::current_dir()?.join(base)
        };
        let mut builder = DirBuilder::new();
        builder.mode(0o700);
        for _ in 0..1024 {
            let seq = NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!(
                "betake-artifacts-languages-{}-{seq}-{test}",
                std::process::id()
            ));
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create a unique scratch directory",
        ))
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn python(kind: &str, path: &Path, steps: &Value) -> Outcome<Value> {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut child = Command::new("python")
        .args(["-m", "tests.artifact_store_steps", kind])
        .arg(path)
        .current_dir(&repository)
        .env("PYTHONPATH", repository.join("src"))
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("python has no stdin")?
        .write_all(steps.to_string().as_bytes())?;
    let output = child.wait_with_output()?;
    assert!(output.status.success(), "{}", output.status);
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn mode(path: &Path) -> io::Result<u32> {
    Ok(fs::symlink_metadata(path)?.mode() & 0o7777)
}

fn names(path: &Path) -> io::Result<Vec<String>> {
    let mut names = fs::read_dir(path)?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect::<io::Result<Vec<_>>>()?;
    names.sort();
    Ok(names)
}

fn text(path: &Path) -> Outcome<&str> {
    Ok(path.to_str().ok_or("path is not UTF-8")?)
}

fn listed<L: Layout>(
    store: &mut ArtifactStore<L>,
    now: i64,
) -> Outcome<Vec<(ArtifactId, Option<String>)>> {
    let mut listed: Vec<_> = store
        .artifacts(at(now))?
        .into_iter()
        .map(|artifact| (artifact.id, L::name_part(&artifact.name).map(String::from)))
        .collect();
    listed.sort();
    Ok(listed)
}

fn rust_reads_what_python_wrote<L: Layout>(kind: &str, part: Option<&str>) -> Outcome {
    let scratch = Scratch::new(&format!("python-wrote-{kind}"))?;
    let path = scratch.join(kind);
    let written = python(
        kind,
        &path,
        &json!([
            {"op": "open", "at": NOW},
            {"op": "write", "at": NOW, "name": part, "content": "first"},
            {"op": "write", "at": NOW + HOUR, "name": part, "content": "second"},
        ]),
    )?;
    let ids = written
        .as_array()
        .and_then(|results| results.get(1..))
        .ok_or("python wrote no artifacts")?
        .iter()
        .map(|id| Ok(id.as_str().ok_or("python wrote no id")?.parse()?))
        .collect::<Outcome<Vec<ArtifactId>>>()?;
    let orphan = path.join(format!(".{}.tmp", "c".repeat(32)));
    fs::write(&orphan, b"partial")?;
    fs::set_permissions(&orphan, fs::Permissions::from_mode(0o600))?;
    fs::File::options()
        .write(true)
        .open(&orphan)?
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_micros(NOW.unsigned_abs()))?;
    fs::write(path.join("unrelated"), b"leave alone")?;
    let named = |id: &ArtifactId| (*id, part.map(String::from));

    let mut store = ArtifactStore::<L>::open(&path, at(NOW + HOUR))?;

    let mut both: Vec<_> = ids.iter().map(named).collect();
    both.sort();
    assert_eq!(both, listed(&mut store, NOW + HOUR)?);
    assert_eq!(
        Some(Duration::from_secs(23 * 60 * 60)),
        store.until_next_expiry(at(NOW + HOUR))?
    );
    assert_eq!(2, store.expire(at(NOW + DAY))?);
    assert_eq!(
        ids.get(1).map(named).into_iter().collect::<Vec<_>>(),
        listed(&mut store, NOW + DAY)?
    );
    assert_eq!(1, store.purge()?);
    assert_eq!(
        Vec::<(ArtifactId, Option<String>)>::new(),
        listed(&mut store, NOW + DAY)?
    );
    assert_eq!(vec!["unrelated"], names(&path)?);
    Ok(())
}

fn python_reads_what_rust_wrote<L: Layout>(kind: &str, part: Option<&str>) -> Outcome {
    let scratch = Scratch::new(&format!("rust-wrote-{kind}"))?;
    let path = scratch.join(kind);
    let name = L::name_from_part(part).ok_or("not a name for this store")?;
    let (first, second) = ("a".repeat(32), "b".repeat(32));
    let mut store = ArtifactStore::<L>::open(&path, at(NOW))?;
    let mut artifacts = Vec::new();
    for (now, id, content) in [(NOW, &first, "first"), (NOW + HOUR, &second, "second")] {
        let id = store.write(content.as_bytes(), [id.parse()?], name.clone(), at(now))?;
        artifacts.push(store.path_of(&id, &name));
    }

    assert_eq!(
        vec![b"first".to_vec(), b"second".to_vec()],
        artifacts
            .iter()
            .map(fs::read)
            .collect::<io::Result<Vec<_>>>()?
    );
    assert_eq!(0o700, mode(&path)?);
    for artifact in &artifacts {
        assert!(fs::symlink_metadata(artifact)?.file_type().is_file());
        assert_eq!(0o600, mode(artifact)?);
    }
    let modified = fs::metadata(artifacts.first().ok_or("no artifact written")?)?;
    assert_eq!(
        i128::from(NOW) * 1_000,
        i128::from(modified.mtime()) * 1_000_000_000 + i128::from(modified.mtime_nsec())
    );
    let mut expected = vec![Value::Null];
    for artifact in &artifacts {
        expected.push(json!(text(artifact)?));
    }
    expected.extend([json!(23.0 * 60.0 * 60.0), json!(1), json!(1)]);
    assert_eq!(
        Value::Array(expected),
        python(
            kind,
            &path,
            &json!([
                {"op": "open", "at": NOW + HOUR},
                {"op": "path-of", "id": first, "name": part},
                {"op": "path-of", "id": second, "name": part},
                {"op": "next-expiry", "at": NOW + HOUR},
                {"op": "expire", "at": NOW + DAY},
                {"op": "purge"},
            ]),
        )?
    );
    assert_eq!(Vec::<String>::new(), names(&path)?);
    Ok(())
}

#[test]
fn rust_lists_expires_and_purges_what_python_wrote() {
    rust_reads_what_python_wrote::<Captures>("captures", None).unwrap();
    rust_reads_what_python_wrote::<Looks>("looks", None).unwrap();
    rust_reads_what_python_wrote::<Downloads>("downloads", Some("statement-2026-03.csv")).unwrap();
}

#[test]
fn python_reads_expires_and_purges_what_rust_wrote() {
    python_reads_what_rust_wrote::<Captures>("captures", None).unwrap();
    python_reads_what_rust_wrote::<Looks>("looks", None).unwrap();
    python_reads_what_rust_wrote::<Downloads>("downloads", Some("statement-2026-03.csv")).unwrap();
}

#[test]
fn both_refuse_a_symlinked_artifact_in_the_same_words() {
    let scratch = Scratch::new("symlinked").unwrap();
    let path = scratch.join("captures");
    ArtifactStore::<Captures>::open(&path, at(NOW)).unwrap();
    let target = scratch.join("outside");
    fs::write(&target, b"keep").unwrap();
    let link = path.join("a".repeat(32));
    symlink(&target, &link).unwrap();

    let refused = ArtifactStore::<Captures>::open(&path, at(NOW)).unwrap_err();

    assert_eq!(
        json!([{"error": refused.to_string()}]),
        python("captures", &path, &json!([{"op": "open", "at": NOW}])).unwrap()
    );
    assert_eq!(b"keep".to_vec(), fs::read(&target).unwrap());
    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}
