# Launch-time timer settings for headless Firefox with the display asleep

Date: 2026-10-31 to 2026-11-01. Evidence, not requirements.

E16 made headless Firefox tick at 120 Hz with the display asleep by patching its vsync source to use a strict timer (patch 0004). E17 asks whether settings applied at launch, with no browser patch, can match it. The settings are tried from least to most invasive: per-process QoS and timer policy, App Nap, a held `NSProcessInfo` activity, launchd job keys, and Firefox prefs. Root-only kernel limits are reported but not changed. Every run had the display asleep.

| Component | Identifier |
| --- | --- |
| Stock Firefox | Official Firefox 159.0 for macOS, unpacked under `.work/e17/` and run read-only |
| Patched Firefox | Firefox 159.0 at `2ddd48eb` with E6's patches 0001–0003 and E16's 0004 (`add-on-devel`, `Nightly.app`), rebuilt for this task with the engine's `build.sh` in 5112 s |
| Harness | `benchmark/timer_settings/` and `tests/test_timer_settings.py`. It reuses E16's fixture, plan, analysis and loopback server (`benchmark/frame_cadence/` at `64c6a51`, the head of PR #275) and E6's Firefox prefs and process accounting (`prototypes/honest-firefox/honest.py`), loaded from copies under `.work/e17/` |
| Timer probe | `benchmark/timer_settings/timerprobe.m`: 200 one-shot waits of 8.33 ms per method on a worker thread, and a `hold` mode that keeps an `NSProcessInfo` activity open while it runs a child |
| Host | Mac16,8 (Apple M4 Pro, 12 cores), macOS 26.5 (25F71), XNU `timer_call.c` read at xnu-12377.1.9 |

## Answer

Settings partly suffice. Two launch conditions together give patch 0004's frame timestamps and nearly its input delivery: the broker's launchd job with `ProcessType` = `Interactive`, and `layout.frame_rate=120`. They do not give its callback timing. No setting a launcher can apply without root removes the kernel's timer leeway, and patch 0004 is the only configuration here whose rAF callbacks run on time.

| Question | Answer, measured with the display asleep |
| --- | --- |
| What sets the delay | Kernel timer coalescing. A timer's leeway depends on the thread's latency tier, and it is doubled while `machdep.user_idle_level` is 128, which it was in every run. The longest wait is 10.3 ms at tier 0, 12.5 ms at tier 1 and 75 ms at tier 3. The probe's maxima match these within 0.3 ms |
| What sets the tier | How the process was launched. A child of an agent shell (spawn type daemon) runs at tier 3, so 8.33 ms waits take 57 ms (p50) and 75 ms (max). The same probe in a launchd job with `ProcessType` = `Interactive` runs at tier 1: 11.5 ms p50 and 12.6 ms max. The user's broker is such a job, so broker-launched Firefox is in the better case. E16 measured from an agent shell |
| Stock Firefox, broker-like launch | rAF at a steady 16.7 ms (60 Hz), 36 of 71 `pointermove`. Animating CPU 14.5%, idle 4.4% |
| `layout.frame_rate=120`, broker-like launch | rAF timestamps 8.34 ms p50 and 8.54 ms p95, 100% within ±1 ms of 8.33 ms (patch: 8.34, 8.36, 100%). 66 (63–68) of 71 `pointermove` (patch: 69). Animating CPU 23.6% against the patch's 25.1%. The callbacks themselves run 1.97 ms after their timestamp at the median and 3.48 ms at p95 (patch: 0.09 and 0.12). Only 47% of callback-to-callback intervals are within ±1 ms of 8.33 ms, with a p95 of 12 ms (patch: 100%, 8.38 ms) |
| Per-process QoS without root | `taskpolicy -l 0 -t 0`: no change in either context. `taskpolicy -a` raises the main thread to user-interactive QoS in a launchd job and cuts the probe's maximum from 12.6 to 10.4 ms, but Firefox's frame callbacks do not change. Thread QoS, latency tier and darwin role set inside the process: no change in smoke probes, and `setpriority(PRIO_DARWIN_ROLE)` fails without root |
| App Nap | `-NSAppSleepDisabled YES` (argument domain, scratch-scoped): no change to any measure |
| `NSProcessInfo` activity | `NSActivityUserInitiated \| NSActivityLatencyCritical`, held by a parent around its child (batch) or by the process itself (smoke probes): no change to waits, frames or input. It only adds a `PreventUserIdleSystemSleep` power assertion |
| launchd `LegacyTimers` | launchd applies it (`properties = … legacy timer behavior`), yet waits, frames and input are unchanged |
| Root-only kernel limits | `kern.timer_coalesce_tier*_scale` and `_ns_max`, `kern.timer_coalesce_bg_*` and `kern.timer.coalescing_enabled` are root-writable and would change the leeway system-wide. They were read, not changed |
| Agent-shell launch, any setting | Nothing helps. Stock rAF is 134 ms with 7 moves, and `layout.frame_rate=120` gives 62 ms with 15 moves, as in E16. Patch 0004 gives 8.34 ms and 68 moves here too |

## Conditions

- **Display state.** Read-only, at the start and end of every run: `CGDisplayIsAsleep` from CoreGraphics, the last `Display is turned on/off` line of `pmset -g log`, the `UserIsActive` level from `pmset -g assertions`, and `machdep.user_idle_level`. A run counts only if the display is asleep at both ends with the same last transition. A logger also wrote a line every minute. In all 207 final runs (2026-11-01 01:20–03:04), CoreGraphics reported asleep at both ends, the last transition was `Display is turned off` at 2026-10-31 23:22:01, and `user_idle_level` was 128. The display was never woken, and no window, global input event or permission prompt was used.
- **One natural wake.** At 2026-10-31 23:21:31 the display turned on for 30 s (`powerd` `com.apple.powermanagement.lidopen` and a WindowServer `AppleM68Buttons` tickle in `pmset -g log`), with `user_idle_level` 0 and `CGDisplayIsAsleep` false. That was a hardware event, not this task. The one run spanning it was discarded by the end-of-run check.
- **A discarded first batch.** The first asleep batch (2026-10-31 23:09–23:51, 86 runs) was dropped whole. From 23:28, shell-context runs wrapped by the activity holder left their Firefox running: `terminate()` reached the holder but not its child. From 23:30, another task's Firefox build pushed the 1-minute load to 30–46. The harness now signals the whole process group, the holder forwards `SIGTERM` to its child, each run records any leftover browser as `strays` and is invalid if there are any, and a `--max-load` gate waits before each run. In the final batches, the gate held each run until the 1-minute load was at most 6. The load read at the start of the scenario was 1.2–7.8, and at the end at most 12.5 (one run; the next highest was 8.5). No run had strays. Load per run is in the result files.
- **Launch contexts.** "Shell" runs are children of the agent's shell. "Interactive" runs are transient launchd jobs (`launchctl bootstrap gui/501` on a plist under `.work/e17/`, with `ProcessType` = `Interactive`, `RunAtLoad`, no `KeepAlive`), removed with `launchctl bootout`.
- **Isolation.** Every Firefox ran headless with `-no-remote`, a fresh profile, E6's loopback-only and quiet-start prefs, `privacy.reduceTimerPrecision=false`, and `HOME`, `TMPDIR` and `CFFIXED_USER_HOME` pointing at the run's scratch directory. Pages came from E16's loopback fixture.
- **Input.** E16's 71-move plan is sent inside the engine, from a chrome-scope script run over WebDriver BiDi (`MOZ_REMOTE_ALLOW_SYSTEM_ACCESS=1`). It calls `windowUtils.sendNativeMouseEvent` and waits on `Timer.sys.mjs`, as E6's Experiment does. BiDi `input.performActions` was not used, because each action waits for a frame: in a smoke run it took 9.8 s for the 1.5 s plan. The in-engine plan took 1511–1615 ms in every run.
- **Measures.** E16's analysis gives the rAF interval from the timestamp argument (median, p95, share within ±1 ms of 8.33 ms), `pointermove` count, coalesced samples and `setTimeout(10)`. E17 adds callback timing: the interval between `performance.now()` at successive rAF callbacks, and the lateness of each callback after its own timestamp. CPU is the summed CPU time of the browser's process tree over 10 s, first on a static page after a 5 s settle, then while the fixture animates.
- **Rounds.** Each configuration ran 3 rounds, interleaved, in reverse order on even rounds. Cells show the median of the 3 runs, with the range in brackets. Patched Firefox ran in its own batch just before the stock batch, and the `LegacyTimers` batch ran right after, with its own `base` and `fr120` controls.

## 1. Why ordinary timers are late, and what sets the delay

Every ordinary timer gets leeway from the kernel (`timer_call_slop` and `timer_compute_leeway` in `osfmk/kern/timer_call.c`). The leeway is a fraction of the requested delay, capped per class. The kernel skips coalescing for realtime threads, for `TIMER_CALL_USER_CRITICAL` timers (`NOTE_CRITICAL`, `DISPATCH_TIMER_STRICT`), and for thread groups with the critical or strict-timers flag. For other timers the class is darwin-bg, then kernel, then fixed priority, then the thread's effective latency tier, then timeshare. After the cap, the kernel adds `user_idle_level / 128` of the leeway again. `machdep.user_idle_level` read 128, its maximum, in every display-asleep run, so the leeway was doubled.

The limits on this host, read with `sysctl` (root can change them; this task did not):

| Class | Scale (shift) | Cap (ms) | Leeway for 8.33 ms | Doubled while idle | Longest wait (ms) |
| --- | --- | --- | --- | --- | --- |
| Latency tier 0 (user-interactive QoS) | 3 (÷8) | 1 | 1.0 | 2.0 | 10.3 |
| Latency tier 1 (default QoS) | 2 (÷4) | 5 | 2.1 | 4.2 | 12.5 |
| Latency tier 2 | 1 (÷2) | 20 | 4.2 | 8.3 | 16.7 |
| Latency tier 3 (utility QoS) | −2 (×4) | 75 | 33.3 | 66.7 | 75 |
| Darwin background | −5 (×32) | 100 | 100 | 200 | 208 |
| Kernel, fixed priority, timeshare, tiers 4 and 5 | 3 (÷8) | 1 | 1.0 | 2.0 | 10.3 |

`kern.timer.coalescing_enabled` = 1 and `kern.timer_resort_threshold_ns` = 50 ms. The maxima measured below match the longest-wait column within 0.3 ms, so this table explains every ordinary-timer result in this report.

## 2. The launch context decides the tier

A process inherits its effective latency tier from how launchd started its ancestors, not from anything Firefox sets.

| Context | How it is started | `launchctl` spawn type | Main thread QoS read by the probe | Tier inferred from the measured maximum |
| --- | --- | --- | --- | --- |
| Agent shell | Child of the T3 Code LaunchAgent, which sets no `ProcessType` | daemon (3) | utility | 3 |
| Interactive job | A transient launchd job with `ProcessType` = `Interactive` | interactive (4) | default | 1 |
| Interactive job under `taskpolicy -a` | The same, wrapped | interactive (4) | user-interactive | 0 |

The user's installed broker, `org.nix-community.home.live-web-broker`, has `ProcessType` = `Interactive` and reports spawn type interactive (4) (read with `launchctl print` and `plutil`, nothing changed). A broker-launched Firefox therefore runs in the second row, not the first. E16 ran its batch from an agent shell, which is the first row. That explains why E16's stock Firefox ticked at 134 ms while the same build here, launched like the broker, ticks at 60 Hz.

The interactive context was reproduced with a transient job: `launchctl bootstrap gui/501` on a plist written under `.work/e17/`, removed with `launchctl bootout`. Nothing was written to `~/Library/LaunchAgents`.

## 3. Probe: 8.33 ms waits under each setting

Waits in ms, 200 per method per run. `kqueue` is `EVFILT_TIMER` with `NOTE_USECONDS`, `condvar` is `pthread_cond_timedwait_relative_np`, `run loop` is `CFRunLoopRunInMode`, `strict dispatch` is a `DISPATCH_TIMER_STRICT` source, and `time-constraint` is `mach_wait_until` on a thread with the time-constraint policy. `dispatch` and `nanosleep` behave like `kqueue` and are in the result files.

| Config | Runs | kqueue p50 | kqueue p95 | kqueue max | condvar max | run loop max | strict dispatch p50 | time-constraint p50 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| shell:base | 3 | 56.7 (56.5–58.6) | 73.6 (73.4–73.7) | 74.9 (74.6–75) | 75 (75–78.4) | 74.9 (74.5–77.9) | 8.38 (8.38–8.38) | 8.34 (8.34–8.35) |
| shell:tier0 | 3 | 53.4 (53–56.2) | 72.6 (72.6–73) | 74.9 (74.8–75) | 75 (74.9–78.9) | 74.9 (74.7–83.4) | 8.38 (8.38–8.39) | 8.35 (8.34–8.35) |
| shell:app-policy | 3 | 57.9 (54.5–63) | 73.4 (72.5–73.9) | 75 (74.3–93.3) | 75 (75–76.7) | 74.8 (74.6–74.8) | 8.38 (8.38–8.39) | 8.34 (8.34–8.35) |
| shell:activity | 3 | 60.1 (55.9–60.7) | 73.3 (72.9–73.7) | 75 (75–75.8) | 75 (75–75) | 74.8 (74.7–74.8) | 8.38 (8.36–8.39) | 8.34 (8.34–8.35) |
| interactive:base | 3 | 11.5 (10.8–11.8) | 12.6 (12.5–12.6) | 12.6 (12.6–12.6) | 12.6 (12.6–12.6) | 12.7 (12.6–13.5) | 8.38 (8.38–8.38) | 8.35 (8.34–8.35) |
| interactive:tier0 | 3 | 11.7 (10.7–11.9) | 12.5 (12.5–12.5) | 12.6 (12.6–12.8) | 12.6 (12.6–13.9) | 12.7 (12.7–14.8) | 8.39 (8.38–8.39) | 8.35 |
| interactive:activity | 3 | 11.1 (10.6–12.1) | 12.5 (12.5–12.6) | 12.6 (12.6–12.6) | 12.6 (12.6–14.5) | 12.7 (12.6–13) | 8.39 (8.38–8.39) | 8.35 (8.35–8.35) |
| interactive:app-policy | 3 | 10.4 (10.3–10.4) | 10.4 (10.4–10.4) | 10.4 (10.4–10.4) | 10.4 (10.4–10.4) | 10.5 (10.5–10.6) | 8.38 (8.38–8.39) | 8.35 (8.35–8.35) |
| interactive:app-policy-tier0 | 3 | 10.4 (10.2–10.4) | 10.4 (10.4–10.4) | 10.4 (10.4–10.4) | 10.4 (10.4–10.4) | 10.5 (10.5–10.5) | 8.39 (8.38–8.39) | 8.35 (8.34–8.35) |

`LegacyTimers` batch:

| Config | Runs | kqueue p50 | kqueue p95 | kqueue max | condvar max | run loop max | strict dispatch p50 | time-constraint p50 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| interactive:base | 3 | 11.9 (11.8–12.4) | 12.6 (12.5–12.6) | 12.6 (12.6–12.6) | 12.6 (12.5–14.5) | 12.7 (12.6–13.6) | 8.38 (8.37–8.39) | 8.34 (8.34–8.35) |
| interactive:legacy | 3 | 11.2 (10.9–12) | 12.5 (12.5–12.5) | 12.6 (12.5–13.5) | 12.6 (12.6–12.6) | 13.5 (12.7–13.8) | 8.38 (8.36–8.38) | 8.35 (8.34–8.35) |

- Latency tier 0 (`taskpolicy -l 0 -t 0`) and the activity do nothing in either context. The probe reports a utility main thread in the shell context and default in the interactive one, whatever the wrapper.
- `taskpolicy -a` changes the task role to 7 (`TASK_DEFAULT_APPLICATION`) and the darwin role to 2 (UI). In the interactive context it raises the main thread to user-interactive QoS and caps waits at 10.4 ms, the tier-0 bound. In the shell context it changes neither the QoS nor the waits.
- Strict, critical and time-constraint waits stay at 8.34–8.39 ms in every context, as in E16.

## 4. Firefox: frames, input and CPU

All values in ms unless marked. `rAF` columns use the callback's timestamp argument. `callback` columns use `performance.now()` at successive callbacks. `late` is callback time minus timestamp. `moves` is `pointermove` for 71 moves. `coal>1` is the share of events carrying more than one coalesced sample. `timer10` is `setTimeout(10)`.

| Config | rAF p50 | rAF p95 | rAF ±1 ms | callback p95 | callback ±1 ms | late p50 | late p95 | moves | coal>1 | timer10 p50 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| interactive:base | 16.7 (16.7–16.7) | 16.7 (16.7–16.7) | 0% | 22.5 (21.7–22.5) | 0% (0%–0.837%) | 4.1 (3.01–4.14) | 6.72 (6.26–7.12) | 36 (35–37) | 85.7% (83.8%–86.1%) | 10.1 (10.1–10.1) |
| interactive:tier0 | 16.7 (16.7–16.7) | 16.7 (16.7–16.7) | 0% | 22.5 (22.5–23.4) | 0% (0%–0.837%) | 3.92 (3.74–4.2) | 6.85 (6.8–7.04) | 36 (36–37) | 75% (72.2%–78.4%) | 10.1 (10–10.1) |
| interactive:app-policy | 16.7 (16.7–16.7) | 16.7 (16.7–17.2) | 0% | 22.7 (22.6–24.1) | 0.418% (0.417%–0.837%) | 3.88 (3.88–4.15) | 7.22 (6.52–7.38) | 36 (36–37) | 75% (70.3%–80.6%) | 10.1 (10–10.1) |
| interactive:app-policy-tier0 | 16.7 (16.7–16.7) | 16.7 (16.7–16.9) | 0% | 22.5 (22.1–22.5) | 0.418% (0.418%–0.837%) | 3.98 (3.72–4.04) | 7.14 (6.36–7.14) | 36 | 77.8% (77.8%–80.6%) | 10.1 (10.1–10.1) |
| interactive:nap-off | 16.7 (16.7–16.7) | 16.7 (16.7–16.8) | 0% | 22.6 (22.4–22.7) | 0.418% (0.418%–1.67%) | 3.88 (3.17–3.92) | 7.06 (6.62–7.13) | 37 (36–37) | 78.4% (77.8%–78.4%) | 10.1 (10.1–10.1) |
| interactive:activity | 16.7 (16.7–16.7) | 16.7 (16.7–16.7) | 0% | 22.5 (22.5–23.3) | 0.837% (0.418%–1.26%) | 3.73 (3.44–3.99) | 7.29 (7.1–7.32) | 36 (36–37) | 80.6% (70.3%–88.9%) | 10.1 (10.1–10.1) |
| interactive:all | 16.7 (16.7–16.7) | 16.8 (16.7–16.9) | 0% | 22.6 (22.5–23.7) | 0.418% (0.417%–1.26%) | 3.89 (3.27–4.2) | 7.02 (7.02–7.38) | 36 | 77.8% (77.8%–91.7%) | 10.1 (10.1–10.1) |
| interactive:fr120 | 8.34 (8.34–8.34) | 8.54 (8.38–8.7) | 100% | 12 (11.3–12) | 47.2% (45.9%–57.8%) | 1.97 (1.42–2.13) | 3.48 (3.44–3.6) | 66 (63–68) | 7.58% (4.41%–12.7%) | 10.1 (10.1–10.1) |
| interactive:tier0-fr120 | 8.34 (8.34–8.34) | 8.46 (8.4–8.68) | 100% (99.8%–100%) | 12 (12–12) | 49.2% (43.8%–56.8%) | 2.06 (1.6–2.15) | 3.56 (3.48–3.56) | 68 (62–69) | 4.41% (2.9%–14.5%) | 10.1 |
| interactive:app-policy-fr120 | 8.34 (8.34–8.34) | 8.5 (8.34–8.6) | 100% | 11.9 (10.8–12) | 56.2% (45.7%–59.5%) | 2.16 (1.66–2.2) | 3.46 (3.44–3.54) | 67 (66–67) | 5.97% (5.97%–7.58%) | 10.1 (10.1–10.1) |
| interactive:nap-off-fr120 | 8.34 (8.34–8.34) | 8.48 (8.4–8.62) | 100% (99.8%–100%) | 12 (11.4–12) | 52.8% (43.6%–53.2%) | 2.05 (1.66–2.06) | 3.56 (3.5–3.7) | 69 (69–70) | 2.9% (1.43%–2.9%) | 10.1 (10.1–10.1) |
| interactive:activity-fr120 | 8.34 (8.34–8.34) | 8.54 (8.34–8.6) | 100% | 12 (11.7–12) | 44.1% (44.1%–60.3%) | 1.99 (1.86–2.13) | 3.52 (3.52–3.64) | 66 (64–70) | 7.58% (1.43%–10.9%) | 10.1 (10.1–10.1) |
| interactive:all-fr120 | 8.34 (8.34–8.34) | 8.6 (8.52–8.66) | 100% | 12 (11.4–12) | 48.2% (42.6%–48.6%) | 1.84 (1.57–1.85) | 3.48 (3.44–3.64) | 61 (58–68) | 16.4% (4.41%–22.4%) | 10.1 (10.1–10.1) |
| patched/interactive:strict-vsync | 8.34 (8.34–8.34) | 8.36 | 100% | 8.38 (8.38–8.42) | 100% (95.4%–100%) | 0.09 (0.08–0.12) | 0.12 (0.1–0.2) | 69 (69–70) | 2.9% (1.43%–2.9%) | 10.1 (10.1–10.1) |
| shell:base | 134 (113–137) | 143 (142–143) | 0% | 143 (142–143) | 0% | 0.14 (0.08–0.14) | 1.2 (0.283–3.31) | 7 (7–9) | 85.7% (85.7%–88.9%) | 10.1 (10–10.1) |
| shell:tier0 | 131 (130–136) | 142 (142–142) | 0% | 142 (142–142) | 0% (0%–3.12%) | 0.16 (0.08–0.18) | 0.24 (0.236–4.26) | 7 (7–8) | 85.7% (85.7%–87.5%) | 10.1 (10–10.1) |
| shell:app-policy | 130 (117–138) | 143 (140–144) | 0% | 143 (140–144) | 0% | 0.14 (0.13–0.17) | 0.324 (0.281–1.61) | 8 (7–9) | 87.5% (85.7%–88.9%) | 10.1 |
| shell:nap-off | 129 (122–133) | 143 (143–143) | 0% | 143 (143–143) | 0% | 0.12 (0.06–0.21) | 0.269 (0.214–0.407) | 8 (7–9) | 77.8% (75%–85.7%) | 10.1 (10.1–10.1) |
| shell:activity | 134 (131–136) | 141 (141–144) | 0% | 142 (141–144) | 0% | 0.16 (0.12–0.16) | 4.16 (0.28–39.2) | 10 (8–12) | 83.3% (80%–87.5%) | 10.1 (10.1–10.1) |
| shell:fr120 | 61.6 (60.7–63.7) | 71 (70.9–71.6) | 6.85% (2.86%–8.97%) | 71 (70.9–71.6) | 1.28% (0%–1.37%) | 0.12 (0.1–0.14) | 3.32 (0.37–3.75) | 15 (14–16) | 85.7% (75%–86.7%) | 10.1 (10.1–10.1) |
| shell:tier0-fr120 | 62.3 (61.8–64.1) | 71.1 (70.8–71.3) | 5.71% (4.35%–14.7%) | 71 (70.8–71.3) | 1.43% (0%–1.45%) | 0.12 (0.1–0.14) | 0.51 (0.28–12.7) | 15 (14–17) | 80% (64.7%–92.9%) | 10.1 |
| shell:app-policy-fr120 | 62.8 (57.5–63.4) | 71 (71–71.6) | 6.85% (2.9%–7.79%) | 71.3 (71–71.6) | 1.3% (0%–1.37%) | 0.12 (0.12–0.14) | 2.64 (0.273–3.95) | 14 (12–17) | 82.4% (78.6%–83.3%) | 10.1 (10.1–10.1) |
| shell:all-fr120 | 65 (61–67) | 71.2 (70.8–71.7) | 4.55% (1.59%–9.46%) | 71.3 (70.9–71.7) | 0% (0%–1.35%) | 0.14 (0.12–0.16) | 3.61 (0.234–4.95) | 15 (13–16) | 92.3% (68.8%–93.3%) | 10.1 (10.1–10.1) |
| patched/shell:strict-vsync | 8.34 | 8.34 | 100% | 8.38 (8.38–8.4) | 100% | 0.04 (0.02–0.06) | 0.08 (0.08–0.1) | 68 | 4.41% | 10 |

| Config | idle CPU % | animating CPU % | animating rAF p50 |
| --- | --- | --- | --- |
| interactive:base | 4.4 (4.39–4.52) | 14.5 (14.3–16.2) | 16.7 (16.7–16.7) |
| interactive:tier0 | 4.35 (4.19–4.45) | 13.3 (12.9–14.1) | 16.7 (16.7–16.7) |
| interactive:app-policy | 4.42 (3.96–4.95) | 13.9 (12.7–14.8) | 16.7 |
| interactive:app-policy-tier0 | 4.4 (4.34–4.81) | 14 (13.6–15) | 16.7 (16.7–16.7) |
| interactive:nap-off | 4.36 (4.33–4.48) | 14.8 (13.2–14.8) | 16.7 (16.7–16.7) |
| interactive:activity | 4.45 (4.13–4.52) | 13.6 (12.2–14.2) | 16.7 (16.7–16.7) |
| interactive:all | 4.24 (4.19–4.35) | 14 (12.7–14.3) | 16.7 (16.7–16.7) |
| interactive:fr120 | 4.2 (3.93–4.56) | 23.6 (17.3–25.9) | 8.34 (8.34–8.34) |
| interactive:tier0-fr120 | 4.13 (4.12–4.15) | 23.8 (22.4–24.5) | 8.34 (8.34–8.34) |
| interactive:app-policy-fr120 | 3.99 (3.74–4.14) | 24.1 (23.5–28.6) | 8.34 (8.34–8.34) |
| interactive:nap-off-fr120 | 4.22 (4.12–4.26) | 25.3 (23.7–26.1) | 8.34 (8.34–8.34) |
| interactive:activity-fr120 | 4.08 (3.98–4.2) | 25 (23.3–25.1) | 8.34 |
| interactive:all-fr120 | 4.15 (3.94–4.32) | 24.4 (23.3–26.5) | 8.34 (8.34–8.34) |
| patched/interactive:strict-vsync | 3.88 (3.72–4.22) | 25.1 (24.4–25.4) | 8.34 (8.34–8.34) |
| shell:base | 4.26 (3.61–5.13) | 4.58 (2.55–4.89) | 133 (123–136) |
| shell:tier0 | 4.66 (4.32–5.47) | 4.5 (1.93–4.6) | 134 (112–135) |
| shell:app-policy | 4.58 (3.71–5.29) | 4.9 (4.01–5.16) | 135 (129–135) |
| shell:nap-off | 4.29 (3.5–5.22) | 4.91 (1.48–5.07) | 132 (122–134) |
| shell:activity | 4.61 (4.37–5.33) | 5.06 (5–5.24) | 134 (133–138) |
| shell:fr120 | 5.01 (4.08–5.01) | 6.49 (6.44–6.73) | 59.2 (58.2–62.3) |
| shell:tier0-fr120 | 4.95 (4.43–5.66) | 6.49 (4.13–7.76) | 62.5 (57–63.9) |
| shell:app-policy-fr120 | 4.82 (4.31–5.06) | 6.74 (6.73–6.88) | 63.6 (62.2–64.1) |
| shell:all-fr120 | 4.56 (4.42–5.09) | 6.44 (5.11–7.78) | 61.8 (61.7–63.7) |
| patched/shell:strict-vsync | 2.86 (2.65–3.06) | 7.39 (7.11–8.13) | 8.34 (8.34–8.34) |

`LegacyTimers` batch, interactive context only (the key needs a launchd job):

| Config | rAF p50 | rAF ±1 ms | callback p95 | callback ±1 ms | late p50 | late p95 | moves | coal>1 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| interactive:base | 16.7 (16.7–16.7) | 0% | 22.3 (22.2–23.3) | 0.417% (0%–0.42%) | 4.02 (2.58–4.3) | 6.88 (6.66–7.4) | 36 | 72.2% (72.2%–77.8%) |
| interactive:legacy | 16.7 (16.7–16.7) | 0% | 22.1 (21.9–22.1) | 0.418% (0%–0.837%) | 4.15 (3.36–4.3) | 6.8 (6.78–6.84) | 36 (36–37) | 77.8% (75.7%–88.9%) |
| interactive:fr120 | 8.34 (8.34–8.34) | 100% | 11.6 (11.5–12) | 53.4% (52.2%–59.5%) | 2.14 (2.14–2.17) | 3.52 (3.46–3.58) | 66 (65–69) | 7.58% (2.9%–9.23%) |
| interactive:legacy-fr120 | 8.34 (8.34–8.34) | 100% | 11.8 (11.1–12) | 57.4% (50.3%–57.8%) | 1.94 (1.93–2.14) | 3.48 (3.46–3.66) | 67 (67–69) | 5.97% (2.9%–5.97%) |
| interactive:legacy-app-policy-fr120 | 8.34 (8.34–8.34) | 100% | 12 (11.8–12) | 53.8% (51.9%–57.4%) | 2.08 (1.88–2.1) | 3.56 (3.48–3.7) | 65 (64–68) | 9.23% (4.41%–10.9%) |

| Config | idle CPU % | animating CPU % |
| --- | --- | --- |
| interactive:base | 4.29 (3.51–4.45) | 14 (8.11–14.1) |
| interactive:legacy | 4.36 (4.33–4.43) | 14.2 (14.1–15.1) |
| interactive:fr120 | 4.28 (4.13–4.39) | 25.1 (24.3–28.2) |
| interactive:legacy-fr120 | 4.18 (4.07–4.26) | 24.6 (21.7–24.8) |
| interactive:legacy-app-policy-fr120 | 4.14 (4.08–4.21) | 24.8 (23.1–25.2) |

- **Stock vsync.** `OSXVsyncSource` (`CVDisplayLink`) ticks at 60 Hz with the display asleep. Its timestamps are exact in the interactive context, while callbacks run 4 ms late at the median and 7 ms at p95. In the shell context the same source ticks every 134 ms. With 16.7 ms frames, 36 of 71 moves arrive, and 75–86% of events carry more than one coalesced sample.
- **`layout.frame_rate=120`.** `SoftwareVsyncSource` posts each tick as an ordinary delayed task. In the interactive context it fires up to about 4 ms late, the doubled tier-1 leeway. The timestamp a page sees is the scheduled tick, so `rAF` intervals look exact while callback intervals spread to a 12 ms p95. In the shell context the tick is 33–67 ms late, the timestamps move with it, and both measures show 62 ms.
- **QoS and activity on top of the pref.** `taskpolicy -a`, tier 0, App Nap off, the activity, `LegacyTimers` and their combinations leave callback lateness at 1.8–2.2 ms p50 and 3.5–3.6 ms p95, and callback intervals at 44–58% within ±1 ms. The vsync thread therefore does not inherit the tier-0 bound that `taskpolicy -a` gives the probe's worker; that is inferred, not traced. `pointermove` delivery is 61–69 of 71 across these runs, against 69–70 with the patch.
- **Patch 0004.** In both contexts, timestamps and callbacks agree: 0.04–0.09 ms late at the median, and 100% of callback intervals within ±1 ms. Input is 68–69 of 71 moves, with 2.9–4.4% of events carrying more than one coalesced sample.
- **CPU.** At 8.34 ms frames in the interactive context, animating CPU is 23.6–25.3% with the pref and 25.1% with the patch, and idle CPU is 4.0–4.3% against 3.9%. At 60 Hz it is 13.3–14.8%. In the shell context, animating CPU is 4.5–5.1% at 134 ms frames and 6.4–6.7% with the pref. Patched Firefox in the shell context used 7.4% while animating at 8.34 ms, against E16's 24.6% for the same patch and context; that difference was not traced.

## 5. Comparison with E16

| Measure | E16 f-patch (shell) | E17 patch 0004, interactive | E17 `layout.frame_rate=120`, interactive | E17 stock, interactive | E16 f-e6 (shell) | E17 stock, shell | E16 f-fr120 (shell) | E17 `layout.frame_rate=120`, shell |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| rAF p50 / p95 (ms) | 8.34 / 8.38 | 8.34 / 8.36 | 8.34 / 8.54 | 16.7 / 16.7 | 134 / 143 | 134 / 143 | 65.6 / 71.9 | 61.6 / 71 |
| rAF within ±1 ms | 99.6% | 100% | 100% | 0% | 0% | 0% | 4.4% | 6.9% |
| Callback intervals within ±1 ms | not measured | 100% | 47% | 0% | not measured | 0% | not measured | 1.3% |
| `pointermove` of 71 | 70 | 69 | 66 | 36 | 8 | 7 | 16 | 15 |
| Idle / animating CPU % | 3.93 / 24.6 | 3.88 / 25.1 | 4.2 / 23.6 | 4.4 / 14.5 | 4.0 / 4.26 | 4.26 / 4.58 | 3.9 / 6.23 | 5.01 / 6.49 |
| kqueue 8.33 ms wait p50 / p95 / max (ms) | 33.8 / 52.4 / 72.2 | — | 11.5 / 12.6 / 12.6 (interactive probe) | — | — | 56.7 / 73.6 / 74.9 (shell probe) | — | — |

E17's shell-context results reproduce E16's within run-to-run spread, so the difference in the broker-like columns comes from the launch context, not from the build or the harness. E16's probe median was lower than E17's shell probe; both are tier-3 waits with the same 75 ms bound.

## Recommendation

- Keep patch 0004 if rAF callbacks should run on the 8.33 ms grid, as they do on an awake 120 Hz Mac. With the pref alone, a page that reads `performance.now()` in its rAF callbacks sees about half of its intervals off by more than 1 ms, and a 12 ms p95, even though the timestamps passed to it are exact.
- If a patch-free path is needed, or as a fallback when 0004 is not in a build, launch Firefox from a launchd job with `ProcessType` = `Interactive`, as the installed broker already is, and set `layout.frame_rate=120`. That gives exact rAF timestamps, 66 of 71 moves and the patch's CPU cost. Never launch the measured browser as a child of an agent shell: there every setting stays at 62–134 ms.
- `taskpolicy`, App Nap, `NSProcessInfo` activities and `LegacyTimers` add nothing measurable to either path and need not be applied.

## Open gaps

- **Display awake.** The display stayed asleep from 23:22 until the end of the task, so no awake batch was run. With the display awake, `user_idle_level` drops to 0 (seen during the 30 s wake), which halves the leeway, and `CVDisplayLink` follows the real panel. Whether stock Firefox reaches 120 Hz, and how the pref's callbacks spread, is unmeasured awake.
- **Root-only limits.** Lowering `kern.timer_coalesce_tier1_ns_max` (or the tier-0 limit together with `taskpolicy -a`) should bound the pref's lateness, but it is system-wide and needs root. It was not tested.
- **Why `taskpolicy -a` stops at the probe.** It caps the probe's worker at the tier-0 bound but leaves Firefox's callback lateness unchanged. Whether Firefox's vsync thread sets its own QoS, or the lateness comes after the timer, was not traced.
- **Shell-context CPU for patch 0004.** 7.4% here against 24.6% in E16, at the same 8.34 ms frames, not traced.
- **Real-Mac callback jitter.** How evenly rAF callbacks run on an awake 120 Hz Mac was not measured here; E16's reference section gives only frame rates.

## Files written outside the scratch directory

- **Scratch.** The stock and patched Firefox builds, the build tree, profiles, launchd plists, probe binaries, logs and results were all under `.work/e17/`, which was removed at the end.
- **Guarded folders.** `~/Library/Application Support/{Firefox,Mozilla}`, `~/Library/Caches/Mozilla`, `~/Library/LaunchAgents` and `~/Library/Preferences/org.mozilla.*.plist` were listed with modification times before the first launch and compared at the end, along with `launchctl list`. Nothing this task launched wrote there: Firefox's preference plists are unchanged, and `~/Library/Caches/Mozilla` has no new update directory, unlike E16, because `CFFIXED_USER_HOME` pointed at the scratch home. The changes found belong to other software: `Caches/Mozilla/updates/Applications/Zen` (Zen), `LaunchAgents/org.nix-community.home.t3-code-visuals.plist` (rewritten at 23:27:21 and 01:58:03, when T3 Code restarted), `Preferences/org.mozilla.camoufox.plist` (another task's Camoufox), and rotating `mdworker` entries in `launchctl list`. No `io.github.grisetio.live-web.e17.*` job remains.
- **Untouched.** The installed broker, `~/.local/share/live-web/`, `~/.local/share/agent-browser/`, Zen, Chrome and every real profile were not touched. The broker's job was only read with `launchctl print` and `plutil`.

## Sources

- XNU `osfmk/kern/timer_call.c` at xnu-12377.1.9 (`timer_call_slop`, `timer_compute_leeway`, `timer_user_idle_level`), read 2026-10-31.
- `man launchd.plist` on macOS 26.5 (`ProcessType`, `LegacyTimers`) and `taskpolicy` usage output.
- Firefox 159.0 source at `2ddd48eb`, as cited in E16: `gfx/thebes/gfxPlatformMac.cpp`, `gfx/thebes/SoftwareVsyncSource.cpp`, `xpcom/threads/TimerThreadMonitor_darwin.cpp`; and the remote agent's chrome-scope evaluation in `omni.ja`.
- E16 (`docs/research/frame-cadence-2026-10.md` in PR #275 at `64c6a51`) and E6 (patched Firefox driver).
