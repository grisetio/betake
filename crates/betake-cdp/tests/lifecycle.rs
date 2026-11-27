#[cfg(test)]
mod lifecycle {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;
    use std::time::Duration;

    use betake_cdp::protocol::browser::GetVersion;
    use betake_cdp::{Browser, Disconnect, Error, Executable};
    use betake_pipe::test_support::{reaped, running, wait_until_gone};

    const WAIT: Duration = Duration::from_secs(60);
    const PROMPT: Duration = Duration::from_secs(5);
    const HANDSHAKE: &str = r#"dd bs=1 count=1 <&3 >/dev/null 2>&1
printf '%s\000' '{"id":1,"result":{"protocolVersion":"1.3","product":"Fake/1","revision":"","userAgent":"","jsVersion":""}}' >&4
"#;

    struct Fake {
        dir: PathBuf,
        executable: Executable,
    }

    impl Fake {
        fn new(name: &str, body: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("betake-cdp-fake-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("browser");
            std::fs::write(
                &path,
                format!(
                    "#!/bin/sh\nPATH='{}'\nFAKE='{}'\n{body}",
                    std::env::var("PATH").unwrap(),
                    dir.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            Self {
                dir,
                executable: Executable::new(path).unwrap(),
            }
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.dir));
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_launch_dropped_during_the_handshake_leaves_no_process_and_no_profile() {
        let fake = Fake::new(
            "handshake",
            r#"sleep 1000 &
printf '%s %s\n' "$$" "$HOME" > "$FAKE/started.tmp"
mv "$FAKE/started.tmp" "$FAKE/started"
while :; do mkdir -p "$HOME/recreated"; sleep 0.01; done
"#,
        );
        let started = fake.dir.join("started");
        let mut launch = Box::pin(Browser::launch(&fake.executable));
        let (leader, profile) = tokio::time::timeout(WAIT, async {
            loop {
                tokio::select! {
                    launched = &mut launch => panic!("the handshake ended with {launched:?}"),
                    () = tokio::time::sleep(Duration::from_millis(10)) => {}
                }
                if let Ok(line) = std::fs::read_to_string(&started) {
                    let (leader, profile) = line.trim_end().split_once(' ').unwrap();
                    let profile = PathBuf::from(profile);
                    if profile.join("recreated").exists() {
                        return (leader.parse::<u32>().unwrap(), profile);
                    }
                }
            }
        })
        .await
        .unwrap();

        drop(launch);

        assert!(!profile.exists());
        assert!(reaped(leader).await.unwrap());
        wait_until_gone(leader, &profile, &[]).await.unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_pending_call_fails_promptly_when_the_browser_closes_its_pipe_and_lives_on() {
        let fake = Fake::new(
            "closes",
            &format!(
                r#"{HANDSHAKE}while [ ! -e "$HOME/close" ]; do sleep 0.01; done
exec 3<&- 4>&-
exec sleep 1000
"#
            ),
        );
        let browser = tokio::time::timeout(WAIT, Browser::launch(&fake.executable))
            .await
            .unwrap()
            .unwrap();
        let group = browser.process_group();
        let profile = browser.profile().to_owned();

        let (failed, ()) = tokio::join!(
            tokio::time::timeout(PROMPT, browser.call(GetVersion {})),
            async { std::fs::write(profile.join("close"), b"").unwrap() }
        );

        let closed = Err(Error::Disconnected(Disconnect::PipeClosed));
        assert_eq!(closed, failed.unwrap().map(|_| ()));
        assert_eq!(closed, browser.call(GetVersion {}).await.map(|_| ()));
        wait_until_gone(group, &profile, &[]).await.unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn close_returns_once_no_process_of_the_group_runs_and_the_profile_is_gone() {
        let fake = Fake::new(
            "close",
            &format!(
                r#"{HANDSHAKE}(trap '' TERM HUP; while :; do mkdir -p "$HOME/recreated"; done) &
exec sleep 1000
"#
            ),
        );
        let browser = tokio::time::timeout(WAIT, Browser::launch(&fake.executable))
            .await
            .unwrap()
            .unwrap();
        let group = browser.process_group();
        let profile = browser.profile().to_owned();
        tokio::time::timeout(WAIT, async {
            while !profile.join("recreated").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        tokio::time::timeout(PROMPT, browser.close()).await.unwrap();

        assert!(
            running(group, &[profile.as_path()])
                .await
                .unwrap()
                .is_empty()
        );
        assert!(!profile.exists());
    }
}
