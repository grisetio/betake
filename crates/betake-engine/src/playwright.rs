use std::io::Read as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use base64::Engine as _;
use regex::Regex;
use sha2::{Digest as _, Sha512};

use crate::files::{
    self, IoError, Program, ProgramError, copy_file, create_dirs, matching, read, read_text, write,
};
use crate::http::{self, HttpError, Transport};
use crate::tar;
use crate::text::{compiled, splitlines};

pub const BUNDLE: &str = "src/betake/firefox_experiment/aria.js";
pub const ENGINE_DIR: &str = "engine/playwright";
const SOURCE_URL: &str = "https://github.com/microsoft/playwright.git";
const SOURCE_PATHS: [&str; 2] = ["/packages/injected/src/", "/packages/isomorphic/"];
const ESBUILD_MEMBER: &str = "package/bin/esbuild";
const ENTRY_NAME: &str = "entry.ts";
const TSCONFIG_NAME: &str = "betake.tsconfig.json";
const ESBUILD_FLAGS: [&str; 6] = [
    "--bundle",
    "--format=iife",
    "--global-name=betakeAria",
    "--target=firefox128",
    "--legal-comments=none",
    "--tsconfig=betake.tsconfig.json",
];
const MINIFY_FLAGS: [&str; 3] = ["--minify", "--legal-comments=none", "--loader=js"];
const SYSTEMS: [(&str, &str); 2] = [("darwin", "darwin"), ("linux", "linux")];
const MACHINES: [(&str, &str); 4] = [
    ("arm64", "arm64"),
    ("aarch64", "arm64"),
    ("x86_64", "x64"),
    ("amd64", "x64"),
];

static WHOLE_LINE_COMMENT: LazyLock<Regex> =
    LazyLock::new(|| compiled(r"(?m)^[ \t]*(?://.*|/\*[^*\n]*\*+(?:[^/*\n][^*\n]*\*+)*/)[ \t]*\n"));
static ANNOTATION: LazyLock<Regex> = LazyLock::new(|| compiled(r"/\* @__[A-Z]+__ \*/ "));

#[derive(Debug, thiserror::Error)]
pub enum RebuildError {
    #[error("{0} names no tag and revision")]
    NoPin(String),
    #[error("{0} pins no esbuild version, or a platform line without its integrity")]
    NoEsbuildPin(String),
    #[error("no pinned esbuild for {system} {machine}")]
    Platform { system: String, machine: String },
    #[error("unsupported integrity algorithm {0}")]
    Algorithm(String),
    #[error("esbuild tarball is sha512-{actual}, pinned {pinned}")]
    Integrity { actual: String, pinned: String },
    #[error("{tag} is {fetched} but REVISION pins {revision}")]
    Revision {
        tag: String,
        fetched: String,
        revision: String,
    },
    #[error("ESBUILD pins no tarball for {0}")]
    NoTarball(String),
    #[error("esbuild tarball has no {ESBUILD_MEMBER}")]
    NoMember,
    #[error("esbuild reports {0}")]
    EsbuildVersion(String),
    #[error("stripping comments changed the bundled code")]
    StrippingChangedCode,
    #[error("{0}")]
    Io(#[from] IoError),
    #[error("{0}")]
    Program(#[from] ProgramError),
    #[error("{0}")]
    Http(#[from] HttpError),
}

pub struct Pins {
    pub tag: String,
    pub revision: String,
    pub esbuild_version: String,
    pub esbuild_integrity: Vec<(String, String)>,
}

impl Pins {
    pub fn load(engine_dir: &Path) -> Result<Self, RebuildError> {
        let revision_path = engine_dir.join("REVISION");
        let revision_text = read_text(&revision_path)?;
        let [tag, revision] = revision_text.split_whitespace().collect::<Vec<_>>()[..] else {
            return Err(RebuildError::NoPin(revision_path.display().to_string()));
        };
        let esbuild_path = engine_dir.join("ESBUILD");
        let esbuild_text = read_text(&esbuild_path)?;
        let no_pin = || RebuildError::NoEsbuildPin(esbuild_path.display().to_string());
        let mut lines = splitlines(&esbuild_text).into_iter();
        let version = lines.next().ok_or_else(no_pin)?;
        let integrity = lines
            .map(
                |line| match line.split_whitespace().collect::<Vec<_>>()[..] {
                    [platform, integrity] => Some((platform.to_owned(), integrity.to_owned())),
                    _ => None,
                },
            )
            .collect::<Option<Vec<_>>>()
            .ok_or_else(no_pin)?;
        Ok(Self {
            tag: tag.to_owned(),
            revision: revision.to_owned(),
            esbuild_version: version.to_owned(),
            esbuild_integrity: integrity,
        })
    }

    fn integrity(&self, platform: &str) -> Option<&str> {
        self.esbuild_integrity
            .iter()
            .rev()
            .find(|(name, _)| name == platform)
            .map(|(_, integrity)| integrity.as_str())
    }
}

pub fn header(tag: &str) -> String {
    format!(
        "/*\n * Bundled from Playwright {tag}, Copyright (c) Microsoft Corporation,\n * licensed under the Apache License, Version 2.0. UPSTREAM.md records the\n * pinned source, the bundled modules and the local changes.\n */\n"
    )
}

pub fn strip_comments(bundle: &str) -> String {
    let lines = WHOLE_LINE_COMMENT.replace_all(bundle, "");
    ANNOTATION.replace_all(&lines, "").into_owned()
}

pub fn esbuild_platform(system: &str, machine: &str) -> Result<String, RebuildError> {
    let lowered = machine.to_lowercase();
    let found = |table: &[(&str, &'static str)], key: &str| {
        table
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| *value)
    };
    match (found(&SYSTEMS, system), found(&MACHINES, &lowered)) {
        (Some(system), Some(machine)) => Ok(format!("{system}-{machine}")),
        _ => Err(RebuildError::Platform {
            system: system.to_owned(),
            machine: machine.to_owned(),
        }),
    }
}

fn this_platform() -> Result<String, RebuildError> {
    let system = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    esbuild_platform(system, std::env::consts::ARCH)
}

pub fn verify_integrity(data: &[u8], integrity: &str) -> Result<(), RebuildError> {
    let (algorithm, expected) = integrity.split_once('-').unwrap_or((integrity, ""));
    if algorithm != "sha512" {
        return Err(RebuildError::Algorithm(algorithm.to_owned()));
    }
    let actual = base64::engine::general_purpose::STANDARD.encode(Sha512::digest(data));
    if actual != expected {
        return Err(RebuildError::Integrity {
            actual,
            pinned: integrity.to_owned(),
        });
    }
    Ok(())
}

fn git(source: &Path, arguments: &[&str]) -> Result<String, RebuildError> {
    let output = Program::git()
        .arguments(["-C"])
        .path_argument(source)
        .arguments(arguments)
        .checked()?;
    Ok(String::from_utf8_lossy(&output).trim().to_owned())
}

fn fetch_source(work: &Path, engine_dir: &Path, pins: &Pins) -> Result<PathBuf, RebuildError> {
    let source = work.join("playwright");
    if !source.join(".git").is_dir() {
        create_dirs(&source)?;
        git(&source, &["init", "-q"])?;
        git(&source, &["remote", "add", "origin", SOURCE_URL])?;
    }
    let mut sparse = vec!["sparse-checkout", "set", "--no-cone"];
    sparse.extend(SOURCE_PATHS);
    git(&source, &sparse)?;
    let tag = format!("refs/tags/{}", pins.tag);
    git(
        &source,
        &[
            "fetch",
            "-q",
            "--depth",
            "1",
            "--filter=blob:none",
            "origin",
            &tag,
        ],
    )?;
    let fetched = git(&source, &["rev-parse", "FETCH_HEAD^{commit}"])?;
    if fetched != pins.revision {
        return Err(RebuildError::Revision {
            tag: pins.tag.clone(),
            fetched,
            revision: pins.revision.clone(),
        });
    }
    git(
        &source,
        &["checkout", "-q", "--force", "--detach", &pins.revision],
    )?;
    git(&source, &["clean", "-q", "-fdx"])?;
    for patch in matching(&engine_dir.join("patches"), "", ".patch")? {
        git(&source, &["apply", &patch.display().to_string()])?;
    }
    copy_file(&engine_dir.join(ENTRY_NAME), &source.join(ENTRY_NAME))?;
    copy_file(
        &engine_dir.join("tsconfig.json"),
        &source.join(TSCONFIG_NAME),
    )?;
    Ok(source)
}

fn fetch_esbuild(
    work: &Path,
    pins: &Pins,
    transport: &mut dyn Transport,
) -> Result<PathBuf, RebuildError> {
    let name = this_platform()?;
    let integrity = pins
        .integrity(&name)
        .ok_or_else(|| RebuildError::NoTarball(name.clone()))?;
    let directory = work
        .join("esbuild")
        .join(format!("{name}-{}", pins.esbuild_version));
    let tarball = directory.join("esbuild.tgz");
    if !tarball.is_file() {
        create_dirs(&directory)?;
        let url = format!(
            "https://registry.npmjs.org/@esbuild/{name}/-/{name}-{}.tgz",
            pins.esbuild_version
        );
        write(&tarball, &http::open(transport, &url)?.bytes()?)?;
    }
    let data = read(&tarball)?;
    verify_integrity(&data, integrity)?;
    let mut unpacked = Vec::new();
    flate2::read::GzDecoder::new(data.as_slice())
        .read_to_end(&mut unpacked)
        .map_err(|error| IoError::new(&tarball, error))?;
    let member = tar::regular_file(&unpacked, ESBUILD_MEMBER).ok_or(RebuildError::NoMember)?;
    let binary = directory.join("esbuild");
    write(&binary, &member)?;
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755))
        .map_err(|error| IoError::new(&binary, error))?;
    let reported = run_esbuild(&binary, &directory, &["--version"], None)?;
    if reported.trim() != pins.esbuild_version {
        return Err(RebuildError::EsbuildVersion(reported.trim().to_owned()));
    }
    Ok(binary)
}

fn run_esbuild(
    binary: &Path,
    directory: &Path,
    arguments: &[&str],
    input: Option<&str>,
) -> Result<String, RebuildError> {
    let mut program = Program::new(binary)
        .arguments(arguments)
        .directory(directory);
    program = program.input(input.unwrap_or_default().as_bytes());
    let output = program.checked()?;
    Ok(String::from_utf8_lossy(&output).into_owned())
}

pub fn rebuild(
    work: &Path,
    engine_dir: &Path,
    pins: &Pins,
    transport: &mut dyn Transport,
) -> Result<String, RebuildError> {
    let source = fetch_source(work, engine_dir, pins)?;
    let esbuild = fetch_esbuild(work, pins, transport)?;
    let mut bundle_arguments = vec![ENTRY_NAME];
    bundle_arguments.extend(ESBUILD_FLAGS);
    let bundled = run_esbuild(&esbuild, &source, &bundle_arguments, None)?;
    let stripped = strip_comments(&bundled);
    if run_esbuild(&esbuild, &source, &MINIFY_FLAGS, Some(&stripped))?
        != run_esbuild(&esbuild, &source, &MINIFY_FLAGS, Some(&bundled))?
    {
        return Err(RebuildError::StrippingChangedCode);
    }
    Ok(header(&pins.tag) + &stripped)
}

pub fn tracked_work_dir(repository: &Path, work: &Path) -> Result<bool, RebuildError> {
    let resolved = files::resolve(work)?;
    if !resolved.starts_with(repository) {
        return Ok(false);
    }
    let ignored = Program::git()
        .arguments(["-C"])
        .path_argument(repository)
        .arguments(["check-ignore", "-q"])
        .path_argument(&resolved)
        .run()?;
    Ok(!ignored.succeeded())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use base64::Engine as _;
    use sha2::{Digest as _, Sha512};

    use super::{
        BUNDLE, ENGINE_DIR, Pins, RebuildError, esbuild_platform, header, strip_comments,
        tracked_work_dir, verify_integrity,
    };
    use crate::firefox::synthetic::run;
    use crate::repository;
    use crate::scratch::Scratch;

    const REBUILD_ENV: &str = "BETAKE_PLAYWRIGHT_REBUILD";

    #[test]
    fn drops_module_markers_argument_names_and_annotations() {
        let bundled = "var betakeAria = (() => {\n  // packages/isomorphic/stringUtils.ts\n  var cache = /* @__PURE__ */ new Map();\n  name(\n    element,\n    true\n    /* collectElements */\n  );\n})();\n";

        assert_eq!(
            "var betakeAria = (() => {\n  var cache = new Map();\n  name(\n    element,\n    true\n  );\n})();\n",
            strip_comments(bundled)
        );
    }

    #[test]
    fn keeps_comment_markers_inside_code() {
        let code = "  const url = \"https://example.invalid/*x*/\";\n  const ratio = a /* not alone */ / b;\n  const re = /\\/\\//;\n";

        assert_eq!(code, strip_comments(code));
    }

    #[test]
    fn a_whole_line_comment_ends_at_its_first_close() {
        let code = "  /* a */ b /* c */\n  /** doc **/\n  /* x * y */\nkept\n";

        assert_eq!("  /* a */ b /* c */\nkept\n", strip_comments(code));
    }

    #[test]
    fn the_tracked_bundle_carries_the_header_for_the_pinned_tag() {
        let root = repository::for_tests();
        let pins = Pins::load(&root.join(ENGINE_DIR)).unwrap();

        let bundle = std::fs::read_to_string(root.join(BUNDLE)).unwrap();

        assert!(bundle.starts_with(&header(&pins.tag)));
    }

    #[test]
    fn every_supported_platform_has_a_pinned_esbuild() {
        let pins = Pins::load(&repository::for_tests().join(ENGINE_DIR)).unwrap();
        let expected: BTreeSet<String> = ["darwin", "linux"]
            .into_iter()
            .flat_map(|system| {
                ["arm64", "x86_64"].map(|machine| esbuild_platform(system, machine).unwrap())
            })
            .collect();

        let pinned: BTreeSet<String> = pins
            .esbuild_integrity
            .into_iter()
            .map(|(platform, _)| platform)
            .collect();

        assert_eq!(expected, pinned);
    }

    #[test]
    fn an_unsupported_platform_is_refused() {
        assert!(matches!(
            esbuild_platform("win32", "x86_64"),
            Err(RebuildError::Platform { .. })
        ));
        assert_eq!("darwin-arm64", esbuild_platform("darwin", "ARM64").unwrap());
    }

    #[test]
    fn an_integrity_mismatch_is_refused() {
        let data = b"esbuild";
        let digest = base64::engine::general_purpose::STANDARD.encode(Sha512::digest(data));
        verify_integrity(data, &format!("sha512-{digest}")).unwrap();

        assert!(matches!(
            verify_integrity(b"esbuild!", &format!("sha512-{digest}")),
            Err(RebuildError::Integrity { .. })
        ));
        assert!(matches!(
            verify_integrity(data, "sha256-x"),
            Err(RebuildError::Algorithm(_))
        ));
    }

    #[test]
    fn a_work_dir_inside_the_tracked_tree_is_refused() {
        let root = repository::for_tests();

        assert!(tracked_work_dir(&root, &root.join(ENGINE_DIR).join("work")).unwrap());
        assert!(!tracked_work_dir(&root, &root.join(".work").join("rebuild")).unwrap());
        assert!(!tracked_work_dir(&root, &std::env::temp_dir().join("rebuild")).unwrap());

        let refused = run(&[
            "playwright",
            "rebuild",
            "--work",
            &root.join(ENGINE_DIR).join("work").display().to_string(),
        ]);

        assert_eq!(2, refused.code);
        assert!(
            refused.stderr.contains("lies inside the tracked tree"),
            "{}",
            refused.stderr
        );
    }

    #[test]
    fn the_rebuild_reproduces_the_tracked_bundle() {
        if std::env::var(REBUILD_ENV).as_deref() != Ok("1") {
            eprintln!("set {REBUILD_ENV}=1 to fetch Playwright and esbuild and rebuild aria.js");
            return;
        }
        let scratch = Scratch::new("betake-engine-test-").unwrap();
        let output = scratch.path().join("aria.js");

        let result = run(&[
            "playwright",
            "rebuild",
            "--work",
            &scratch.path().join("work").display().to_string(),
            "--output",
            &output.display().to_string(),
        ]);

        assert_eq!(0, result.code, "{}", result.stderr);
        assert_eq!(
            std::fs::read(repository::for_tests().join(BUNDLE)).unwrap(),
            std::fs::read(output).unwrap()
        );
    }
}
