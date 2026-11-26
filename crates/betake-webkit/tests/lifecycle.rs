#[cfg(test)]
mod lifecycle {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;
    use std::time::Duration;

    use betake_pipe::test_support::{reaped, running, wait_until_gone};
    use betake_webkit::protocol::playwright::GetInfo;
    use betake_webkit::protocol::{page, runtime, target};
    use betake_webkit::{Browser, Disconnect, Error, Event, Executable, PageEvent, TargetId};

    const WAIT: Duration = Duration::from_secs(60);
    const PROMPT: Duration = Duration::from_secs(5);
    const HANDSHAKE: &str = r#"read_frame() {
  python3 -c '
import os, sys
buf = bytearray()
while True:
    b = os.read(3, 1)
    if not b: sys.exit(1)
    if b == b"\0": break
    buf.extend(b)
sys.stdout.write(buf.decode())
'
}
read_frame >/dev/null
printf '%s\000' '{"id":1,"result":{}}' >&4
read_frame >/dev/null
printf '%s\000' '{"id":2,"result":{"os":"Linux"}}' >&4
"#;

    struct Fake {
        dir: PathBuf,
        executable: Executable,
    }

    impl Fake {
        fn new(name: &str, body: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("betake-webkit-fake-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("MiniBrowser");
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
        assert_eq!("Linux", browser.info().os);
        let group = browser.process_group();
        let profile = browser.profile().to_owned();

        let (failed, ()) = tokio::join!(
            tokio::time::timeout(PROMPT, browser.call(GetInfo {})),
            async { std::fs::write(profile.join("close"), b"").unwrap() }
        );

        let closed = Err(Error::Disconnected(Disconnect::PipeClosed));
        assert_eq!(closed, failed.unwrap().map(|_| ()));
        assert_eq!(closed, browser.call(GetInfo {}).await.map(|_| ()));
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

    #[tokio::test(flavor = "current_thread")]
    async fn fake_inspector_pipe_handles_open_page_wrapped_target_and_cross_process_swap() {
        let fake = Fake::new(
            "swap",
            r#"exec python3 -u -c '
import json, os, sys

def read_msg():
    buf = bytearray()
    while True:
        chunk = os.read(3, 1)
        if not chunk:
            return None
        if chunk == b"\0":
            return json.loads(buf.decode())
        buf.extend(chunk)

def send_msg(obj):
    os.write(4, json.dumps(obj).encode() + b"\0")

assert "--inspector-pipe" in sys.argv
while True:
    msg = read_msg()
    if msg is None:
        break
    method = msg["method"]
    cid = msg["id"]
    if method == "Playwright.enable":
        send_msg({"id": cid, "result": {}})
    elif method == "Playwright.getInfo":
        send_msg({"id": cid, "result": {"os": "Linux"}})
    elif method == "Playwright.createContext":
        send_msg({"id": cid, "result": {"browserContextId": "ctx-1"}})
    elif method == "Playwright.createPage":
        send_msg({"method": "Playwright.pageProxyCreated", "params": {"browserContextId": "ctx-1", "pageProxyId": "proxy-1"}})
        send_msg({"method": "Target.targetCreated", "pageProxyId": "proxy-1", "params": {"targetInfo": {"targetId": "t-1", "type": "page", "isProvisional": False, "isPaused": True}}})
        send_msg({"id": cid, "result": {"pageProxyId": "proxy-1"}})
    elif method == "Target.resume":
        send_msg({"id": cid, "pageProxyId": msg["pageProxyId"], "result": {}})
        if msg["params"]["targetId"] == "t-2":
            send_msg({"method": "Target.didCommitProvisionalTarget", "pageProxyId": "proxy-1", "params": {"oldTargetId": "t-1", "newTargetId": "t-2"}})
            send_msg({"method": "Target.targetDestroyed", "pageProxyId": "proxy-1", "params": {"targetId": "t-1", "crashed": False}})
            send_msg({"method": "Target.dispatchMessageFromTarget", "pageProxyId": "proxy-1", "params": {"targetId": "t-2", "message": json.dumps({"method": "Page.loadEventFired", "params": {"timestamp": 1.5, "frameId": "f2"}})}})
    elif method == "Playwright.navigate":
        send_msg({"method": "Target.targetCreated", "pageProxyId": "proxy-1", "params": {"targetInfo": {"targetId": "t-2", "type": "page", "isProvisional": True, "isPaused": True}}})
        send_msg({"id": cid, "result": {"loaderId": "loader-2"}})
    elif method == "Target.sendMessageToTarget":
        proxy = msg["pageProxyId"]
        tid = msg["params"]["targetId"]
        inner = json.loads(msg["params"]["message"])
        send_msg({"id": cid, "pageProxyId": proxy, "result": {}})
        if inner["method"] == "Runtime.evaluate":
            title = "Origin One" if tid == "t-1" else "Origin Two"
            send_msg({"method": "Target.dispatchMessageFromTarget", "pageProxyId": proxy, "params": {"targetId": tid, "message": json.dumps({"id": inner["id"], "result": {"result": {"type": "string", "value": title}}})}})
        else:
            send_msg({"method": "Target.dispatchMessageFromTarget", "pageProxyId": proxy, "params": {"targetId": tid, "message": json.dumps({"id": inner["id"], "result": {}})}})
' "$@"
"#,
        );

        let browser = tokio::time::timeout(WAIT, Browser::launch(&fake.executable))
            .await
            .unwrap()
            .unwrap();
        let group = browser.process_group();
        let profile = browser.profile().to_owned();
        let mut page = tokio::time::timeout(PROMPT, browser.open_page())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(Some(TargetId::new("t-1")), page.target_id());

        let mut eval = runtime::Evaluate::new("document.title".to_owned());
        eval.return_by_value = Some(true);
        let first_title = page.call(eval.clone()).await.unwrap();
        assert_eq!(
            Some(serde_json::json!("Origin One")),
            first_title.result.value
        );

        browser
            .navigate(&page, "http://127.0.0.1:9999/")
            .await
            .unwrap();
        loop {
            match tokio::time::timeout(PROMPT, page.next_event())
                .await
                .unwrap()
                .unwrap()
            {
                PageEvent::Proxy(Event::Target(target::Event::TargetCreated(created)))
                    if created.target_info.is_provisional == Some(true) =>
                {
                    let provisional = TargetId::new(created.target_info.target_id.clone());
                    assert_eq!(Some(provisional.clone()), page.provisional_target_id());
                    page.call_on_target(&provisional, page::Enable {})
                        .await
                        .unwrap();
                    page.call_proxy(target::Resume {
                        target_id: created.target_info.target_id.clone(),
                    })
                    .await
                    .unwrap();
                }
                PageEvent::Target {
                    target_id,
                    event: Event::Page(page::Event::LoadEventFired(_)),
                } => {
                    assert_eq!(TargetId::new("t-2"), target_id);
                    break;
                }
                PageEvent::Proxy(_) | PageEvent::Target { .. } => {}
            }
        }

        assert_eq!(Some(TargetId::new("t-2")), page.target_id());
        let second_title = page.call(eval).await.unwrap();
        assert_eq!(
            Some(serde_json::json!("Origin Two")),
            second_title.result.value
        );

        drop(page);
        tokio::time::timeout(PROMPT, browser.close()).await.unwrap();
        wait_until_gone(group, &profile, &[]).await.unwrap();
    }
}
