use std::path::Path;
use std::time::Duration;

#[derive(Debug)]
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

fn field(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    Some(line.split_at(line.find(char::is_whitespace)?))
}

pub async fn processes() -> Vec<Listed> {
    let listing = tokio::process::Command::new("/bin/ps")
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
