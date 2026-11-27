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
    const HANDSHAKE: &str = r#"dd bs=4096 count=1 <&3 >/dev/null 2>&1
printf '%s\000' '{"id":1,"result":{}}' >&4
dd bs=4096 count=1 <&3 >/dev/null 2>&1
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
            r#"has_pipe=0
for arg in "$@"; do
  if [ "$arg" = "--inspector-pipe" ]; then
    has_pipe=1
  fi
done
[ "$has_pipe" -eq 1 ] || exit 2
id_key='"id":'
tid_key='"targetId":"'
inner_id_key='\"id\":'
while :; do
  msg=$(dd bs=4096 count=1 <&3 2>/dev/null | tr -d '\000')
  [ -n "$msg" ] || break
  rest=${msg#*"$id_key"}
  cid=${rest%%[,\}]*}
  case "$msg" in
    *'"method":"Playwright.enable"'*)
      printf '{"id":%s,"result":{}}\000' "$cid" >&4
      ;;
    *'"method":"Playwright.getInfo"'*)
      printf '{"id":%s,"result":{"os":"Linux"}}\000' "$cid" >&4
      ;;
    *'"method":"Playwright.createContext"'*)
      printf '{"id":%s,"result":{"browserContextId":"ctx-1"}}\000' "$cid" >&4
      ;;
    *'"method":"Playwright.createPage"'*)
      printf '%s\000' '{"method":"Playwright.pageProxyCreated","params":{"browserContextId":"ctx-1","pageProxyId":"proxy-1"}}' >&4
      printf '%s\000' '{"method":"Target.targetCreated","pageProxyId":"proxy-1","params":{"targetInfo":{"targetId":"t-1","type":"page","isProvisional":false,"isPaused":true}}}' >&4
      printf '{"id":%s,"result":{"pageProxyId":"proxy-1"}}\000' "$cid" >&4
      ;;
    *'"method":"Playwright.closePage"'*)
      printf '%s\000' '{"method":"Playwright.pageProxyDestroyed","params":{"pageProxyId":"proxy-1"}}' >&4
      printf '{"id":%s,"result":{}}\000' "$cid" >&4
      ;;
    *'"method":"Playwright.deleteContext"'*)
      printf '%s\n' "ctx-1" > "$FAKE/deleted-context"
      printf '{"id":%s,"result":{}}\000' "$cid" >&4
      ;;
    *'"method":"Target.resume"'*)
      printf '{"id":%s,"pageProxyId":"proxy-1","result":{}}\000' "$cid" >&4
      case "$msg" in
        *'"targetId":"t-2"'*)
          printf '%s\000' '{"method":"Target.didCommitProvisionalTarget","pageProxyId":"proxy-1","params":{"oldTargetId":"t-1","newTargetId":"t-2"}}' >&4
          printf '%s\000' '{"method":"Target.targetDestroyed","pageProxyId":"proxy-1","params":{"targetId":"t-1","crashed":false}}' >&4
          printf '%s\000' '{"method":"Target.dispatchMessageFromTarget","pageProxyId":"proxy-1","params":{"targetId":"t-2","message":"{\"method\":\"Page.loadEventFired\",\"params\":{\"timestamp\":1.5,\"frameId\":\"f2\"}}"}}' >&4
          ;;
      esac
      ;;
    *'"method":"Playwright.navigate"'*)
      printf '%s\000' '{"method":"Target.targetCreated","pageProxyId":"proxy-1","params":{"targetInfo":{"targetId":"t-2","type":"page","isProvisional":true,"isPaused":true}}}' >&4
      printf '{"id":%s,"result":{"loaderId":"loader-2"}}\000' "$cid" >&4
      ;;
    *'"method":"Target.sendMessageToTarget"'*)
      tid_rest=${msg#*"$tid_key"}
      tid=${tid_rest%%\"*}
      inner_rest=${msg#*"$inner_id_key"}
      inner_id=${inner_rest%%,*}
      printf '{"id":%s,"pageProxyId":"proxy-1","result":{}}\000' "$cid" >&4
      case "$msg" in
        *'Runtime.evaluate'*)
          if [ "$tid" = "t-1" ]; then
            title="Origin One"
          else
            title="Origin Two"
          fi
          printf '{"method":"Target.dispatchMessageFromTarget","pageProxyId":"proxy-1","params":{"targetId":"%s","message":"{\\"id\\":%s,\\"result\\":{\\"result\\":{\\"type\\":\\"string\\",\\"value\\":\\"%s\\"}}}"}}\000' "$tid" "$inner_id" "$title" >&4
          ;;
        *)
          printf '{"method":"Target.dispatchMessageFromTarget","pageProxyId":"proxy-1","params":{"targetId":"%s","message":"{\\"id\\":%s,\\"result\\":{}}"}}\000' "$tid" "$inner_id" >&4
          ;;
      esac
      ;;
  esac
done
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

        tokio::time::timeout(PROMPT, page.close())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            "ctx-1\n",
            std::fs::read_to_string(fake.dir.join("deleted-context")).unwrap()
        );
        tokio::time::timeout(PROMPT, browser.close()).await.unwrap();
        wait_until_gone(group, &profile, &[]).await.unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn taken_event_streams_and_shared_shutdown_work_across_handles() {
        let fake = Fake::new(
            "streams",
            &format!(
                r#"{HANDSHAKE}printf '%s\000' '{{"method":"Playwright.pageProxyCreated","params":{{"browserContextId":"ctx-1","pageProxyId":"proxy-1"}}}}' >&4
printf '%s\000' '{{"method":"Target.targetCreated","pageProxyId":"proxy-1","params":{{"targetInfo":{{"targetId":"t-1","type":"page","isProvisional":false,"isPaused":false}}}}}}' >&4
exec sleep 1000
"#
            ),
        );
        let mut browser = tokio::time::timeout(WAIT, Browser::launch(&fake.executable))
            .await
            .unwrap()
            .unwrap();
        let group = browser.process_group();
        let profile = browser.profile().to_owned();
        let mut browser_events = browser.take_events().unwrap();
        assert!(browser.take_events().is_none());

        let created = tokio::time::timeout(PROMPT, browser_events.next())
            .await
            .unwrap()
            .unwrap();
        let Event::Playwright(betake_webkit::protocol::playwright::Event::PageProxyCreated(info)) =
            created
        else {
            panic!("expected PageProxyCreated, got {created:?}");
        };
        let mut page = browser.claim_page(&info.page_proxy_id).unwrap();
        let mut page_events = page.take_events().unwrap();
        assert!(page.take_events().is_none());
        let (target_id, paused) = tokio::time::timeout(PROMPT, page.wait_for_target())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(target_id, TargetId::new("t-1"));
        assert!(!paused);
        let first_page_event = tokio::time::timeout(PROMPT, page_events.next())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            first_page_event,
            PageEvent::Proxy(Event::Target(target::Event::TargetCreated(_)))
        ));

        let shared = std::sync::Arc::new(browser);
        tokio::time::timeout(PROMPT, shared.shutdown())
            .await
            .unwrap();
        assert!(browser_events.next().await.is_err());
        assert!(page_events.next().await.is_err());
        drop(page);
        drop(shared);
        wait_until_gone(group, &profile, &[]).await.unwrap();
    }
}
