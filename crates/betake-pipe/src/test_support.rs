use std::io;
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
pub async fn processes() -> io::Result<Vec<Listed>> {
    let listing = tokio::task::spawn_blocking(|| {
        std::process::Command::new("ps")
            .args(["-A", "-ww", "-o", "pid=,pgid=,stat=,command="])
            .output()
    })
    .await
    .map_err(io::Error::other)??;
    let output = String::from_utf8_lossy(&listing.stdout);
    output
        .lines()
        .filter_map(|line| {
            let (pid, rest) = field(line)?;
            let (group, rest) = field(rest)?;
            let (state, command) = field(rest)?;
            Some((pid, group, state, command))
        })
        .map(|(pid, group, state, command)| {
            Ok(Listed {
                pid: pid
                    .parse()
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?,
                group: group
                    .parse()
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?,
                state: state.to_owned(),
                command: command.trim_start().to_owned(),
            })
        })
        .collect()
}

#[cfg(target_os = "linux")]
pub async fn processes() -> io::Result<Vec<Listed>> {
    let mut listed = Vec::new();
    for entry in std::fs::read_dir("/proc")? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.parse::<u32>().is_err() {
            continue;
        }
        let dir = entry.path();
        let Some(stat) = read_stat(std::fs::read(dir.join("stat")))? else {
            continue;
        };
        let Some(cmdline) = read_cmdline(std::fs::read(dir.join("cmdline")))? else {
            continue;
        };
        let parsed = from_proc(&stat, &cmdline).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "unparsable {}: {}",
                    dir.join("stat").display(),
                    String::from_utf8_lossy(&stat)
                ),
            )
        })?;
        listed.push(parsed);
    }
    Ok(listed)
}

#[cfg(any(target_os = "linux", test))]
fn is_exited(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
        || error.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error())
}

#[cfg(any(target_os = "linux", test))]
fn read_stat(read: io::Result<Vec<u8>>) -> io::Result<Option<Vec<u8>>> {
    match read {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if is_exited(&error) || error.kind() == io::ErrorKind::PermissionDenied => {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

#[cfg(any(target_os = "linux", test))]
fn read_cmdline(read: io::Result<Vec<u8>>) -> io::Result<Option<Vec<u8>>> {
    match read {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if is_exited(&error) => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Ok(Some(Vec::new())),
        Err(error) => Err(error),
    }
}

#[cfg(any(target_os = "linux", test))]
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

pub async fn reaped(leader: u32) -> io::Result<bool> {
    Ok(processes().await?.iter().all(|listed| listed.pid != leader))
}

pub async fn using(group: u32, markers: &[&Path]) -> io::Result<Vec<Listed>> {
    let patterns: Vec<String> = markers
        .iter()
        .map(|marker| marker.to_string_lossy().into_owned())
        .collect();
    Ok(processes()
        .await?
        .into_iter()
        .filter(|listed| {
            listed.group == group
                || patterns
                    .iter()
                    .any(|pattern| listed.command.contains(pattern.as_str()))
        })
        .collect())
}

pub async fn running(group: u32, markers: &[&Path]) -> io::Result<Vec<Listed>> {
    let mut matched = using(group, markers).await?;
    matched.retain(|listed| !listed.zombie());
    Ok(matched)
}

pub async fn wait_until_gone(
    group: u32,
    profile: &Path,
    extra_markers: &[&Path],
) -> Result<(), String> {
    let mut markers = Vec::with_capacity(1 + extra_markers.len());
    markers.push(profile);
    markers.extend_from_slice(extra_markers);
    for _ in 0..600 {
        let active = running(group, &markers)
            .await
            .map_err(|error| error.to_string())?;
        if active.is_empty() && !profile.exists() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let remaining = using(group, &markers)
        .await
        .map_err(|error| error.to_string())?;
    Err(format!(
        "of group {group} or naming {}, which {}, these outlived the client: {remaining:#?}",
        profile.display(),
        if profile.exists() {
            "still exists"
        } else {
            "is gone"
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::{Listed, from_proc, read_cmdline, read_stat};

    #[test]
    fn reads_proc_stat_and_cmdline() {
        let listed = |pid, group, state: &str, command: &str| Listed {
            pid,
            group,
            state: state.to_owned(),
            command: command.to_owned(),
        };
        assert_eq!(
            from_proc(
                b"4242 (firefox) S 1 4240 4240 0 -1 4194560 0 0\n",
                b"/usr/bin/firefox\0--profile\0/tmp/a b\0",
            ),
            Some(listed(
                4242,
                4240,
                "S",
                "/usr/bin/firefox --profile /tmp/a b"
            )),
        );
        assert_eq!(
            from_proc(b"77 (x) Z 1 3 (y) R 1 70 70 0\n", b"x\0"),
            Some(listed(77, 70, "R", "x")),
        );
        assert_eq!(
            from_proc(b"78 (Web \xff Content) S 1 70 70 0\n", b"\xffweb\0-c\0"),
            Some(listed(78, 70, "S", "\u{fffd}web -c")),
        );
        let zombie = from_proc(b"79 (a) b (\xfe)) Z 1 70 70 0\n", b"").unwrap();
        assert_eq!(zombie, listed(79, 70, "Z", "[a) b (\u{fffd})]"));
        assert!(zombie.zombie());
        assert_eq!(from_proc(b"80 sh S 1 70 70 0\n", b""), None);
        assert_eq!(from_proc(b"81 (sh) S 1\n", b""), None);
        let denied = || std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let missing = || std::io::Error::from(std::io::ErrorKind::NotFound);
        let esrch = || std::io::Error::from_raw_os_error(rustix::io::Errno::SRCH.raw_os_error());
        assert_eq!(read_stat(Err(denied())).unwrap(), None);
        assert_eq!(read_stat(Err(missing())).unwrap(), None);
        assert_eq!(read_stat(Err(esrch())).unwrap(), None);
        assert_eq!(read_cmdline(Err(denied())).unwrap(), Some(Vec::new()));
        assert_eq!(read_cmdline(Err(missing())).unwrap(), None);
        assert_eq!(read_cmdline(Err(esrch())).unwrap(), None);
    }
}
