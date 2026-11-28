use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

use regex::Regex;
use thiserror::Error;

use crate::python_definitions::{Definition, Kind, module_definitions};
use crate::toml_tables::tables;
use crate::{glob, posix_path, shell};

pub const INSTRUCTIONS_NAME: &str = "AGENTS.md";
pub const DECISIONS_INDEX: &str = "docs/decisions.md";
const DECISIONS_DIRECTORY: &str = "docs/decisions";
const CODE_SUFFIXES: [&str; 10] = [
    ".go", ".js", ".json", ".mjs", ".nix", ".py", ".rs", ".sh", ".toml", ".ts",
];
const PATH_SUFFIXES: [&str; 3] = [".md", ".lock", ".patch"];
const OWN_FILES: [&str; 2] = [
    "crates/betake-done/src/claims.rs",
    "crates/betake-done/tests/claims.rs",
];
const EXTERNAL_TOOLS: [&str; 1] = ["gh"];
const CARGO_LOCK: &str = "Cargo.lock";
const CARGO_SUBCOMMANDS: [&str; 10] = [
    "build", "check", "clippy", "deny", "fmt", "machete", "nextest", "run", "test", "tree",
];
const CARGO_PACKAGE_OPTIONS: [&str; 2] = ["-p", "--package"];
const EXECUTABLE_MODE: &str = "100755";
const DEFAULT_DISCOVER_PATTERN: &str = "test*.py";
const UNIT_STEP: [&str; 2] = ["ci/tier1", "unit"];
const UNIT_DIRECTORY: &str = "tests";
const DEVENV_TEST: &str = "enterTest";

#[expect(
    clippy::unwrap_used,
    reason = "the patterns are constants that compile"
)]
static FENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?ms)^```[^\n]*\n(.*?)^```[ \t]*$").unwrap());
#[expect(
    clippy::unwrap_used,
    reason = "the patterns are constants that compile"
)]
static SPAN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`([^`\n]+)`").unwrap());
#[expect(
    clippy::unwrap_used,
    reason = "the patterns are constants that compile"
)]
static LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[[^\]]*\]\(([^) \t\n\r\x0B\x0C]+)\)").unwrap());
#[expect(
    clippy::unwrap_used,
    reason = "the patterns are constants that compile"
)]
static DEVENV_SCRIPT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"scripts\.([A-Za-z0-9_-]+)\.exec").unwrap());
#[expect(
    clippy::unwrap_used,
    reason = "the patterns are constants that compile"
)]
static DATED_HEADING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^## .+ \([0-9]{4}-[0-9]{2}-[0-9]{2}[^()]*\)$").unwrap());

#[derive(Debug, Error)]
pub enum ClaimsError {
    #[error("git ls-files could not run: {0}")]
    Listing(io::Error),
    #[error("git ls-files failed: {0}")]
    ListingFailed(String),
    #[error("{path} cannot be read: {source}")]
    Read { path: PathBuf, source: io::Error },
    #[error("pyproject.toml has no [project] table")]
    Project,
}

#[derive(Debug, Clone, Default)]
pub struct Repository {
    pub tracked: BTreeSet<String>,
    pub executables: BTreeSet<String>,
    pub ignored: BTreeSet<String>,
    pub devenv_scripts: BTreeSet<String>,
    pub devenv_test: bool,
    pub console_scripts: BTreeSet<String>,
    pub cargo_binaries: BTreeSet<String>,
    pub extras: BTreeSet<String>,
    pub crates: BTreeSet<String>,
    pub workspace_crates: BTreeSet<String>,
    pub code: String,
    pub sources: BTreeMap<String, String>,
}

fn is_word_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_' || character == '-'
}

impl Repository {
    fn holds(&self, path: &str) -> bool {
        let plain = path.trim_end_matches('/');
        let inside = format!("{plain}/");
        self.tracked.contains(plain) || self.tracked.iter().any(|name| name.starts_with(&inside))
    }

    fn matches(&self, pattern: &str) -> bool {
        self.tracked.iter().any(|name| glob::matches(name, pattern))
    }

    fn ignores(&self, path: &str) -> bool {
        self.ignored
            .iter()
            .any(|directory| path.starts_with(directory.as_str()))
    }

    fn names(&self, word: &str) -> bool {
        if word.is_empty() {
            return !self.code.is_empty();
        }
        let mut from = 0;
        while let Some(found) = self.code.get(from..).and_then(|rest| rest.find(word)) {
            let start = from + found;
            let end = start + word.len();
            let before = self
                .code
                .get(..start)
                .and_then(|head| head.chars().next_back());
            let after = self.code.get(end..).and_then(|tail| tail.chars().next());
            if !before.is_some_and(is_word_character) && !after.is_some_and(is_word_character) {
                return true;
            }
            from = start
                + self
                    .code
                    .get(start..)
                    .and_then(|rest| rest.chars().next())
                    .map_or(1, char::len_utf8);
        }
        false
    }

    pub fn top_level_directories(&self) -> BTreeSet<String> {
        self.tracked
            .iter()
            .filter_map(|name| name.split_once('/'))
            .map(|(directory, _)| directory.to_owned())
            .collect()
    }

    fn is_command(&self, word: &str) -> bool {
        EXTERNAL_TOOLS.contains(&word)
            || self.devenv_scripts.contains(word)
            || self.console_scripts.contains(word)
            || self.cargo_binaries.contains(word)
            || self.executables.contains(word)
    }
}

fn read(root: &Path, name: &str) -> Result<String, ClaimsError> {
    let path = root.join(name);
    fs::read(&path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .map_err(|source| ClaimsError::Read { path, source })
}

fn locked_packages(root: &Path) -> Result<Vec<(String, bool)>, ClaimsError> {
    if !root.join(CARGO_LOCK).exists() {
        return Ok(Vec::new());
    }
    Ok(tables(&read(root, CARGO_LOCK)?)
        .into_iter()
        .filter(|table| table.repeated && table.header == "package")
        .filter_map(|table| Some((table.get("name")?.to_owned(), table.get("source").is_none())))
        .collect())
}

fn cargo_binaries(
    root: &Path,
    tracked: &BTreeSet<String>,
) -> Result<BTreeSet<String>, ClaimsError> {
    let mut names = BTreeSet::new();
    for manifest in tracked {
        let parts: Vec<&str> = manifest.split('/').collect();
        let [crates, directory, file] = parts.as_slice() else {
            continue;
        };
        if *crates != "crates" || *file != "Cargo.toml" {
            continue;
        }
        let declared = tables(&read(root, manifest)?);
        let binaries: Vec<&str> = declared
            .iter()
            .filter(|table| table.repeated && table.header == "bin")
            .filter_map(|table| table.get("name"))
            .collect();
        names.extend(binaries.iter().map(|name| (*name).to_owned()));
        if tracked.contains(&format!("crates/{directory}/src/main.rs"))
            && binaries.is_empty()
            && let Some(package) = declared
                .iter()
                .find(|table| !table.repeated && table.header == "package")
                .and_then(|table| table.get("name"))
        {
            names.insert(package.to_owned());
        }
    }
    names.extend(
        tracked
            .iter()
            .filter(|name| glob::matches(name, "crates/*/src/bin/*.rs"))
            .map(|name| posix_path::stem(name).to_owned()),
    );
    Ok(names)
}

fn project_keys(pyproject: &str, header: &str) -> BTreeSet<String> {
    tables(pyproject)
        .iter()
        .filter(|table| !table.repeated && table.header == header)
        .flat_map(|table| table.names().map(str::to_owned).collect::<Vec<_>>())
        .collect()
}

pub fn load_repository(root: &Path) -> Result<Repository, ClaimsError> {
    let listing = Command::new("git")
        .args(["ls-files", "-s", "-z"])
        .current_dir(root)
        .output()
        .map_err(ClaimsError::Listing)?;
    if !listing.status.success() {
        return Err(ClaimsError::ListingFailed(
            String::from_utf8_lossy(&listing.stderr)
                .trim_end()
                .to_owned(),
        ));
    }
    let listing = String::from_utf8_lossy(&listing.stdout);
    let modes: BTreeMap<String, String> = listing
        .split('\0')
        .filter(|entry| !entry.is_empty())
        .filter_map(|entry| {
            let (stage, name) = entry.split_once('\t')?;
            Some((name.to_owned(), stage.split(' ').next()?.to_owned()))
        })
        .collect();
    let tracked: BTreeSet<String> = modes.keys().cloned().collect();
    let executables: BTreeSet<String> = modes
        .iter()
        .filter(|(_, mode)| *mode == EXECUTABLE_MODE)
        .map(|(name, _)| name.clone())
        .collect();
    let devenv = read(root, "devenv.nix")?;
    let pyproject = read(root, "pyproject.toml")?;
    if !tables(&pyproject)
        .iter()
        .any(|table| table.header == "project")
    {
        return Err(ClaimsError::Project);
    }
    let packages = locked_packages(root)?;
    let mut code = Vec::new();
    for name in &tracked {
        if !OWN_FILES.contains(&name.as_str())
            && (CODE_SUFFIXES.contains(&posix_path::suffix(name)) || executables.contains(name))
        {
            code.push(read(root, name)?);
        }
    }
    let mut sources = BTreeMap::new();
    for name in tracked.iter().filter(|name| name.ends_with(".py")) {
        sources.insert(name.clone(), read(root, name)?);
    }
    Ok(Repository {
        ignored: read(root, ".gitignore")?
            .lines()
            .filter(|line| line.ends_with('/'))
            .map(str::to_owned)
            .collect(),
        devenv_scripts: DEVENV_SCRIPT
            .captures_iter(&devenv)
            .filter_map(|found| found.get(1))
            .map(|name| name.as_str().to_owned())
            .collect(),
        devenv_test: devenv.contains(DEVENV_TEST),
        console_scripts: project_keys(&pyproject, "project.scripts"),
        cargo_binaries: cargo_binaries(root, &tracked)?,
        extras: project_keys(&pyproject, "project.optional-dependencies"),
        crates: packages.iter().map(|(name, _)| name.clone()).collect(),
        workspace_crates: packages
            .iter()
            .filter(|(_, local)| *local)
            .map(|(name, _)| name.clone())
            .collect(),
        code: code.join("\n"),
        sources,
        tracked,
        executables,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claims {
    pub spans: Vec<String>,
    pub links: Vec<String>,
}

pub fn claims(text: &str) -> Claims {
    let mut spans: Vec<String> = FENCE
        .captures_iter(text)
        .filter_map(|block| block.get(1))
        .flat_map(|block| crate::text::lines(block.as_str()))
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    let prose = FENCE.replace_all(text, "");
    spans.extend(
        SPAN.captures_iter(&prose)
            .filter_map(|span| span.get(1))
            .map(|span| span.as_str().to_owned()),
    );
    let links = LINK
        .captures_iter(&SPAN.replace_all(&prose, ""))
        .filter_map(|link| link.get(1))
        .map(|link| link.as_str().to_owned())
        .collect();
    Claims { spans, links }
}

fn is_placeholder(word: &str) -> bool {
    word.strip_prefix('<')
        .and_then(|rest| rest.strip_suffix('>'))
        .is_some_and(|inside| {
            !inside.is_empty() && inside.chars().all(|c| c.is_ascii_lowercase() || c == '-')
        })
}

fn is_identifier(word: &str) -> bool {
    let mut characters = word.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn is_test_name(word: &str) -> bool {
    word.strip_prefix("tests.")
        .is_some_and(|rest| rest.split('.').all(is_identifier))
}

fn assigned_variable(word: &str) -> Option<&str> {
    let (variable, _) = word.split_once('=')?;
    let mut characters = variable.chars();
    (characters
        .next()
        .is_some_and(|first| first.is_ascii_uppercase())
        && characters.all(|character| {
            character.is_ascii_uppercase() || character.is_ascii_digit() || character == '_'
        }))
    .then_some(variable)
}

fn has_scheme(target: &str) -> bool {
    let Some((scheme, _)) = target.split_once(':') else {
        return false;
    };
    let mut characters = scheme.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_lowercase())
        && characters.all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || "+.-".contains(character)
        })
}

fn path_problem(path: &str, repository: &Repository) -> Option<String> {
    let literal = path.split('<').next().unwrap_or(path);
    if repository.ignores(literal) {
        return None;
    }
    if glob::is_pattern(literal) {
        return (!repository.matches(literal)).then(|| format!("{path} matches no tracked file"));
    }
    (!repository.holds(literal)).then(|| format!("{path} is not tracked"))
}

fn looks_like_path(word: &str, repository: &Repository) -> bool {
    let suffix = posix_path::suffix(word);
    word.contains('/')
        || word.contains('*')
        || word.starts_with('.')
        || CODE_SUFFIXES.contains(&suffix)
        || PATH_SUFFIXES.contains(&suffix)
        || repository.tracked.contains(word)
}

fn word_problem(word: &str, repository: &Repository) -> Option<String> {
    if is_placeholder(word) {
        return None;
    }
    if word.starts_with('-') {
        if !word.starts_with("--") {
            return None;
        }
        return (!repository.names(word)).then(|| format!("no code defines {word}"));
    }
    if is_test_name(word) {
        return unittest_name_problem(word, repository);
    }
    if repository.crates.contains(word) {
        return None;
    }
    if looks_like_path(word, repository) {
        return path_problem(word, repository);
    }
    (!repository.names(word)).then(|| format!("no code names {word}"))
}

fn argument_problem(words: &[String], repository: &Repository) -> Option<String> {
    for word in words {
        if is_placeholder(word) {
            return None;
        }
        if let Some(problem) = word_problem(word, repository) {
            return Some(problem);
        }
    }
    None
}

fn discover_problem(words: &[String], repository: &Repository) -> Option<String> {
    let mut directory = ".";
    let mut pattern = DEFAULT_DISCOVER_PATTERN;
    let mut options = words.iter();
    while let Some(option) = options.next() {
        match option.as_str() {
            "-s" => directory = options.next().map_or("", String::as_str),
            "-p" => pattern = options.next().map_or("", String::as_str),
            other => return Some(format!("unittest discover takes no {other} here")),
        }
    }
    if !repository.holds(directory) {
        return Some(format!("{directory} is not tracked"));
    }
    if !repository.matches(&posix_path::join(directory, pattern)) {
        return Some(format!("{pattern} matches no tracked file in {directory}"));
    }
    None
}

fn unittest_name_problem(name: &str, repository: &Repository) -> Option<String> {
    let parts: Vec<&str> = name.split('.').collect();
    for length in (1..=parts.len()).rev() {
        let module = format!("{}.py", parts.get(..length).unwrap_or_default().join("/"));
        if repository.tracked.contains(&module) {
            return member_problem(&module, parts.get(length..).unwrap_or_default(), repository);
        }
    }
    Some(format!("{name} names no tracked test module"))
}

fn class_scope<'a>(
    owner: &'a Definition,
    classes: &HashMap<&str, &'a Definition>,
) -> Vec<&'a Definition> {
    let mut scope: Vec<&Definition> = owner.body.iter().collect();
    for base in &owner.bases {
        if let Some(inherited) = classes.get(base.as_str()) {
            scope.extend(class_scope(inherited, classes));
        }
    }
    scope
}

fn member_problem(module: &str, members: &[&str], repository: &Repository) -> Option<String> {
    let body = module_definitions(repository.sources.get(module).map_or("", String::as_str));
    let classes: HashMap<&str, &Definition> = body
        .iter()
        .filter(|definition| definition.kind == Kind::Class)
        .map(|definition| (definition.name.as_str(), definition))
        .collect();
    let mut scope: Vec<&Definition> = body.iter().collect();
    for (index, member) in members.iter().enumerate() {
        if is_placeholder(member) {
            return None;
        }
        let Some(definition) = scope.iter().find(|definition| definition.name == *member) else {
            let named = members.get(..=index).unwrap_or_default().join(".");
            return Some(format!("{module} defines no {named}"));
        };
        scope = match definition.kind {
            Kind::Class => class_scope(definition, &classes),
            Kind::Function => Vec::new(),
        };
    }
    None
}

fn unittest_problem(words: &[String], repository: &Repository) -> Option<String> {
    let Some(first) = words.first() else {
        return Some("unittest needs a module or discover".to_owned());
    };
    if first == "discover" {
        return discover_problem(words.get(1..).unwrap_or_default(), repository);
    }
    for word in words {
        if is_placeholder(word) {
            return None;
        }
        if word.starts_with('-') {
            continue;
        }
        if let Some(problem) = unittest_name_problem(word, repository) {
            return Some(problem);
        }
    }
    None
}

fn module_problem(words: &[String], repository: &Repository) -> Option<String> {
    let [option, module, rest @ ..] = words else {
        return Some("python runs here only as python -m <module>".to_owned());
    };
    if option != "-m" {
        return Some("python runs here only as python -m <module>".to_owned());
    }
    if module == "unittest" {
        return unittest_problem(rest, repository);
    }
    let path = module.replace('.', "/");
    if !repository.tracked.contains(&format!("{path}.py"))
        && !repository.tracked.contains(&format!("{path}/__main__.py"))
    {
        return Some(format!("{module} is no tracked module"));
    }
    argument_problem(rest, repository)
}

fn first_words(words: &[String], count: usize) -> String {
    words
        .iter()
        .take(count)
        .cloned()
        .collect::<Vec<_>>()
        .join(" ")
}

fn uv_problem(words: &[String], repository: &Repository) -> Option<String> {
    match words.first().map(String::as_str) {
        Some("lock") => return None,
        Some("run") => {}
        _ => {
            return Some(format!(
                "uv {} is not a checked command",
                first_words(words, 1)
            ));
        }
    }
    let mut rest = words.get(1..).unwrap_or_default();
    while rest.first().is_some_and(|word| word == "--extra") {
        match rest.get(1) {
            Some(extra) if repository.extras.contains(extra) => {
                rest = rest.get(2..).unwrap_or_default()
            }
            _ => {
                return Some(format!(
                    "pyproject.toml defines no extra {}",
                    first_words(rest.get(1..).unwrap_or_default(), 1)
                ));
            }
        }
    }
    command_problem(rest, repository)
}

fn devenv_problem(words: &[String], repository: &Repository) -> Option<String> {
    if words == ["test"] {
        return (!repository.devenv_test).then(|| "devenv.nix defines no test".to_owned());
    }
    if let [shell, separator, rest @ ..] = words
        && shell == "shell"
        && separator == "--"
        && !rest.is_empty()
    {
        return command_problem(rest, repository);
    }
    Some(format!(
        "devenv {} is not a checked command",
        words.join(" ")
    ))
}

fn go_problem(words: &[String], repository: &Repository) -> Option<String> {
    let [option, directory, _, ..] = words else {
        return Some("go runs here only as go -C <module directory>".to_owned());
    };
    if option != "-C" {
        return Some("go runs here only as go -C <module directory>".to_owned());
    }
    let module = posix_path::join(directory, "go.mod");
    (!repository.tracked.contains(&module)).then(|| format!("{module} is not tracked"))
}

fn cargo_problem(words: &[String], repository: &Repository) -> Option<String> {
    if !words
        .first()
        .is_some_and(|word| CARGO_SUBCOMMANDS.contains(&word.as_str()))
    {
        return Some(format!(
            "cargo {} is not a checked command",
            first_words(words, 1)
        ));
    }
    let mut options = words.iter().skip(1);
    while let Some(option) = options.next() {
        if CARGO_PACKAGE_OPTIONS.contains(&option.as_str()) {
            let package = options.next().map_or("", String::as_str);
            if !repository.workspace_crates.contains(package) {
                return Some(format!("the workspace has no crate {package}"));
            }
        }
    }
    None
}

fn paths_problem(words: &[String], repository: &Repository) -> Option<String> {
    words
        .iter()
        .filter(|word| !word.starts_with('-'))
        .find_map(|word| path_problem(word, repository))
}

fn command_problem(words: &[String], repository: &Repository) -> Option<String> {
    let Some((head, rest)) = words.split_first() else {
        return Some("the command is empty".to_owned());
    };
    if is_placeholder(head) {
        return None;
    }
    if let Some(variable) = assigned_variable(head) {
        if !repository.names(variable) {
            return Some(format!("no code names {variable}"));
        }
        return command_problem(rest, repository);
    }
    match head.as_str() {
        "devenv" => return devenv_problem(rest, repository),
        "uv" => return uv_problem(rest, repository),
        "python" => return module_problem(rest, repository),
        "go" => return go_problem(rest, repository),
        "cargo" => return cargo_problem(rest, repository),
        "gofmt" => return paths_problem(rest, repository),
        "ruff" => return paths_problem(rest.get(1..).unwrap_or_default(), repository),
        _ => {}
    }
    if EXTERNAL_TOOLS.contains(&head.as_str())
        || repository.devenv_scripts.contains(head)
        || repository.console_scripts.contains(head)
        || repository.cargo_binaries.contains(head)
    {
        return None;
    }
    if repository.executables.contains(head) {
        if head == UNIT_STEP[0]
            && rest.first().is_some_and(|step| step == UNIT_STEP[1])
            && rest.len() > 1
        {
            let mut options = vec!["-s".to_owned(), UNIT_DIRECTORY.to_owned()];
            options.extend(rest.get(1..).unwrap_or_default().iter().cloned());
            return discover_problem(&options, repository);
        }
        return argument_problem(rest, repository);
    }
    Some(format!("{head} is no command this repository defines"))
}

pub fn span_problem(span: &str, repository: &Repository) -> Option<String> {
    let words = match shell::split(span) {
        Ok(words) => words,
        Err(error) => return Some(format!("the span does not parse as a command: {error}")),
    };
    match words.as_slice() {
        [] => Some("the span is empty".to_owned()),
        [word] if !repository.is_command(word) => word_problem(word, repository),
        _ => command_problem(&words, repository),
    }
}

pub fn span_problems(text: &str, repository: &Repository) -> Vec<String> {
    claims(text)
        .spans
        .iter()
        .filter_map(|span| {
            span_problem(span, repository).map(|problem| format!("`{span}`: {problem}"))
        })
        .collect()
}

fn link_problem(document: &str, target: &str, repository: &Repository) -> Option<String> {
    if has_scheme(target) || target.starts_with('#') {
        return None;
    }
    let path = target.split('#').next().unwrap_or(target);
    let resolved = posix_path::normalize(&posix_path::join(posix_path::dirname(document), path));
    if resolved.starts_with("..") {
        return Some("the link leaves the repository".to_owned());
    }
    (resolved != "." && !repository.holds(&resolved)).then(|| format!("{resolved} is not tracked"))
}

pub fn link_problems(document: &str, text: &str, repository: &Repository) -> Vec<String> {
    claims(text)
        .links
        .iter()
        .filter_map(|target| {
            link_problem(document, target, repository)
                .map(|problem| format!("({target}): {problem}"))
        })
        .collect()
}

pub fn linked_paths(document: &str, text: &str) -> BTreeSet<String> {
    claims(text)
        .links
        .iter()
        .filter(|target| !has_scheme(target) && !target.starts_with('#'))
        .map(|target| {
            let path = target.split('#').next().unwrap_or(target);
            posix_path::normalize(&posix_path::join(posix_path::dirname(document), path))
        })
        .collect()
}

pub fn decision_areas(tracked: &BTreeSet<String>) -> BTreeSet<String> {
    tracked
        .iter()
        .filter(|name| posix_path::dirname(name) == DECISIONS_DIRECTORY && name.ends_with(".md"))
        .cloned()
        .collect()
}

pub fn undated_decisions(text: &str) -> Vec<String> {
    text.split('\n')
        .filter(|line| line.starts_with("## "))
        .filter(|heading| !DATED_HEADING.is_match(heading))
        .map(str::to_owned)
        .collect()
}
