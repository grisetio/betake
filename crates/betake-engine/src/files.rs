use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, thiserror::Error)]
#[error("{path}: {error}")]
pub struct IoError {
    path: String,
    error: std::io::Error,
}

impl IoError {
    pub fn new(path: &Path, error: std::io::Error) -> Self {
        Self {
            path: path.display().to_string(),
            error,
        }
    }

    pub fn is_not_found(&self) -> bool {
        self.error.kind() == std::io::ErrorKind::NotFound
    }
}

pub fn read(path: &Path) -> Result<Vec<u8>, IoError> {
    std::fs::read(path).map_err(|error| IoError::new(path, error))
}

pub fn read_text(path: &Path) -> Result<String, IoError> {
    std::fs::read_to_string(path).map_err(|error| IoError::new(path, error))
}

pub fn write(path: &Path, contents: &[u8]) -> Result<(), IoError> {
    std::fs::write(path, contents).map_err(|error| IoError::new(path, error))
}

pub fn create_dirs(path: &Path) -> Result<(), IoError> {
    std::fs::create_dir_all(path).map_err(|error| IoError::new(path, error))
}

pub fn write_creating(path: &Path, contents: &[u8]) -> Result<(), IoError> {
    if let Some(parent) = path.parent() {
        create_dirs(parent)?;
    }
    write(path, contents)
}

pub fn copy_file(from: &Path, to: &Path) -> Result<(), IoError> {
    std::fs::copy(from, to)
        .map(drop)
        .map_err(|error| IoError::new(from, error))
}

pub fn copy_tree(from: &Path, to: &Path) -> Result<(), IoError> {
    create_dirs(to)?;
    for entry in entries(from)? {
        let target = to.join(entry.file_name().unwrap_or_default());
        if entry.is_dir() {
            copy_tree(&entry, &target)?;
        } else {
            copy_file(&entry, &target)?;
        }
    }
    Ok(())
}

pub fn remove_tree(path: &Path) -> Result<(), IoError> {
    std::fs::remove_dir_all(path).map_err(|error| IoError::new(path, error))
}

pub fn entries(directory: &Path) -> Result<Vec<PathBuf>, IoError> {
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(directory).map_err(|error| IoError::new(directory, error))? {
        paths.push(
            entry
                .map_err(|error| IoError::new(directory, error))?
                .path(),
        );
    }
    paths.sort();
    Ok(paths)
}

pub fn matching(directory: &Path, prefix: &str, suffix: &str) -> Result<Vec<PathBuf>, IoError> {
    Ok(entries(directory)?
        .into_iter()
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(prefix) && name.ends_with(suffix))
        })
        .collect())
}

pub fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn absolute(path: &Path) -> Result<PathBuf, IoError> {
    std::path::absolute(path).map_err(|error| IoError::new(path, error))
}

pub fn resolve(path: &Path) -> Result<PathBuf, IoError> {
    let absolute = absolute(path)?;
    let mut existing = absolute.as_path();
    let mut rest = Vec::new();
    loop {
        match existing.canonicalize() {
            Ok(resolved) => {
                return Ok(rest
                    .iter()
                    .rev()
                    .fold(resolved, |path, part| path.join(part)));
            }
            Err(error) => {
                let (Some(parent), Some(name)) = (existing.parent(), existing.file_name()) else {
                    return Err(IoError::new(path, error));
                };
                rest.push(name.to_owned());
                existing = parent;
            }
        }
    }
}

pub struct Ran {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Ran {
    pub fn succeeded(&self) -> bool {
        self.code == Some(0)
    }

    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{command} exited {status}{detail}")]
pub struct Failed {
    command: String,
    status: String,
    detail: String,
}

pub struct Program<'a> {
    program: &'a Path,
    arguments: Vec<String>,
    directory: Option<&'a Path>,
    variables: Vec<(&'a str, String)>,
    input: Option<&'a [u8]>,
}

impl<'a> Program<'a> {
    pub fn new(program: &'a Path) -> Self {
        Self {
            program,
            arguments: Vec::new(),
            directory: None,
            variables: Vec::new(),
            input: None,
        }
    }

    pub fn git() -> Self {
        Self::new(Path::new("git"))
    }

    pub fn arguments<S: AsRef<str>>(mut self, arguments: impl IntoIterator<Item = S>) -> Self {
        self.arguments.extend(
            arguments
                .into_iter()
                .map(|argument| argument.as_ref().to_owned()),
        );
        self
    }

    pub fn path_argument(mut self, path: &Path) -> Self {
        self.arguments.push(path.display().to_string());
        self
    }

    pub fn directory(mut self, directory: &'a Path) -> Self {
        self.directory = Some(directory);
        self
    }

    pub fn variable(mut self, name: &'a str, value: String) -> Self {
        self.variables.push((name, value));
        self
    }

    pub fn input(mut self, input: &'a [u8]) -> Self {
        self.input = Some(input);
        self
    }

    fn shown(&self) -> String {
        std::iter::once(self.program.display().to_string())
            .chain(self.arguments.iter().cloned())
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn run(&self) -> Result<Ran, IoError> {
        let mut command = Command::new(self.program);
        command
            .args(&self.arguments)
            .stdin(if self.input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(directory) = self.directory {
            command.current_dir(directory);
        }
        for (name, value) in &self.variables {
            command.env(name, value);
        }
        let failed = |error| IoError::new(self.program, error);
        let mut child = command.spawn().map_err(failed)?;
        let stdin = child.stdin.take();
        let output = std::thread::scope(|scope| {
            if let (Some(mut stdin), Some(input)) = (stdin, self.input) {
                scope.spawn(move || stdin.write_all(input));
            }
            child.wait_with_output()
        })
        .map_err(failed)?;
        Ok(Ran {
            code: output.status.code(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }

    pub fn checked(&self) -> Result<Vec<u8>, ProgramError> {
        let ran = self.run()?;
        if ran.succeeded() {
            return Ok(ran.stdout);
        }
        let stderr = ran.stderr_text();
        let stderr = stderr.trim();
        Err(ProgramError::Failed(Failed {
            command: self.shown(),
            status: ran
                .code
                .map_or_else(|| "on a signal".to_owned(), |code| code.to_string()),
            detail: if stderr.is_empty() {
                String::new()
            } else {
                format!(":\n{stderr}")
            },
        }))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProgramError {
    #[error("{0}")]
    Io(#[from] IoError),
    #[error("{0}")]
    Failed(#[from] Failed),
}
