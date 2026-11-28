use std::path::{Path, PathBuf};
use std::process::Command;

use crate::scratch::Scratch;

const GIT_IDENTITY: [&str; 4] = ["-c", "user.name=test", "-c", "user.email=test@invalid"];

pub fn git(directory: &Path, arguments: &[&str]) -> String {
    let output = Command::new("git")
        .args(GIT_IDENTITY)
        .arg("-C")
        .arg(directory)
        .args(arguments)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

pub fn base_text() -> String {
    (1..=40).map(|number| format!("line {number}\n")).collect()
}

pub struct Ran {
    pub code: u8,
    pub stdout: String,
    pub stderr: String,
}

pub fn run(words: &[&str]) -> Ran {
    let arguments: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = crate::run(&arguments, &mut out, &mut err);
    Ran {
        code,
        stdout: String::from_utf8(out).unwrap(),
        stderr: String::from_utf8(err).unwrap(),
    }
}

pub struct Synthetic {
    scratch: Scratch,
    pub repository: PathBuf,
    pub engine: PathBuf,
    pub base: String,
    pub names: Vec<String>,
}

impl Synthetic {
    pub fn new() -> Self {
        let scratch = Scratch::new("betake-engine-test-").unwrap();
        let repository = scratch.path().join("source");
        let engine = scratch.path().join("engine");
        std::fs::create_dir_all(repository.join("widget")).unwrap();
        std::fs::create_dir_all(engine.join("patches")).unwrap();
        git(&repository, &["init", "-q"]);
        for name in ["a.cpp", "b.cpp"] {
            std::fs::write(repository.join("widget").join(name), base_text()).unwrap();
        }
        git(&repository, &["add", "."]);
        git(&repository, &["commit", "-q", "-m", "base"]);
        let base = git(&repository, &["rev-parse", "HEAD"]).trim().to_owned();
        std::fs::write(
            engine.join("REVISION"),
            format!("FIREFOX_1_0_RELEASE {base}\n"),
        )
        .unwrap();
        Self {
            scratch,
            repository,
            engine,
            base,
            names: Vec::new(),
        }
    }

    pub fn root(&self) -> &Path {
        self.scratch.path()
    }

    pub fn patch(&self, name: &str) -> PathBuf {
        self.engine.join("patches").join(name)
    }

    pub fn add_patch(
        &mut self,
        number: u32,
        file: &str,
        line: usize,
        gate: Option<&str>,
    ) -> String {
        git(
            &self.repository,
            &["checkout", "-q", "--detach", &self.base],
        );
        let path = self.repository.join("widget").join(file);
        let mut lines: Vec<String> = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        lines.insert(
            line,
            format!(
                "if (getenv(\"{}\")) {{ change {number}; }}",
                gate.unwrap_or("UNGATED")
            ),
        );
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        let trailer = gate.map_or_else(String::new, |gate| format!("\n\nLive-Web-Gate: {gate}"));
        let message = format!("Change {number}{trailer}");
        git(&self.repository, &["commit", "-q", "-a", "-m", &message]);
        let start = number.to_string();
        let output = self.engine.join("patches").display().to_string();
        let produced = git(
            &self.repository,
            &[
                "format-patch",
                "--zero-commit",
                "--no-signature",
                "-N",
                "--start-number",
                &start,
                "-o",
                &output,
                "HEAD~1..HEAD",
            ],
        );
        let name = Path::new(produced.trim())
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        self.names.push(name.clone());
        std::fs::write(self.engine.join("series"), self.names.join("\n") + "\n").unwrap();
        git(
            &self.repository,
            &["checkout", "-q", "--detach", &self.base],
        );
        name
    }

    pub fn engine_dir(&self) -> String {
        self.engine.display().to_string()
    }

    pub fn check(&self) -> Ran {
        let engine = self.engine_dir();
        let source = self.repository.display().to_string();
        run(&[
            "firefox",
            "check",
            "--engine-dir",
            &engine,
            "--source",
            &source,
        ])
    }
}

pub fn stem(name: &str) -> String {
    name.strip_suffix(".patch").unwrap_or(name).to_owned()
}
