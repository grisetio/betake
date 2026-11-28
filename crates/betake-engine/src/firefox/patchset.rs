use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use sha2::{Digest as _, Sha256};

use crate::files::{
    IoError, Program, ProgramError, copy_tree, create_dirs, file_name, matching, read, read_text,
    remove_tree, stem, write, write_creating,
};
use crate::http::{self, HttpError, Transport};
use crate::json::{Json, dumps_indented};
use crate::scratch::Scratch;
use crate::text::{compiled, repr, splitlines};

pub const MANIFEST_NAME: &str = "betake-patches.json";
const MANIFEST_FORMAT: i64 = 1;
const LINUX_EXECUTABLE: &str = "firefox";
const MACOS_BUNDLE_EXTENSION: &str = "app";
const GATE_TRAILER: &str = "Live-Web-Gate";
const GATE_PREFIX: &str = "MOZ_HEADLESS_";
const BUGZILLA_TRAILER: &str = "Bugzilla";
const MESSAGE_END: &str = "\n---\n";
const PRODUCT_DETAILS_URL: &str = "https://product-details.mozilla.org/1.0/firefox_versions.json";

static DIFF_HEADER: LazyLock<Regex> = LazyLock::new(|| compiled(r"^diff --git a/(\S+) b/(\S+)$"));
static HUNK_HEADER: LazyLock<Regex> =
    LazyLock::new(|| compiled(r"^@@ -(\d+)(?:,(\d+))? \+\d+(?:,\d+)? @@"));
static TRAILER: LazyLock<Regex> = LazyLock::new(|| compiled(r"^([A-Za-z][A-Za-z-]*): (.+)$"));
static SUBJECT_TAG: LazyLock<Regex> = LazyLock::new(|| compiled(r"^\[PATCH[^\]]*\]\s*"));
static VERSION_TAG: LazyLock<Regex> =
    LazyLock::new(|| compiled(r"^(\d+)\.(\d+)(?:\.(\d+))?((?:a|b)\d+|esr)?\n?$"));

#[derive(Debug, thiserror::Error)]
pub enum PatchSetError {
    #[error("{0}: not git format-patch output")]
    NotFormatPatch(String),
    #[error("{0}: changes no file")]
    ChangesNoFile(String),
    #[error("{0}: is not UTF-8 text")]
    NotText(String),
    #[error("series lists a patch twice")]
    ListedTwice,
    #[error("patches missing from series: {0}")]
    Unlisted(String),
    #[error("{0} names no tag and revision")]
    NoPin(String),
    #[error("unrecognised Firefox version {0}")]
    Version(String),
    #[error("product details name no beta or ESR version")]
    NoCanary,
    #[error("product details are not a JSON object: {0}")]
    ProductDetails(String),
    #[error("{0} has uncommitted changes")]
    Uncommitted(String),
    #[error("HEAD of {tree} does not descend from {revision}")]
    NotDescendant { tree: String, revision: String },
    #[error("patch has no diff")]
    NoDiff,
    #[error("commit {0} matches no patch in the series")]
    Unmatched(String),
    #[error("expected one app bundle in {directory}, found {found}")]
    Bundles { directory: String, found: usize },
    #[error("{tree} does not carry {name}: {error}")]
    NotCarried {
        tree: String,
        name: String,
        error: String,
    },
    #[error("missing at {reference}: {path}")]
    Missing { reference: String, path: String },
    #[error("{name} at {reference}: {error}")]
    DoesNotApply {
        name: String,
        reference: String,
        error: String,
    },
    #[error("git merge-file failed: {0}")]
    MergeFile(String),
    #[error("{0}")]
    Io(#[from] IoError),
    #[error("{0}")]
    Program(#[from] ProgramError),
    #[error("{0}")]
    Http(#[from] HttpError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    path: String,
    old_start: u64,
    old_length: u64,
}

impl Hunk {
    fn touches(&self, other: &Self) -> bool {
        self.path == other.path
            && self.old_start < other.old_start + other.old_length
            && other.old_start < self.old_start + self.old_length
    }
}

#[derive(Debug, Clone)]
pub struct Patch {
    pub path: PathBuf,
    pub name: String,
    pub subject: String,
    pub gates: Vec<String>,
    pub bugzilla: Option<String>,
    pub paths: Vec<String>,
    pub created: Vec<String>,
    hunks: Vec<Hunk>,
    added_lines: Vec<String>,
    pub sha256: String,
}

fn number(text: &str) -> u64 {
    text.parse().unwrap_or(u64::MAX)
}

impl Patch {
    pub fn load(path: &Path) -> Result<Self, PatchSetError> {
        let data = read(path)?;
        let shown = file_name(path);
        let text = std::str::from_utf8(&data).map_err(|_| PatchSetError::NotText(shown.clone()))?;
        let Some((message, body)) = text.split_once(MESSAGE_END) else {
            return Err(PatchSetError::NotFormatPatch(shown));
        };
        let mut subject_lines: Vec<String> = Vec::new();
        let mut trailers: Vec<(String, String)> = Vec::new();
        let mut in_subject = false;
        for line in splitlines(message) {
            if let Some(subject) = line.strip_prefix("Subject: ") {
                subject_lines = vec![SUBJECT_TAG.replace(subject, "").into_owned()];
                in_subject = true;
            } else if in_subject && line.starts_with(' ') {
                subject_lines.push(line.trim().to_owned());
            } else {
                in_subject = false;
                if let Some(trailer) = TRAILER.captures(line) {
                    let key = trailer.get(1).map_or("", |found| found.as_str());
                    let value = trailer.get(2).map_or("", |found| found.as_str());
                    trailers.push((key.to_owned(), value.trim().to_owned()));
                }
            }
        }
        let mut paths = Vec::new();
        let mut created = Vec::new();
        let mut hunks = Vec::new();
        let mut added = Vec::new();
        let mut current: Option<String> = None;
        for line in splitlines(body) {
            if let Some(header) = DIFF_HEADER.captures(line) {
                let target = header.get(2).map_or("", |found| found.as_str()).to_owned();
                paths.push(target.clone());
                current = Some(target);
                continue;
            }
            if let Some(file) = &current {
                if line.starts_with("new file mode") {
                    created.push(file.clone());
                    continue;
                }
                if let Some(hunk) = HUNK_HEADER.captures(line) {
                    hunks.push(Hunk {
                        path: file.clone(),
                        old_start: hunk.get(1).map_or(0, |found| number(found.as_str())),
                        old_length: hunk.get(2).map_or(1, |found| number(found.as_str())),
                    });
                    continue;
                }
            }
            if let Some(line) = line.strip_prefix('+')
                && !line.starts_with("++")
            {
                added.push(line.to_owned());
            }
        }
        if paths.is_empty() {
            return Err(PatchSetError::ChangesNoFile(shown));
        }
        let trailer = |wanted: &'static str| {
            trailers
                .iter()
                .filter(move |(key, _)| key == wanted)
                .map(|(_, value)| value.clone())
        };
        Ok(Self {
            path: path.to_path_buf(),
            name: stem(path),
            subject: subject_lines.join(" "),
            gates: trailer(GATE_TRAILER).collect(),
            bugzilla: trailer(BUGZILLA_TRAILER).next(),
            paths,
            created,
            hunks,
            added_lines: added,
            sha256: hex(&Sha256::digest(&data)),
        })
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub struct PatchSet {
    engine_dir: PathBuf,
    pub patches: Vec<Patch>,
}

impl PatchSet {
    pub fn load(engine_dir: &Path) -> Result<Self, PatchSetError> {
        let series = read_text(&engine_dir.join("series"))?;
        let names: Vec<&str> = splitlines(&series)
            .into_iter()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .collect();
        if names.iter().collect::<BTreeSet<_>>().len() != names.len() {
            return Err(PatchSetError::ListedTwice);
        }
        let directory = engine_dir.join("patches");
        let listed: BTreeSet<PathBuf> = names.iter().map(|name| directory.join(name)).collect();
        let unlisted: Vec<String> = matching(&directory, "", ".patch")?
            .into_iter()
            .filter(|path| !listed.contains(path))
            .map(|path| file_name(&path))
            .collect();
        if !unlisted.is_empty() {
            return Err(PatchSetError::Unlisted(unlisted.join(", ")));
        }
        Ok(Self {
            engine_dir: engine_dir.to_path_buf(),
            patches: names
                .iter()
                .map(|name| Patch::load(&directory.join(name)))
                .collect::<Result<_, _>>()?,
        })
    }

    pub fn pinned(&self) -> Result<(String, String), PatchSetError> {
        let path = self.engine_dir.join("REVISION");
        let text = read_text(&path)?;
        match text.split_whitespace().collect::<Vec<_>>().as_slice() {
            [tag, revision] => Ok(((*tag).to_owned(), (*revision).to_owned())),
            _ => Err(PatchSetError::NoPin(path.display().to_string())),
        }
    }

    pub fn touched_paths(&self) -> Vec<String> {
        self.patches
            .iter()
            .flat_map(|patch| patch.paths.iter().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    pub fn created_paths(&self) -> BTreeSet<String> {
        self.patches
            .iter()
            .flat_map(|patch| patch.created.iter().cloned())
            .collect()
    }

    pub fn rule_violations(&self) -> Vec<String> {
        let mut violations = Vec::new();
        for patch in &self.patches {
            if patch.gates.is_empty() {
                violations.push(format!(
                    "{}: declares no {GATE_TRAILER} trailer",
                    patch.name
                ));
            }
            for gate in &patch.gates {
                if !gate.starts_with(GATE_PREFIX) {
                    violations.push(format!("{}: gate {gate} is not {GATE_PREFIX}*", patch.name));
                }
                if !patch
                    .added_lines
                    .iter()
                    .any(|line| line.contains(gate.as_str()))
                {
                    violations.push(format!("{}: never reads its gate {gate}", patch.name));
                }
            }
        }
        for (index, left) in self.patches.iter().enumerate() {
            for right in self.patches.iter().skip(index + 1) {
                for first in &left.hunks {
                    for second in &right.hunks {
                        if first.touches(second) {
                            violations.push(format!(
                                "{} and {}: share context in {} near line {}",
                                left.name,
                                right.name,
                                first.path,
                                first.old_start.max(second.old_start)
                            ));
                        }
                    }
                }
            }
        }
        violations
    }
}

pub trait Source {
    fn fetch(&mut self, reference: &str, path: &str) -> Result<Option<Vec<u8>>, PatchSetError>;
}

pub struct Directory(pub PathBuf);

impl Source for Directory {
    fn fetch(&mut self, _reference: &str, path: &str) -> Result<Option<Vec<u8>>, PatchSetError> {
        let source = self.0.join(path);
        if source.is_file() {
            return Ok(Some(read(&source)?));
        }
        Ok(None)
    }
}

pub struct GitHub<T: Transport>(pub T);

impl<T: Transport> Source for GitHub<T> {
    fn fetch(&mut self, reference: &str, path: &str) -> Result<Option<Vec<u8>>, PatchSetError> {
        let url =
            format!("https://raw.githubusercontent.com/mozilla-firefox/firefox/{reference}/{path}");
        let opened = http::open(&mut self.0, &url)?;
        if opened.status == 404 {
            return Ok(None);
        }
        Ok(Some(opened.bytes()?))
    }
}

pub fn apply_patch(
    tree: &Path,
    patch: &Patch,
    options: &[&str],
) -> Result<Option<String>, PatchSetError> {
    let ceiling = tree.parent().unwrap_or(tree).display().to_string();
    let ran = Program::git()
        .arguments(["apply"])
        .arguments(options)
        .arguments(["--whitespace=nowarn", "-p1"])
        .path_argument(&patch.path)
        .directory(tree)
        .variable("GIT_CEILING_DIRECTORIES", ceiling)
        .run()?;
    if ran.succeeded() {
        return Ok(None);
    }
    let joined = ran.stderr_text().split('\n').collect::<Vec<_>>().join("; ");
    let trimmed = joined.trim_matches([';', ' ']);
    if trimmed.is_empty() {
        return Ok(Some(format!(
            "git apply exited {}",
            ran.code
                .map_or_else(|| "on a signal".to_owned(), |code| code.to_string())
        )));
    }
    Ok(Some(trimmed.to_owned()))
}

pub struct Outcome {
    pub case: String,
    pub error: Option<String>,
}

pub fn apply_cases(patches: &[Patch]) -> Vec<(String, Vec<&Patch>)> {
    let mut cases: Vec<(String, Vec<&Patch>)> = patches
        .iter()
        .map(|patch| (format!("{} alone", patch.name), vec![patch]))
        .collect();
    for (first_index, first) in patches.iter().enumerate() {
        for (second_index, second) in patches.iter().enumerate() {
            if first_index != second_index {
                cases.push((
                    format!("{} then {}", first.name, second.name),
                    vec![first, second],
                ));
            }
        }
    }
    if patches.len() > 2 {
        cases.push(("all in series order".to_owned(), patches.iter().collect()));
        cases.push((
            "all in reverse order".to_owned(),
            patches.iter().rev().collect(),
        ));
    }
    cases
}

pub fn check_ref(
    patch_set: &PatchSet,
    reference: &str,
    source: &mut dyn Source,
) -> Result<Vec<Outcome>, PatchSetError> {
    let created = patch_set.created_paths();
    let scratch = Scratch::new("betake-patches-")?;
    let base = scratch.path().join("base");
    create_dirs(&base)?;
    let mut missing = BTreeSet::new();
    for path in patch_set.touched_paths() {
        if created.contains(&path) {
            continue;
        }
        match source.fetch(reference, &path)? {
            Some(content) => write_creating(&base.join(&path), &content)?,
            None => {
                missing.insert(path);
            }
        }
    }
    let mut outcomes = Vec::new();
    for (index, (case, patches)) in apply_cases(&patch_set.patches).into_iter().enumerate() {
        let absent = patches
            .iter()
            .flat_map(|patch| patch.paths.iter())
            .filter(|path| missing.contains(*path))
            .min();
        if let Some(absent) = absent {
            outcomes.push(Outcome {
                case,
                error: Some(format!("missing at {reference}: {absent}")),
            });
            continue;
        }
        let tree = scratch.path().join(format!("case-{index}"));
        copy_tree(&base, &tree)?;
        let mut error = None;
        for patch in patches {
            if let Some(failure) = apply_patch(&tree, patch, &[])? {
                error = Some(format!("{}: {failure}", patch.name));
                break;
            }
        }
        outcomes.push(Outcome { case, error });
        remove_tree(&tree)?;
    }
    Ok(outcomes)
}

pub fn version_tag(version: &str) -> Result<String, PatchSetError> {
    if !VERSION_TAG.is_match(version) {
        return Err(PatchSetError::Version(repr(version)));
    }
    Ok(format!("FIREFOX_{}_RELEASE", version.replace('.', "_")))
}

pub fn canary_refs(product_details: &serde_json::Value) -> Result<Vec<String>, PatchSetError> {
    let named = |key: &str| {
        product_details
            .get(key)
            .and_then(serde_json::Value::as_str)
            .filter(|value| !value.is_empty())
    };
    let beta = named("LATEST_FIREFOX_DEVEL_VERSION");
    let esr = named("FIREFOX_ESR_NEXT").or_else(|| named("FIREFOX_ESR"));
    let (Some(beta), Some(esr)) = (beta, esr) else {
        return Err(PatchSetError::NoCanary);
    };
    Ok(vec![version_tag(beta)?, version_tag(esr)?])
}

pub fn product_details(transport: &mut dyn Transport) -> Result<serde_json::Value, PatchSetError> {
    let bytes = http::open(transport, PRODUCT_DETAILS_URL)?.bytes()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|error| PatchSetError::ProductDetails(error.to_string()))?;
    if !value.is_object() {
        return Err(PatchSetError::ProductDetails("not an object".to_owned()));
    }
    Ok(value)
}

pub fn report(
    out: &mut dyn Write,
    patch_set: &PatchSet,
    references: &[String],
    source: &mut dyn Source,
) -> Result<u8, PatchSetError> {
    let mut failed = false;
    for violation in patch_set.rule_violations() {
        failed = true;
        emit(out, &format!("rule\t{violation}"));
    }
    for reference in references {
        for outcome in check_ref(patch_set, reference, source)? {
            let status = match &outcome.error {
                None => "ok".to_owned(),
                Some(error) => {
                    failed = true;
                    format!("FAILED\t{error}")
                }
            };
            emit(out, &format!("{reference}\t{}\t{status}", outcome.case));
        }
    }
    Ok(u8::from(failed))
}

pub fn emit(out: &mut dyn Write, line: &str) {
    let _ = writeln!(out, "{line}");
}

fn git_output(
    tree: &Path,
    arguments: &[&str],
    input: Option<&[u8]>,
) -> Result<Vec<u8>, PatchSetError> {
    let mut program = Program::git()
        .arguments(["-C"])
        .path_argument(tree)
        .arguments(arguments);
    if let Some(input) = input {
        program = program.input(input);
    }
    Ok(program.checked()?)
}

fn patch_id(diff: &[u8], tree: &Path) -> Result<String, PatchSetError> {
    let output = git_output(tree, &["patch-id", "--stable"], Some(diff))?;
    String::from_utf8_lossy(&output)
        .split_whitespace()
        .next()
        .map(str::to_owned)
        .ok_or(PatchSetError::NoDiff)
}

pub fn applied_patches<'a>(
    patch_set: &'a PatchSet,
    tree: &Path,
    revision: &str,
) -> Result<Vec<&'a Patch>, PatchSetError> {
    let shown = tree.display().to_string();
    if !String::from_utf8_lossy(&git_output(
        tree,
        &["status", "--porcelain", "--untracked-files=no"],
        None,
    )?)
    .trim()
    .is_empty()
    {
        return Err(PatchSetError::Uncommitted(shown));
    }
    let ancestry = Program::git()
        .arguments(["-C"])
        .path_argument(tree)
        .arguments(["merge-base", "--is-ancestor", revision, "HEAD"])
        .run()?;
    if !ancestry.succeeded() {
        return Err(PatchSetError::NotDescendant {
            tree: shown,
            revision: revision.to_owned(),
        });
    }
    let mut by_id: Vec<(String, &Patch)> = Vec::new();
    for patch in &patch_set.patches {
        by_id.push((patch_id(&read(&patch.path)?, tree)?, patch));
    }
    let range = format!("{revision}..HEAD");
    let commits = git_output(tree, &["rev-list", "--reverse", &range], None)?;
    let mut applied = Vec::new();
    for commit in String::from_utf8_lossy(&commits).split_whitespace() {
        let identifier = patch_id(
            &git_output(tree, &["show", "--format=", commit], None)?,
            tree,
        )?;
        let patch = by_id
            .iter()
            .rev()
            .find(|(known, _)| *known == identifier)
            .map(|(_, patch)| *patch)
            .ok_or_else(|| PatchSetError::Unmatched(commit.to_owned()))?;
        applied.push(patch);
    }
    Ok(applied)
}

pub fn manifest_document(tag: &str, revision: &str, patches: &[&Patch]) -> Json {
    Json::Object(vec![
        ("format", Json::Int(MANIFEST_FORMAT)),
        ("tag", Json::text(tag)),
        ("revision", Json::text(revision)),
        (
            "patches",
            Json::List(
                patches
                    .iter()
                    .map(|patch| {
                        Json::Object(vec![
                            ("name", Json::text(&patch.name)),
                            ("subject", Json::text(&patch.subject)),
                            ("gates", Json::texts(&patch.gates)),
                            ("sha256", Json::text(&patch.sha256)),
                            (
                                "bugzilla",
                                patch.bugzilla.as_deref().map_or(Json::Null, Json::text),
                            ),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
}

pub fn series_document(patch_set: &PatchSet) -> Result<String, PatchSetError> {
    let (tag, revision) = patch_set.pinned()?;
    let patches: Vec<&Patch> = patch_set.patches.iter().collect();
    Ok(dumps_indented(&manifest_document(&tag, &revision, &patches)) + "\n")
}

pub fn app_bundle(app_dir: &Path) -> Result<PathBuf, PatchSetError> {
    if app_dir.join(LINUX_EXECUTABLE).is_file() {
        return Ok(app_dir.to_path_buf());
    }
    let bundles = matching(app_dir, "", &format!(".{MACOS_BUNDLE_EXTENSION}"))?;
    match bundles.as_slice() {
        [bundle] => Ok(bundle.clone()),
        _ => Err(PatchSetError::Bundles {
            directory: app_dir.display().to_string(),
            found: bundles.len(),
        }),
    }
}

pub fn manifest_path(app: &Path) -> PathBuf {
    if app
        .extension()
        .is_some_and(|extension| extension == MACOS_BUNDLE_EXTENSION)
    {
        return app.join("Contents").join("Resources").join(MANIFEST_NAME);
    }
    app.join(MANIFEST_NAME)
}

pub fn write_manifest(
    patch_set: &PatchSet,
    tree: &Path,
    tag: &str,
    revision: &str,
    app_dir: &Path,
) -> Result<PathBuf, PatchSetError> {
    let applied = applied_patches(patch_set, tree, revision)?;
    let document = dumps_indented(&manifest_document(tag, revision, &applied)) + "\n";
    let target = manifest_path(&app_bundle(app_dir)?);
    write(&target, document.as_bytes())?;
    Ok(target)
}

pub fn write_tree_manifest(
    patch_set: &PatchSet,
    tree: &Path,
    app_dir: &Path,
) -> Result<PathBuf, PatchSetError> {
    for patch in &patch_set.patches {
        if let Some(error) = apply_patch(tree, patch, &["--check", "--reverse"])? {
            return Err(PatchSetError::NotCarried {
                tree: tree.display().to_string(),
                name: patch.name.clone(),
                error,
            });
        }
    }
    let document = series_document(patch_set)?;
    let target = manifest_path(&app_bundle(app_dir)?);
    write(&target, document.as_bytes())?;
    Ok(target)
}
