#[cfg(test)]
mod sequences {
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeSet;
    use std::fs::{self, DirBuilder};
    use std::io;
    use std::os::unix::fs::DirBuilderExt;
    use std::path::{Path, PathBuf};
    use std::pin::pin;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, Waker};
    use std::time::Duration;

    use betake_firefox::launch::LaunchError;
    use betake_firefox::lifecycle::{
        BrowserProfile, Child, Extension, Launched, Lifecycle, LifecycleError, Phase, Shell,
        Unlaunched,
    };
    use betake_firefox::wire::command::Command;
    use betake_firefox::wire::error::Outcome;
    use betake_firefox::wire::json::Json;
    use betake_profile_guard::{
        Clock, ProcessProbe, ProcessRecord, RecordedTable, ShutdownPolicy, Signal,
    };
    use betake_protocol::StableErrorCode;

    const OWNER: u32 = 100;
    const LEFTOVER_TREE: [i64; 3] = [400, 401, 402];
    const TERMINATE_AND_KILL: [Signal; 2] = [Signal::Terminate, Signal::Kill];
    const ROOT_ATTEMPTS: usize = 100;

    static NEXT_ROOT: AtomicUsize = AtomicUsize::new(0);

    fn fast() -> ShutdownPolicy {
        ShutdownPolicy::new(
            Duration::from_millis(150),
            Duration::from_millis(150),
            Duration::from_millis(150),
            Duration::from_millis(10),
        )
        .unwrap()
    }

    fn patient() -> ShutdownPolicy {
        ShutdownPolicy::new(
            Duration::from_secs(120),
            Duration::from_millis(150),
            Duration::from_millis(150),
            Duration::from_millis(10),
        )
        .unwrap()
    }

    fn record(pid: i64, parent_pid: i64, command: String) -> ProcessRecord {
        ProcessRecord {
            pid,
            parent_pid,
            started: "t0".to_owned(),
            command,
            defunct: false,
        }
    }

    fn browser_pids(base: i64) -> [i64; 4] {
        [base - 100, base, base + 1, base + 2]
    }

    fn browser_records(profile: &Path, base: i64) -> Vec<ProcessRecord> {
        vec![
            record(
                base - 100,
                i64::from(OWNER),
                "node cli.js run-driver".to_owned(),
            ),
            record(
                base,
                base - 100,
                format!(
                    "/firefox -no-remote -profile {} about:blank",
                    profile.display()
                ),
            ),
            record(base + 1, base, "plugin-container -contentproc".to_owned()),
            record(base + 2, base, "plugin-container -isForBrowser".to_owned()),
        ]
    }

    fn leftover_records(
        profile: &Path,
        base: i64,
        parent_pid: i64,
        executable: &Path,
    ) -> Vec<ProcessRecord> {
        vec![
            record(
                base,
                parent_pid,
                format!(
                    "{} -no-remote -profile {} about:blank",
                    executable.display(),
                    profile.display()
                ),
            ),
            record(base + 1, base, "plugin-container -contentproc".to_owned()),
            record(base + 2, base, "plugin-container -isForBrowser".to_owned()),
        ]
    }

    fn immune(pid: i64, signals: impl IntoIterator<Item = Signal>) -> Vec<(i64, Signal)> {
        signals.into_iter().map(|signal| (pid, signal)).collect()
    }

    fn finish<F: Future>(future: F) -> F::Output {
        let mut future = pin!(future);
        match future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(output) => output,
            Poll::Pending => panic!("the sequence waited on something no test answers"),
        }
    }

    fn abandon<F: Future>(future: F) {
        let mut future = pin!(future);
        assert!(
            future
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }

    #[derive(Default)]
    struct ManualClock {
        now: Mutex<Duration>,
    }

    impl ManualClock {
        fn advance(&self, duration: Duration) {
            *self.now.lock().unwrap() += duration;
        }
    }

    impl Clock for ManualClock {
        fn now(&self) -> Duration {
            *self.now.lock().unwrap()
        }

        fn sleep(&self, duration: Duration) {
            self.advance(duration);
        }
    }

    struct OwnStart;

    impl ProcessProbe for OwnStart {
        fn exists(&self, pid: i32) -> bool {
            u32::try_from(pid).is_ok_and(|pid| pid == std::process::id())
        }

        fn start(&self, _pid: i32) -> Option<String> {
            Some("t0".to_owned())
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Closes {
        Exit,
        Hang,
    }

    struct Browser {
        table: Arc<RecordedTable>,
        base: i64,
        closes: Closes,
        exit_delay_snapshots: u64,
        wait_fails: bool,
        quit: Cell<bool>,
    }

    impl Browser {
        fn exit(&self) {
            self.quit.set(true);
            let pids = browser_pids(self.base);
            if self.exit_delay_snapshots == 0 {
                self.table.exit(pids);
            } else {
                for (offset, pid) in (0..).zip(pids) {
                    self.table
                        .exit_after_snapshots(pid, self.exit_delay_snapshots + offset);
                }
            }
        }

        fn exited(&self) -> bool {
            let alive = self.table.pids();
            self.quit.get()
                || browser_pids(self.base)
                    .iter()
                    .all(|pid| !alive.contains(pid))
        }
    }

    struct FakeChild(Rc<Browser>);

    impl Child for FakeChild {
        fn terminate(&mut self) {
            if self.0.closes == Closes::Exit {
                self.0.exit();
            }
        }

        fn wait(&mut self) -> impl Future<Output = io::Result<()>> {
            let browser = Rc::clone(&self.0);
            std::future::poll_fn(move |_| {
                if browser.exited() && browser.wait_fails {
                    Poll::Ready(Err(io::Error::other("the wait for the browser failed")))
                } else if browser.exited() {
                    Poll::Ready(Ok(()))
                } else {
                    Poll::Pending
                }
            })
        }
    }

    struct FakeExtension {
        browser: Rc<Browser>,
        closed: Rc<Cell<bool>>,
    }

    impl Extension for FakeExtension {
        fn is_open(&self) -> bool {
            !self.closed.get()
        }

        fn send(
            &mut self,
            command: Command,
            _limit: Duration,
        ) -> impl Future<Output = Result<Json, Outcome>> {
            let browser = Rc::clone(&self.browser);
            async move {
                if matches!(command, Command::Quit) {
                    if browser.closes == Closes::Hang {
                        std::future::pending::<()>().await;
                    }
                    browser.exit();
                }
                Ok(Json::Null)
            }
        }

        fn close(&mut self) -> impl Future<Output = ()> {
            self.closed.set(true);
            std::future::ready(())
        }
    }

    type Job = Rc<RefCell<Option<Box<dyn FnOnce()>>>>;

    fn run(job: &Job) {
        let work = job.borrow_mut().take();
        if let Some(work) = work {
            work();
        }
    }

    #[derive(Default)]
    struct Script {
        closes: Cell<Option<Closes>>,
        exit_delay_snapshots: Cell<u64>,
        launch_failure: Cell<bool>,
        launch_hangs: Cell<bool>,
        blocking_calls: Cell<usize>,
        stalled_call: Cell<Option<usize>>,
        queued: RefCell<Vec<Job>>,
        table_fails_after_launch: Cell<bool>,
        waits_stall: Cell<bool>,
        wait_fails: Cell<bool>,
        launches: RefCell<Vec<Rc<Browser>>>,
        channels: RefCell<Vec<Rc<Cell<bool>>>>,
        alive_at_launch: RefCell<Vec<BTreeSet<i64>>>,
    }

    struct TestShell {
        table: Arc<RecordedTable>,
        clock: Arc<ManualClock>,
        profile_dir: PathBuf,
        script: Rc<Script>,
    }

    impl Shell for TestShell {
        type Table = RecordedTable;
        type Probe = OwnStart;
        type Clock = ManualClock;
        type Child = FakeChild;
        type Extension = FakeExtension;

        fn blocking<T, W>(&self, work: W) -> impl Future<Output = T> + 'static
        where
            T: Send + 'static,
            W: FnOnce() -> T + Send + 'static,
        {
            let call = self.script.blocking_calls.get();
            self.script.blocking_calls.set(call + 1);
            let queued = self.script.stalled_call.get() == Some(call);
            let output = Rc::new(Cell::new(None));
            let filled = Rc::clone(&output);
            let job: Job = Rc::new(RefCell::new(Some(Box::new(move || {
                filled.set(Some(work()));
            }))));
            if queued {
                self.script.queued.borrow_mut().push(Rc::clone(&job));
            } else {
                run(&job);
            }
            let mut paused = queued;
            std::future::poll_fn(move |_| {
                if std::mem::take(&mut paused) {
                    return Poll::Pending;
                }
                run(&job);
                output.take().map_or(Poll::Pending, Poll::Ready)
            })
        }

        fn within<F: Future>(
            &self,
            limit: Duration,
            work: F,
        ) -> impl Future<Output = Option<F::Output>> {
            let clock = Arc::clone(&self.clock);
            let stalls = self.script.waits_stall.get();
            async move {
                let mut work = pin!(work);
                match std::future::poll_fn(|context| Poll::Ready(work.as_mut().poll(context))).await
                {
                    Poll::Ready(output) => Some(output),
                    Poll::Pending => {
                        if stalls {
                            std::future::pending::<()>().await;
                        }
                        clock.advance(limit);
                        None
                    }
                }
            }
        }

        async fn launch(
            &mut self,
        ) -> Result<Launched<FakeChild, FakeExtension>, Unlaunched<FakeChild, FakeExtension>>
        {
            let script = &self.script;
            let base = 300 * (i64::try_from(script.launches.borrow().len()).unwrap() + 1);
            script.alive_at_launch.borrow_mut().push(self.table.pids());
            self.table.put(browser_records(&self.profile_dir, base));
            if script.table_fails_after_launch.get() {
                self.table.fail(true);
            }
            let browser = Rc::new(Browser {
                table: Arc::clone(&self.table),
                base,
                closes: script.closes.get().unwrap_or(Closes::Exit),
                exit_delay_snapshots: script.exit_delay_snapshots.get(),
                wait_fails: script.wait_fails.get(),
                quit: Cell::new(false),
            });
            script.launches.borrow_mut().push(Rc::clone(&browser));
            let child = FakeChild(Rc::clone(&browser));
            if script.launch_hangs.get() {
                std::future::pending::<()>().await;
            }
            if script.launch_failure.get() {
                return Err(Unlaunched {
                    error: LaunchError::Failed {
                        detail: "the channel never connected".to_owned(),
                        source: None,
                    },
                    child: Some(child),
                    extension: None,
                });
            }
            let closed = Rc::new(Cell::new(false));
            script.channels.borrow_mut().push(Rc::clone(&closed));
            Ok(Launched {
                child,
                extension: FakeExtension { browser, closed },
            })
        }
    }

    fn private_root() -> io::Result<PathBuf> {
        for _ in 0..ROOT_ATTEMPTS {
            let candidate = std::env::temp_dir().join(format!(
                "betake-firefox-lifecycle-{}-{}",
                std::process::id(),
                NEXT_ROOT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&candidate) {
                Ok(()) => return fs::canonicalize(candidate),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "every temporary root name was taken",
        ))
    }

    struct Fixture {
        root: PathBuf,
        profile_dir: PathBuf,
        authority_path: PathBuf,
        executable: PathBuf,
        table: Arc<RecordedTable>,
        script: Rc<Script>,
    }

    impl Fixture {
        fn new() -> Self {
            let root = private_root().unwrap();
            Self {
                profile_dir: root.join("profile"),
                authority_path: root.join("runtime").join("profile-authority.json"),
                executable: root.join("browser").join("firefox"),
                root,
                table: Arc::new(RecordedTable::default()),
                script: Rc::new(Script::default()),
            }
        }

        fn driver(&self, policy: ShutdownPolicy) -> Lifecycle<TestShell> {
            let clock = Arc::new(ManualClock::default());
            let shell = TestShell {
                table: Arc::clone(&self.table),
                clock: Arc::clone(&clock),
                profile_dir: self.profile_dir.clone(),
                script: Rc::clone(&self.script),
            };
            let profile = BrowserProfile {
                profile_dir: self.profile_dir.clone(),
                authority_path: self.authority_path.clone(),
                executable: self.executable.clone(),
                owner_pid: OWNER,
                policy,
            };
            Lifecycle::new(
                shell,
                profile,
                Arc::clone(&self.table),
                Arc::new(OwnStart),
                clock,
            )
        }

        fn closes(&self, closes: Closes) {
            self.script.closes.set(Some(closes));
        }

        fn survivors(&self, generation: i64) -> BTreeSet<i64> {
            let alive = self.table.pids();
            browser_pids(300 * generation)
                .into_iter()
                .filter(|pid| alive.contains(pid))
                .collect()
        }

        fn sent(&self) -> BTreeSet<(i64, Signal)> {
            self.table.sent().into_iter().collect()
        }

        fn stall_blocking_call(&self, call: usize) {
            let calls = self.script.blocking_calls.get();
            self.script.stalled_call.set(Some(calls + call));
        }

        fn run_queued(&self) {
            let queued = std::mem::take(&mut *self.script.queued.borrow_mut());
            for job in &queued {
                run(job);
            }
        }

        fn launches(&self) -> usize {
            self.script.launches.borrow().len()
        }

        fn claimed(&self) -> bool {
            self.authority_path.exists()
        }

        fn add_leftover(&self, profile: &Path, base: i64, parent_pid: i64) {
            self.table.put(leftover_records(
                profile,
                base,
                parent_pid,
                &self.executable,
            ));
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn code(result: Result<(), LifecycleError>) -> StableErrorCode {
        result.unwrap_err().code()
    }

    #[test]
    fn stop_returns_only_after_the_tree_exited_and_keeps_the_lock_until_then() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(patient());
        fixture.script.exit_delay_snapshots.set(6);
        finish(driver.start()).unwrap();
        let held_while_alive = Arc::new(Mutex::new(Vec::new()));
        let observed = Arc::clone(&held_while_alive);
        let authority = fixture.authority_path.clone();
        fixture
            .table
            .observe(move || observed.lock().unwrap().push(authority.exists()));

        finish(driver.stop()).unwrap();

        let held_while_alive = held_while_alive.lock().unwrap();
        assert_eq!(BTreeSet::new(), fixture.survivors(1));
        assert!(!held_while_alive.is_empty());
        assert!(held_while_alive.iter().all(|held| *held));
        assert!(!fixture.claimed());
        assert_eq!(Vec::<(i64, Signal)>::new(), fixture.table.sent());
        assert!(fixture.script.channels.borrow()[0].get());
        assert_eq!(Phase::Stopped, driver.phase());
    }

    #[test]
    fn a_hung_close_is_terminated_and_stop_still_returns() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.closes(Closes::Hang);
        finish(driver.start()).unwrap();

        finish(driver.stop()).unwrap();

        assert_eq!(BTreeSet::new(), fixture.survivors(1));
        assert!(!fixture.claimed());
        assert_eq!(
            browser_pids(300)
                .into_iter()
                .map(|pid| (pid, Signal::Terminate))
                .collect::<BTreeSet<_>>(),
            fixture.sent()
        );
    }

    #[test]
    fn a_terminate_resistant_browser_is_killed() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.closes(Closes::Hang);
        finish(driver.start()).unwrap();
        fixture.table.make_immune(immune(300, [Signal::Terminate]));

        finish(driver.stop()).unwrap();

        assert!(fixture.sent().contains(&(300, Signal::Kill)));
        assert_eq!(BTreeSet::new(), fixture.survivors(1));
        assert!(!fixture.claimed());
    }

    #[test]
    fn an_unconfirmed_exit_fails_stop_and_keeps_the_profile_claimed() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.closes(Closes::Hang);
        finish(driver.start()).unwrap();
        fixture.table.make_immune(immune(300, TERMINATE_AND_KILL));

        let failure = finish(driver.stop()).unwrap_err();

        assert!(matches!(failure, LifecycleError::NotExited));
        assert_eq!(StableErrorCode::BrowserCrashed, failure.code());
        assert!(fixture.claimed());
        assert!(fixture.table.pids().contains(&300));
        assert_eq!(Phase::Stuck, driver.phase());
    }

    #[test]
    fn stop_fails_again_while_the_old_browser_survives_and_succeeds_once_it_is_gone() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.closes(Closes::Hang);
        finish(driver.start()).unwrap();
        fixture.table.make_immune(immune(300, TERMINATE_AND_KILL));
        assert_eq!(StableErrorCode::BrowserCrashed, code(finish(driver.stop())));

        assert_eq!(StableErrorCode::BrowserCrashed, code(finish(driver.stop())));
        assert!(fixture.claimed());

        fixture.table.make_immune([]);
        finish(driver.stop()).unwrap();

        assert_eq!(BTreeSet::new(), fixture.survivors(1));
        assert!(!fixture.claimed());
        assert_eq!(Phase::Stopped, driver.phase());
    }

    #[test]
    fn recover_does_not_relaunch_while_the_old_browser_survives() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.closes(Closes::Hang);
        finish(driver.start()).unwrap();
        fixture.table.make_immune(immune(300, TERMINATE_AND_KILL));

        assert_eq!(
            StableErrorCode::BrowserCrashed,
            code(finish(driver.recover()))
        );
        assert_eq!(
            StableErrorCode::BrowserCrashed,
            code(finish(driver.recover()))
        );
        assert_eq!(
            StableErrorCode::BrowserCrashed,
            code(finish(driver.start()))
        );

        assert_eq!(1, fixture.launches());

        fixture.table.make_immune([]);
        fixture.closes(Closes::Exit);
        finish(driver.recover()).unwrap();

        assert_eq!(2, fixture.launches());
        assert_eq!(BTreeSet::new(), fixture.survivors(1));
        assert!(fixture.claimed());
        assert_eq!(Phase::Running, driver.phase());
    }

    #[test]
    fn recover_launches_only_after_the_old_tree_is_gone() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(patient());
        fixture.script.exit_delay_snapshots.set(5);
        finish(driver.start()).unwrap();

        finish(driver.recover()).unwrap();

        let at_relaunch = &fixture.script.alive_at_launch.borrow()[1];
        assert!(
            browser_pids(300)
                .iter()
                .all(|pid| !at_relaunch.contains(pid))
        );
        assert_eq!(2, fixture.launches());
    }

    #[test]
    fn a_failed_launch_that_leaves_a_process_keeps_the_profile_claimed() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.script.launch_failure.set(true);
        fixture.closes(Closes::Hang);
        fixture.table.make_immune(immune(300, TERMINATE_AND_KILL));

        let failure = finish(driver.start()).unwrap_err();

        assert!(matches!(failure, LifecycleError::LaunchNotExited(_)));
        assert_eq!(StableErrorCode::BrowserCrashed, failure.code());
        assert!(fixture.claimed());
        assert_eq!(Phase::Stuck, driver.phase());
    }

    #[test]
    fn a_failed_launch_with_a_clean_exit_releases_the_profile() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.script.launch_failure.set(true);

        let failure = finish(driver.start()).unwrap_err();

        assert!(matches!(
            failure,
            LifecycleError::Launch(LaunchError::Failed { ref detail, .. })
                if detail == "the channel never connected"
        ));
        assert!(!fixture.claimed());
        assert_eq!(Vec::<(i64, Signal)>::new(), fixture.table.sent());
        assert_eq!(Phase::Stopped, driver.phase());
    }

    #[test]
    fn a_failed_wait_in_the_graceful_step_fails_stop_after_the_profile_is_released() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.script.wait_fails.set(true);
        finish(driver.start()).unwrap();

        let failure = finish(driver.stop()).unwrap_err();

        assert!(matches!(failure, LifecycleError::CloseFailed(_)));
        assert_eq!(StableErrorCode::BrowserCrashed, failure.code());
        assert!(!fixture.claimed());
        assert_eq!(Phase::Stopped, driver.phase());
    }

    #[test]
    fn recover_ignores_a_failed_wait_once_the_browser_exited() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.script.wait_fails.set(true);
        finish(driver.start()).unwrap();

        finish(driver.recover()).unwrap();

        assert_eq!(2, fixture.launches());
        assert!(fixture.claimed());
    }

    #[test]
    fn start_terminates_an_orphaned_leftover_before_launching() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.add_leftover(&fixture.profile_dir, 400, 1);

        finish(driver.start()).unwrap();

        let at_launch = fixture.script.alive_at_launch.borrow();
        assert_eq!(1, at_launch.len());
        assert!(LEFTOVER_TREE.iter().all(|pid| !at_launch[0].contains(pid)));
        assert_eq!(
            LEFTOVER_TREE
                .into_iter()
                .map(|pid| (pid, Signal::Terminate))
                .collect::<BTreeSet<_>>(),
            fixture.sent()
        );
        assert!(fixture.claimed());
        assert_eq!(1, fixture.launches());
    }

    #[test]
    fn start_leaves_a_leftover_under_a_live_parent_alone_and_reports_the_profile_in_use() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.table.put([record(700, 1, "/bin/zsh".to_owned())]);
        fixture.add_leftover(&fixture.profile_dir, 400, 700);

        assert_eq!(StableErrorCode::ProfileInUse, code(finish(driver.start())));

        assert_eq!(Vec::<(i64, Signal)>::new(), fixture.table.sent());
        assert_eq!(0, fixture.launches());
        assert!(!fixture.claimed());
        let alive = fixture.table.pids();
        assert!(LEFTOVER_TREE.iter().all(|pid| alive.contains(pid)));
        assert_eq!(Phase::Stopped, driver.phase());
    }

    #[test]
    fn start_reports_the_profile_in_use_when_the_leftover_survives() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.add_leftover(&fixture.profile_dir, 400, 1);
        fixture.table.make_immune(immune(400, TERMINATE_AND_KILL));

        assert_eq!(StableErrorCode::ProfileInUse, code(finish(driver.start())));
        assert_eq!(0, fixture.launches());
        assert!(!fixture.claimed());

        fixture.table.make_immune([]);
        finish(driver.start()).unwrap();

        assert_eq!(1, fixture.launches());
        assert!(fixture.claimed());
    }

    #[test]
    fn start_signals_nothing_when_the_process_table_is_unavailable() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.add_leftover(&fixture.profile_dir, 400, 1);
        fixture.table.fail(true);

        assert_eq!(StableErrorCode::ProfileInUse, code(finish(driver.start())));

        assert_eq!(Vec::<(i64, Signal)>::new(), fixture.table.sent());
        assert_eq!(0, fixture.launches());
        assert!(!fixture.claimed());
    }

    #[test]
    fn start_does_not_touch_the_browsers_of_other_profiles() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.add_leftover(&fixture.profile_dir, 400, 1);
        fixture.add_leftover(&fixture.root.join("managed-profile"), 500, 1);

        finish(driver.start()).unwrap();

        assert_eq!(
            BTreeSet::from(LEFTOVER_TREE),
            fixture.sent().into_iter().map(|(pid, _)| pid).collect()
        );
        let alive = fixture.table.pids();
        assert!([500, 501, 502].iter().all(|pid| alive.contains(pid)));
    }

    #[test]
    fn stop_settles_the_claim_of_a_dropped_start_before_it_returns() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.stall_blocking_call(0);

        abandon(driver.start());

        assert!(!fixture.claimed());
        assert_eq!(Phase::Stuck, driver.phase());
        finish(driver.stop()).unwrap();
        fixture.run_queued();
        assert!(!fixture.claimed());
        assert_eq!(0, fixture.launches());
        assert_eq!(Phase::Stopped, driver.phase());
    }

    #[test]
    fn a_start_dropped_while_claiming_is_retried_by_the_next_start() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.stall_blocking_call(0);
        abandon(driver.start());

        finish(driver.start()).unwrap();

        assert!(fixture.claimed());
        assert_eq!(1, fixture.launches());
        assert_eq!(Phase::Running, driver.phase());
    }

    #[test]
    fn a_start_dropped_while_launching_leaves_the_browser_for_stop_to_close() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.script.launch_hangs.set(true);

        abandon(driver.start());

        assert!(fixture.claimed());
        assert_eq!(Phase::Stuck, driver.phase());
        finish(driver.stop()).unwrap();
        assert_eq!(BTreeSet::new(), fixture.survivors(1));
        assert!(!fixture.claimed());
        assert_eq!(Phase::Stopped, driver.phase());
    }

    #[test]
    fn a_start_dropped_while_adopting_is_closed_and_relaunched_by_the_next_start() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.stall_blocking_call(1);

        abandon(driver.start());

        assert!(fixture.claimed());
        assert_eq!(Phase::Stuck, driver.phase());
        finish(driver.start()).unwrap();
        assert_eq!(BTreeSet::new(), fixture.survivors(1));
        assert_eq!(2, fixture.launches());
        assert!(fixture.claimed());
        assert_eq!(Phase::Running, driver.phase());
    }

    #[test]
    fn a_stop_dropped_while_opening_the_close_keeps_the_profile_for_the_next_stop() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        finish(driver.start()).unwrap();
        fixture.stall_blocking_call(0);

        abandon(driver.stop());

        assert!(fixture.claimed());
        assert_eq!(Phase::Stuck, driver.phase());
        finish(driver.stop()).unwrap();
        assert_eq!(BTreeSet::new(), fixture.survivors(1));
        assert!(fixture.script.channels.borrow()[0].get());
        assert!(!fixture.claimed());
        assert_eq!(Phase::Stopped, driver.phase());
    }

    #[test]
    fn a_stop_dropped_while_confirming_the_exit_is_finished_by_the_next_start() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        finish(driver.start()).unwrap();
        fixture.stall_blocking_call(1);

        abandon(driver.stop());

        assert_eq!(BTreeSet::new(), fixture.survivors(1));
        assert!(fixture.claimed());
        assert_eq!(Phase::Stuck, driver.phase());
        finish(driver.start()).unwrap();
        assert_eq!(2, fixture.launches());
        assert!(fixture.claimed());
        assert_eq!(Phase::Running, driver.phase());
    }

    #[test]
    fn the_exit_confirmation_of_a_dropped_stop_never_signals_the_replacement_browser() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        finish(driver.start()).unwrap();
        fixture.stall_blocking_call(1);
        abandon(driver.stop());

        finish(driver.start()).unwrap();
        fixture.run_queued();

        assert_eq!(BTreeSet::from(browser_pids(600)), fixture.survivors(2));
        assert_eq!(BTreeSet::new(), fixture.sent());
        assert!(fixture.claimed());
        assert_eq!(Phase::Running, driver.phase());
    }

    #[test]
    fn a_partial_launch_whose_close_was_unsurveyed_is_terminated_by_its_child_on_the_next_stop() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.script.launch_failure.set(true);
        fixture.script.table_fails_after_launch.set(true);

        let failure = finish(driver.start()).unwrap_err();

        assert!(matches!(failure, LifecycleError::LaunchNotExited(_)));
        assert!(fixture.claimed());
        assert_eq!(Phase::Stuck, driver.phase());
        fixture.table.fail(false);
        finish(driver.stop()).unwrap();
        assert_eq!(BTreeSet::new(), fixture.survivors(1));
        assert_eq!(BTreeSet::new(), fixture.sent());
        assert!(!fixture.claimed());
        assert_eq!(Phase::Stopped, driver.phase());
    }

    #[test]
    fn a_stop_dropped_while_a_hung_browser_quits_terminates_it_on_the_next_stop() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        fixture.closes(Closes::Hang);
        finish(driver.start()).unwrap();
        fixture.script.waits_stall.set(true);

        abandon(driver.stop());

        assert_eq!(BTreeSet::from(browser_pids(300)), fixture.survivors(1));
        assert!(fixture.claimed());
        assert_eq!(Phase::Stuck, driver.phase());
        fixture.script.waits_stall.set(false);
        finish(driver.stop()).unwrap();
        assert!(fixture.sent().contains(&(300, Signal::Terminate)));
        assert_eq!(BTreeSet::new(), fixture.survivors(1));
        assert!(!fixture.claimed());
        assert_eq!(Phase::Stopped, driver.phase());
    }

    #[test]
    fn a_closed_channel_moves_the_lifecycle_to_lost_and_start_replaces_it() {
        let fixture = Fixture::new();
        let mut driver = fixture.driver(fast());
        finish(driver.start()).unwrap();
        assert_eq!(Phase::Running, driver.phase());
        assert!(driver.extension().is_some());

        fixture.script.channels.borrow()[0].set(true);
        assert_eq!(Phase::Lost, driver.phase());
        assert!(driver.extension().is_none());
        assert!(fixture.claimed());

        finish(driver.start()).unwrap();
        assert_eq!(2, fixture.launches());
        assert_eq!(BTreeSet::new(), fixture.survivors(1));
        assert!(fixture.claimed());
        assert_eq!(Phase::Running, driver.phase());
    }
}
