use std::path::Path;
use std::time::Duration;

#[derive(Debug, PartialEq, Eq)]
pub struct Listed {
    pub pid: u32,
    pub group: u32,
    pub state: String,
    pub command: String,
}

impl Listed {
    pub fn zombie(&self) -> bool {
        self.state.starts_with('Z')
    }
}

#[cfg(not(target_os = "linux"))]
fn field(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    Some(line.split_at(line.find(char::is_whitespace)?))
}

#[cfg(not(target_os = "linux"))]
pub async fn processes() -> Vec<Listed> {
    let listing = tokio::process::Command::new("ps")
        .args(["-A", "-ww", "-o", "pid=,pgid=,stat=,command="])
        .output()
        .await
        .unwrap();
    String::from_utf8(listing.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| {
            let (pid, rest) = field(line)?;
            let (group, rest) = field(rest)?;
            let (state, command) = field(rest)?;
            Some(Listed {
                pid: pid.parse().unwrap(),
                group: group.parse().unwrap(),
                state: state.to_owned(),
                command: command.trim_start().to_owned(),
            })
        })
        .collect()
}

#[cfg(target_os = "linux")]
pub async fn processes() -> Vec<Listed> {
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.unwrap();
            entry.file_name().to_str()?.parse::<u32>().ok()?;
            let dir = entry.path();
            let stat = read_stat(std::fs::read(dir.join("stat")))?;
            let cmdline = read_cmdline(std::fs::read(dir.join("cmdline")))?;
            Some(from_proc(&stat, &cmdline).unwrap_or_else(|| {
                panic!(
                    "unparsable {}: {}",
                    dir.join("stat").display(),
                    String::from_utf8_lossy(&stat)
                )
            }))
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn is_exited(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::NotFound
        || error.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error())
}

#[cfg(target_os = "linux")]
fn read_stat(read: std::io::Result<Vec<u8>>) -> Option<Vec<u8>> {
    match read {
        Ok(bytes) => Some(bytes),
        Err(error) if is_exited(&error) || error.kind() == std::io::ErrorKind::PermissionDenied => {
            None
        }
        Err(error) => panic!("{error}"),
    }
}

#[cfg(target_os = "linux")]
fn read_cmdline(read: std::io::Result<Vec<u8>>) -> Option<Vec<u8>> {
    match read {
        Ok(bytes) => Some(bytes),
        Err(error) if is_exited(&error) => None,
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => Some(Vec::new()),
        Err(error) => panic!("{error}"),
    }
}

#[cfg(target_os = "linux")]
fn from_proc(stat: &[u8], cmdline: &[u8]) -> Option<Listed> {
    let open = stat.iter().position(|&byte| byte == b'(')?;
    let close = stat.iter().rposition(|&byte| byte == b')')?;
    let pid = std::str::from_utf8(stat.get(..open)?)
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let comm = String::from_utf8_lossy(stat.get(open + 1..close)?);
    let mut fields = std::str::from_utf8(stat.get(close + 1..)?)
        .ok()?
        .split_ascii_whitespace();
    let state = fields.next()?.to_owned();
    let _parent = fields.next()?;
    let group = fields.next()?.parse().ok()?;
    let arguments: Vec<u8> = cmdline
        .strip_suffix(b"\0")
        .unwrap_or(cmdline)
        .iter()
        .map(|&byte| if byte == 0 { b' ' } else { byte })
        .collect();
    let command = if arguments.is_empty() {
        format!("[{comm}]")
    } else {
        String::from_utf8_lossy(&arguments).into_owned()
    };
    Some(Listed {
        pid,
        group,
        state,
        command,
    })
}

pub async fn reaped(leader: u32) -> bool {
    processes().await.iter().all(|listed| listed.pid != leader)
}

pub async fn using(group: u32, profile: &Path) -> Vec<Listed> {
    let profile = profile.to_string_lossy();
    processes()
        .await
        .into_iter()
        .filter(|listed| listed.group == group || listed.command.contains(profile.as_ref()))
        .collect()
}

pub async fn running(group: u32, profile: &Path) -> Vec<Listed> {
    let mut using = using(group, profile).await;
    using.retain(|listed| !listed.zombie());
    using
}

pub async fn assert_gone(group: u32, profile: &Path) {
    for _ in 0..600 {
        if running(group, profile).await.is_empty() && !profile.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!(
        "of group {group} or naming {}, which {}, these outlived the client: {:#?}",
        profile.display(),
        if profile.exists() {
            "still exists"
        } else {
            "is gone"
        },
        using(group, profile).await
    );
}
