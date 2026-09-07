#!/usr/bin/env python3
# PROTOTYPE - ticket #8 "Validate selected-engine broker behavior" (parent #1).
# Standalone broker-feasibility probe: one asyncio process holds a minimal
# broker (workspaces, acceptance ordering, one global input lane, popup
# attribution, takeover epochs, typed results) plus a local deterministic HTTP
# fixture. The broker drives official Camoufox 0.5.5 through its async API
# (Playwright 1.60.0 / Juggler) with one headed persistent context.
#
# NOT production code and NOT a transport prototype: commands are method calls
# into the broker, not socket messages. Persistence is under test on purpose
# (profile, fingerprint config, auth sentinel, journal).
#
# Runtime data (profile, identity, journal, full reads) goes only under
# --runtime. The only file written beside this script is the sanitized
# results.json. No external sites are contacted.
#
# Human evaluation: interactive by default in a real terminal. The run pauses
# at Enter gates (asynchronous stdin read on an executor thread) before each
# headed launch and after it, so one-time focus behavior and manual window
# use can be observed without the window closing. LIVE_WEB_PROTOTYPE_NONINTERACTIVE=1
# or a non-TTY stdin disables all gates; Enter never confirms an observation.

from __future__ import annotations

import argparse
import asyncio
import hashlib
import json
import os
import platform
import signal
import subprocess
import sys
import time
import traceback
from datetime import datetime, timezone
from pathlib import Path

BOUNDED_READ_DEFAULT = 2000
CMD_TIMEOUT = 60.0
CRASH_WAIT = 10.0

# Typed result types on the broker surface.
T_OK = "ok"
T_NOT_RUNNING = "not_running"
T_STATE_CHANGED = "browser_state_changed"
T_CRASHED = "browser_crashed"
T_ERROR = "error"
T_RECOVERED = "recovered"

RUN_ID = "unset"


def now() -> float:
    return time.monotonic()


def wall() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%f")[:-3] + "Z"


def log(msg: str) -> None:
    print(f"[{wall()}] {msg}", flush=True)


def brief(s, n: int = 200) -> str:
    s = str(s or "")
    return s if len(s) <= n else s[: n - 14] + f"...(+{len(s) - n + 14} chars)"


def bound(d: dict, n: int = 160) -> dict:
    return {k: (brief(v, n) if isinstance(v, str) else v) for k, v in d.items()}


# --------------------------------------------------------------------------
# Human evaluation gates
# --------------------------------------------------------------------------

def _interactive() -> bool:
    """Human evaluation runs by default in a real terminal. Forced off by
    LIVE_WEB_PROTOTYPE_NONINTERACTIVE=1 and automatic off when stdin is not a
    TTY, so CI or tool execution can never hang on a prompt."""
    if os.environ.get("LIVE_WEB_PROTOTYPE_NONINTERACTIVE") == "1":
        return False
    try:
        return sys.stdin is not None and sys.stdin.isatty()
    except Exception:
        return False


INTERACTIVE = _interactive()
GATES_SHOWN = 0


async def human_gate(title: str, message: str) -> bool:
    """Pause for Enter in interactive mode. Returns True when the prompt was
    shown. Asynchronous: the read happens on an executor thread, so the broker
    event loop, the fixture, and the headed browser stay fully responsive
    while the user reads the prompt or interacts with the window.

    Enter is a pacing signal only. It is never recorded as confirmation of a
    human observation; observations stay unresolved in results.json.
    """
    global GATES_SHOWN
    if not INTERACTIVE:
        log(f"[gate] skipped (noninteractive): {title}")
        return False
    print("\n" + "=" * 74, flush=True)
    print(f"HUMAN GATE: {title}", flush=True)
    print(message, flush=True)
    print("-- press Enter to continue --", flush=True)
    loop = asyncio.get_running_loop()
    await loop.run_in_executor(None, sys.stdin.readline)
    GATES_SHOWN += 1
    print("=" * 74 + "\n", flush=True)
    return True


def observation(cid: str, at: str, claim: str, automation: str,
                must_confirm: str, prompt_shown: bool) -> dict:
    """A human observation stays unresolved by definition; no Enter, exit
    code, or automated check ever resolves it."""
    return {
        "id": cid,
        "at": at,
        "claim": claim,
        "automation_sees": automation,
        "human_must_confirm": must_confirm,
        "observation_status": "unresolved",
        "prompt_shown": prompt_shown,
    }


# --------------------------------------------------------------------------
# Local deterministic fixture
# --------------------------------------------------------------------------

LONG_TEXT = (
    "The fixture page renders deterministic prose for the rendered-reading "
    "check. Sentences repeat so the total length is exact and the truncation "
    "metadata can be verified byte for byte. "
) * 200  # ~ 36 KB of body text


class Fixture:
    """Minimal asyncio HTTP server on 127.0.0.1 with deterministic pages."""

    def __init__(self) -> None:
        self.requests: list[dict] = []
        self.server: asyncio.AbstractServer | None = None
        self.port: int = 0

    async def start(self) -> None:
        self.server = await asyncio.start_server(self._handle, "127.0.0.1", 0)
        self.port = self.server.sockets[0].getsockname()[1]
        log(f"[fixture] listening on http://127.0.0.1:{self.port}")

    @property
    def base(self) -> str:
        return f"http://127.0.0.1:{self.port}"

    async def _handle(self, reader: asyncio.StreamReader, writer) -> None:
        t_start = time.monotonic()
        try:
            data = await asyncio.wait_for(reader.read(65536), timeout=10)
            head = data.split(b"\r\n\r\n", 1)[0].decode("latin-1", "replace")
            lines = head.split("\r\n")
            path = lines[0].split(" ")[1] if lines and " " in lines[0] else "/"
            cookie = next(
                (l for l in lines[1:] if l.lower().startswith("cookie:")), ""
            )
            rec = {"path": brief(path, 200), "lw_auth_cookie": "lw_auth=" in cookie}
            self.requests.append(rec)
            body, ctype = await self._route(path)
            # Full handling interval incl. any /slow delay; lets callers prove
            # request overlap directly.
            rec["t_start"] = round(t_start, 4)
            rec["t_end"] = round(time.monotonic(), 4)
            payload = body.encode()
            writer.write(
                (
                    "HTTP/1.1 200 OK\r\n"
                    f"Content-Type: {ctype}; charset=utf-8\r\n"
                    f"Content-Length: {len(payload)}\r\n"
                    "Connection: close\r\n\r\n"
                ).encode() + payload
            )
            await writer.drain()
        except Exception as e:
            log(f"[fixture] request error: {brief(e, 120)}")
        finally:
            try:
                writer.close()
            except Exception:
                pass

    async def _route(self, path: str) -> tuple[str, str]:
        if path.startswith("/slow"):
            qs = path.split("?", 1)[1] if "?" in path else ""
            kv = dict(p.split("=", 1) for p in qs.split("&") if "=" in p)
            ms = int(kv.get("ms", "500"))
            tag = kv.get("tag", "t")
            # Async wait: must not block the event loop, or concurrent slow
            # requests would serialize at the fixture.
            await asyncio.sleep(ms / 1000.0)
            return (
                f"<html><head><title>slow-{tag}</title></head>"
                f"<body><h1>slow {tag}</h1><p>rendered after {ms} ms</p></body></html>"
            ), "text/html"
        if path == "/identity":
            return (
                "<html><head><title>identity-fixture</title></head><body>"
                "<h1>Identity fixture</h1>"
                '<pre id="id-data">collecting</pre><script>'
                "const f={userAgent:navigator.userAgent,platform:navigator.platform,"
                "oscpu:navigator.oscpu,hardwareConcurrency:navigator.hardwareConcurrency,"
                "languages:navigator.languages.join(','),"
                "timezone:Intl.DateTimeFormat().resolvedOptions().timeZone,"
                "screen:[screen.width,screen.height,screen.availWidth,screen.availHeight,"
                "screen.colorDepth].join('x'),devicePixelRatio:window.devicePixelRatio,"
                "innerSize:window.innerWidth+'x'+window.innerHeight};"
                "try{const gl=document.createElement('canvas').getContext('webgl');"
                "const d=gl.getExtension('WEBGL_debug_renderer_info');"
                "f.webglVendor=d?gl.getParameter(d.UNMASKED_VENDOR_WEBGL):null;"
                "f.webglRenderer=d?gl.getParameter(d.UNMASKED_RENDERER_WEBGL):null;}"
                "catch(e){f.webglRenderer='error'}"
                "try{const c=document.createElement('canvas');c.width=220;c.height=60;"
                "const g=c.getContext('2d');g.fillStyle='#f60';g.fillRect(0,0,110,30);"
                "g.fillStyle='#069';g.font='16px Arial';g.fillText('live-web-proto',4,20);"
                "f.canvasData=c.toDataURL();}catch(e){f.canvasData='error'}"
                "document.getElementById('id-data').textContent=JSON.stringify(f);"
                "</script></body></html>"
            ), "text/html"
        if path == "/longtext":
            return (
                "<html><head><title>long-text</title></head><body>"
                f"<h1>Bounded reading fixture</h1><p>{LONG_TEXT}</p></body></html>"
            ), "text/html"
        if path == "/popup-source":
            return (
                "<html><head><title>popup-source</title></head><body>"
                "<h1>Popup source</h1>"
                '<a id="popup-link" href="/popup-target" target="_blank">open popup</a>'
                "</body></html>"
            ), "text/html"
        if path == "/popup-target":
            return (
                "<html><head><title>popup-target</title></head><body>"
                "<h1>Popup target</h1><p>Owned by the opener's workspace.</p></body></html>"
            ), "text/html"
        if path == "/input":
            return (
                "<html><head><title>input-fixture</title></head><body>"
                "<h1>Input fixture</h1>"
                '<input id="f1"><input id="f2">'
                '<button id="b1" onclick="document.title=\'clicked\'">go</button>'
                "</body></html>"
            ), "text/html"
        if path == "/auth":
            return (
                "<html><head><title>auth-fixture</title></head><body>"
                "<h1>Auth sentinel</h1>"
                '<pre id="auth-state">none</pre><script>'
                "document.getElementById('auth-state').textContent=JSON.stringify({"
                "sentinel:localStorage.getItem('lw_sentinel'),cookie:document.cookie});"
                "</script></body></html>"
            ), "text/html"
        return (
            "<html><head><title>fixture-index</title></head><body><h1>Fixture index</h1>"
            "<ul><li><a href='/identity'>identity</a></li>"
            "<li><a href='/longtext'>longtext</a></li>"
            "<li><a href='/popup-source'>popup-source</a></li>"
            "<li><a href='/input'>input</a></li>"
            "<li><a href='/auth'>auth</a></li></ul></body></html>"
        ), "text/html"


# --------------------------------------------------------------------------
# Minimal broker
# --------------------------------------------------------------------------


class Workspace:
    def __init__(self, name: str) -> None:
        self.name = name
        self.queue: asyncio.Queue = asyncio.Queue()
        self.page = None
        self.popups: list[str] = []
        self.task: asyncio.Task | None = None


class Broker:
    """One broker-owned persistent Camoufox context with typed results."""

    def __init__(self, runtime: Path, fixture: Fixture) -> None:
        self.runtime = runtime
        self.fixture = fixture
        self.identity_dir = runtime / "identity"
        self.profile_dir = runtime / "profile"
        self.fullread_dir = runtime / "full-read"
        self.journal_path = runtime / "journal.jsonl"
        self.state = "not_running"  # not_running|starting|running|stopping|crashed|stopped
        self.epoch = 0
        self.seq = 0
        self.takeover_active = False
        self.release_event = asyncio.Event()
        self.release_event.set()
        self.input_lane = asyncio.Lock()
        self.page_lock = asyncio.Lock()
        self.lane_events: list[dict] = []
        self.results: list[dict] = []
        self.context = None
        self.pw = None
        self.workspaces: dict[str, Workspace] = {}
        self.page_ws: dict[int, str] = {}
        self.staged: dict | None = None
        self.browser_pid: int | None = None
        self.identity_reused = False
        self.launched_browser_version: str | None = None
        self.popup_waiters: list[asyncio.Future] = []
        self.last_popup: dict | None = None

    # ----- journal -----

    def journal(self, event: str, **fields) -> None:
        rec = {"ts": wall(), "event": event, **bound(fields)}
        self.runtime.mkdir(parents=True, exist_ok=True)
        with self.journal_path.open("a") as f:
            f.write(json.dumps(rec) + "\n")

    # ----- fingerprint identity persistence -----

    def load_identity(self) -> dict | None:
        p = self.identity_dir / "config.json"
        return json.loads(p.read_text()) if p.exists() else None

    def save_identity(self, config: dict) -> None:
        self.identity_dir.mkdir(parents=True, exist_ok=True)
        (self.identity_dir / "config.json").write_text(json.dumps(config))

    @staticmethod
    def decode_config(env: dict) -> dict:
        chunks = {
            int(k.rsplit("_", 1)[1]): v
            for k, v in env.items()
            if k.startswith("CAMOU_CONFIG_")
        }
        return json.loads("".join(chunks[i] for i in sorted(chunks)))

    # ----- lifecycle -----

    async def build_launch_options(self) -> dict:
        """Replay the persisted camoufox config on every launch after the
        first. camoufox fills only absent keys (merge_into/set_into), so the
        saved fingerprint config fully controls page-visible identity."""
        from camoufox import DefaultAddons
        from camoufox.utils import launch_options

        saved = self.load_identity()
        self.identity_reused = saved is not None
        kwargs = dict(
            os="macos",
            headless=False,
            i_know_what_im_doing=True,
            exclude_addons=[DefaultAddons.UBO],  # no addon-cache dependency
            user_data_dir=str(self.profile_dir),
        )
        # Pin the browser build when the multiversion cache exists; pair it
        # with playwright 1.60.0. Without the pinned cache, let camoufox
        # resolve (or fetch) the active channel version itself.
        pinned = (Path(os.environ.get("HOME", ""))
                  / "Library/Caches/camoufox/browsers/official/152.0.4-beta.29-620d3328")
        if pinned.exists():
            kwargs["browser"] = "official/beta.29"
        if saved is not None:
            kwargs["config"] = saved
        opts = await asyncio.to_thread(launch_options, **kwargs)
        config = self.decode_config(opts["env"])
        # record the exact browser build from the resolved executable path
        self.launched_browser_version = next(
            (part for part in opts["executable_path"].split(os.sep)
             if "beta.29" in part), None)
        if saved is None:
            self.save_identity(config)
            self.journal("identity_persisted",
                         user_agent=config.get("navigator.userAgent"))
        return opts

    async def start(self) -> dict:
        """The ONLY code path that launches the browser (user-invoked)."""
        if self.state in ("running", "starting"):
            return {"type": T_ERROR, "detail": {"error": "already running"}}
        self.state = "starting"
        t0 = now()
        try:
            from camoufox.async_api import AsyncNewBrowser

            if self.pw is None:
                from playwright.async_api import async_playwright

                self.pw = await async_playwright().start()
            opts = await self.build_launch_options()
            self.context = await AsyncNewBrowser(
                self.pw, from_options=opts, persistent_context=True
            )
            self.context.on("page", self._on_page)
            self.context.on("close", self._on_context_close)
            self.state = "running"
            self.epoch = 0
            self.takeover_active = False
            self.release_event.set()
            self.browser_pid = await asyncio.to_thread(self._find_browser_pid)
            ms = round((now() - t0) * 1000)
            self.journal("browser_launched", ms=ms, pid=self.browser_pid,
                         identity_reused=self.identity_reused)
            return {"type": T_OK, "detail": {
                "ms": ms, "pid": self.browser_pid,
                "identity_reused": self.identity_reused}}
        except Exception as e:
            self.state = "not_running"
            self.journal("browser_start_failed", error=brief(e, 200))
            return {"type": T_ERROR, "detail": {"error": brief(e, 300)}}

    def _find_browser_pid(self) -> int | None:
        out = subprocess.run(["ps", "-axo", "pid=,command="],
                             capture_output=True, text=True).stdout
        for line in out.splitlines():
            pid, _, cmd = line.strip().partition(" ")
            if pid.isdigit() and str(self.profile_dir) in cmd and "amoufox" in cmd:
                return int(pid)
        return None

    async def stop(self) -> dict:
        if self.state != "running" or self.context is None:
            return {"type": T_ERROR, "detail": {"error": f"state={self.state}"}}
        t0 = now()
        # Explicit stopping state: the context-close event fires during a
        # graceful close too, and must not journal crash_detected.
        self.state = "stopping"
        try:
            await self.context.close()
        finally:
            self.context = None
        self.state = "stopped"
        ms = round((now() - t0) * 1000)
        self.journal("browser_stopped_gracefully", ms=ms)
        return {"type": T_OK, "detail": {"ms": ms}}

    async def recover(self) -> dict:
        """Typed crash recovery: fresh context and workspace, same profile,
        identity config, sentinel storage, and journal. Live tabs are lost."""
        if self.state not in ("crashed", "stopped", "not_running"):
            return {"type": T_ERROR, "detail": {"error": f"state={self.state}"}}
        self.journal("recovery_started")
        res = await self.start()
        if res["type"] != T_OK:
            # A SIGKILLed Firefox leaves a stale profile lock; the broker owns
            # the dedicated profile, so clearing the lock is in-scope recovery.
            for name in ("lock", ".parentlock"):
                p = self.profile_dir / name
                try:
                    if p.is_symlink() or p.exists():
                        p.unlink()
                        self.journal("stale_profile_lock_cleared", name=name)
                except OSError:
                    pass
            res = await self.start()
        if res["type"] == T_OK:
            self.open_workspace("ws-recovered")
            self.journal("recovery_completed")
            return {"type": T_RECOVERED, "detail": res["detail"]}
        return res

    # ----- takeover -----

    def takeover(self) -> dict:
        if self.state != "running":
            return {"type": T_ERROR, "detail": {"error": "not running"}}
        self.takeover_active = True
        self.release_event = asyncio.Event()  # unset: parks everything
        self.journal("takeover_started", epoch=self.epoch)
        return {"type": T_OK, "detail": {"epoch": self.epoch, "parked": True}}

    def release(self) -> dict:
        old = self.epoch
        self.takeover_active = False
        self.epoch += 1
        self.release_event.set()
        self.journal("takeover_released",
                     epoch_before=old, epoch_after=self.epoch)
        return {"type": T_OK, "detail": {"epoch_before": old,
                                         "epoch_after": self.epoch}}

    # ----- pages / popups -----

    def _on_page(self, page) -> None:
        asyncio.ensure_future(self._adopt_popup(page))

    async def _adopt_popup(self, page) -> None:
        ws_name, url, opener_none = None, "unknown", True
        try:
            opener = await page.opener()  # async method in playwright async API
            opener_none = opener is None
            if opener is not None:
                ws_name = self.page_ws.get(id(opener))
            await page.wait_for_load_state()
            url = page.url
        except Exception as e:
            log(f"[broker] popup adopt error: {brief(e, 120)}")
        if ws_name is not None:
            ws = self.workspaces.get(ws_name)
            if ws is not None:
                ws.popups.append(brief(url, 120))
                self.page_ws[id(page)] = ws_name
        self.journal("popup_observed", opener_workspace=ws_name,
                     opener_none=opener_none, url=brief(url, 120))
        self.last_popup = {"workspace": ws_name, "url": brief(url, 120)}
        for fut in self.popup_waiters:
            if not fut.done():
                fut.set_result({"workspace": ws_name, "url": url})
        self.popup_waiters.clear()

    def _on_context_close(self, _ctx=None) -> None:
        if self.state == "running":
            self.state = "crashed"
            self.journal("crash_detected")

    def open_workspace(self, name: str) -> Workspace:
        ws = Workspace(name)
        self.workspaces[name] = ws
        ws.task = asyncio.ensure_future(self._worker(ws))
        self.journal("workspace_opened", workspace=name)
        return ws

    # ----- command acceptance / execution -----

    def submit(self, ws: Workspace, cmd: str, **args) -> dict:
        """Accept a command: seq number records acceptance order."""
        self.seq += 1
        pending = {
            "seq": self.seq,
            "cmd": cmd,
            "args": args,
            "accept_epoch": self.epoch,
            "accept_wall": wall(),
        }
        ws.queue.put_nowait(pending)
        return {"seq": pending["seq"], "ws": ws.name, "cmd": cmd,
                "epoch": pending["accept_epoch"]}

    async def _worker(self, ws: Workspace) -> None:
        while True:
            pending = await ws.queue.get()
            try:
                result = await self._execute(ws, pending)
            except Exception as e:
                result = {"type": T_ERROR, "detail": {"error": brief(e, 250)}}
            rec = {
                "ws": ws.name,
                "seq": pending["seq"],
                "cmd": pending["cmd"],
                "accept_epoch": pending["accept_epoch"],
                "exec_wall": wall(),
                **result,
            }
            self.results.append(rec)
            log(f"[result] ws={ws.name} seq={pending['seq']} cmd={pending['cmd']} "
                f"type={result['type']} {bound(result.get('detail', {}), 110)}")

    async def _execute(self, ws: Workspace, pending: dict) -> dict:
        if self.state != "running":
            return (
                {"type": T_CRASHED, "detail": {"state": self.state}}
                if self.state == "crashed"
                else {"type": T_NOT_RUNNING, "detail": {"state": self.state}}
            )
        if self.takeover_active:
            parked_at = wall()
            await self.release_event.wait()
            return await self._run_command(ws, pending, parked_at)
        return await self._run_command(ws, pending, None)

    async def _run_command(self, ws: Workspace, pending: dict, parked_at) -> dict:
        cmd = pending["cmd"]
        args = pending["args"]
        t0 = now()
        detail: dict = {"parked_during_takeover": parked_at is not None}
        try:
            if cmd in ("open", "click", "fill", "type", "prepare_click",
                       "execute_prepared"):
                # Stale-action gate: accepted under an older epoch -> dead.
                if pending["accept_epoch"] != self.epoch:
                    detail.update(accepted_epoch=pending["accept_epoch"],
                                  current_epoch=self.epoch, executed=False)
                    return {"type": T_STATE_CHANGED, "detail": detail}

            if cmd == "open":
                detail.update(await self._cmd_open(ws, args))
            elif cmd == "read":
                detail.update(await self._cmd_read(ws, pending, args))
            elif cmd == "snapshot":
                detail.update(await self._cmd_snapshot(ws, args))
            elif cmd == "get_identity":
                detail.update(await self._cmd_get_identity(ws))
            elif cmd == "get_title":
                detail["title"] = brief(await ws.page.title(), 100)
            elif cmd in ("click", "type", "fill"):
                detail.update(await self._cmd_input(ws, cmd, args))
            elif cmd == "prepare_click":
                self.staged = {"ws": ws.name, "selector": args["selector"],
                               "epoch": pending["accept_epoch"]}
                detail.update(staged=True, selector=args["selector"])
            elif cmd == "execute_prepared":
                if self.staged is None:
                    return {"type": T_ERROR, "detail": {"error": "nothing staged"}}
                detail.update(staged_epoch=self.staged["epoch"])
                if self.staged["epoch"] != self.epoch:
                    detail.update(executed=False, current_epoch=self.epoch)
                    self.staged = None
                    return {"type": T_STATE_CHANGED, "detail": detail}
                r = await self._cmd_input(ws, "click",
                                          {"selector": self.staged["selector"]})
                detail.update(executed=True, **r)
                self.staged = None
            else:
                return {"type": T_ERROR, "detail": {"error": f"unknown cmd {cmd}"}}
            detail["elapsed_ms"] = round((now() - t0) * 1000)
            return {"type": T_OK, "detail": detail}
        except Exception as e:
            name = type(e).__name__
            if "TargetClosed" in name or "closed" in str(e).lower():
                return {"type": T_CRASHED, "detail": {**detail,
                                                      "error": brief(e, 200)}}
            return {"type": T_ERROR, "detail": {**detail, "error": brief(e, 300)}}

    # ----- commands -----

    async def _cmd_open(self, ws: Workspace, args: dict) -> dict:
        url = self.fixture.base + args["url"]
        async with self.page_lock:  # serialize page creation only (camoufox#553)
            if ws.page is None:
                ws.page = await self.context.new_page()
                self.page_ws[id(ws.page)] = ws.name
        # Navigation stays outside the lock so independent workspaces can
        # load concurrently.
        await ws.page.goto(url, wait_until="load")
        return {"url": brief(ws.page.url, 120),
                "title": brief(await ws.page.title(), 100)}

    async def _cmd_read(self, ws: Workspace, pending: dict, args: dict) -> dict:
        limit = int(args.get("limit", BOUNDED_READ_DEFAULT))
        text = await ws.page.locator(args.get("selector", "body")).inner_text()
        total = len(text)
        self.fullread_dir.mkdir(parents=True, exist_ok=True)
        full_path = self.fullread_dir / f"{ws.name}-{pending['seq']}-full.txt"
        full_path.write_text(text)
        return {
            "returned_chars": min(total, limit),
            "total_chars": total,
            "truncated": total > limit,
            "limit": limit,
            "full_output_path": str(full_path.relative_to(self.runtime)),
            "full_output_bytes": full_path.stat().st_size,
        }

    async def _cmd_snapshot(self, ws: Workspace, args: dict) -> dict:
        snap = await ws.page.locator(args.get("selector", "body")).aria_snapshot()
        markers = await ws.page.evaluate(
            """() => {
                 const out = [];
                 document.querySelectorAll('*').forEach(el => {
                   for (const a of el.attributes) {
                     const n = a.name.toLowerCase();
                     if (n !== 'href' && /ref/.test(n)) out.push(a.name);
                   }
                 });
                 return out;
               }"""
        )
        return {"snapshot_len": len(snap), "snapshot_head": brief(snap, 120),
                "ref_like_attributes": markers}

    async def _cmd_get_identity(self, ws: Workspace) -> dict:
        data = await ws.page.evaluate(
            "() => JSON.parse(document.getElementById('id-data').textContent)"
        )
        raw = data.pop("canvasData", None)
        data.pop("parked_during_takeover", None)  # execution detail, not identity
        data["canvas_hash"] = (
            hashlib.sha256(raw.encode()).hexdigest()[:16]
            if isinstance(raw, str) and raw.startswith("data:")
            else str(raw)
        )
        return {k: data[k] for k in sorted(data)}

    async def _cmd_input(self, ws: Workspace, cmd: str, args: dict) -> dict:
        loc = ws.page.locator(args["selector"])
        async with self.input_lane:  # one non-interleaving global lane
            start = now()
            if cmd == "click":
                await loc.click()
            elif cmd == "fill":
                await loc.fill(args["value"])
            elif cmd == "type":
                await loc.press_sequentially(args["value"], delay=10)
            self.lane_events.append({
                "ws": ws.name, "op": cmd,
                "t_start": round(start, 4), "t_end": round(now(), 4),
            })
        return {"op": cmd, "selector": args["selector"]}


# --------------------------------------------------------------------------
# Check orchestration
# --------------------------------------------------------------------------


async def wait_popup(broker: Broker, timeout: float = 15.0) -> dict:
    fut: asyncio.Future = asyncio.get_running_loop().create_future()
    broker.popup_waiters.append(fut)
    try:
        return await asyncio.wait_for(fut, timeout)
    finally:
        if fut in broker.popup_waiters:
            broker.popup_waiters.remove(fut)


async def wait_result(broker: Broker, seq: int, extra_wait: float = 0.0) -> dict:
    t0 = now()
    while True:
        for r in broker.results:
            if r["seq"] == seq:
                if extra_wait:
                    await asyncio.sleep(extra_wait)
                return r
        if now() - t0 > CMD_TIMEOUT:
            raise TimeoutError(f"seq {seq} not completed within {CMD_TIMEOUT}s")
        await asyncio.sleep(0.02)


def check(cid, title, ok: bool, evidence: dict, error: str | None = None) -> dict:
    if ok:
        return {"id": cid, "title": title, "status": "pass", "evidence": evidence}
    return {"id": cid, "title": title, "status": "fail",
            "error": brief(error or "see evidence", 400), "evidence": evidence}


def _installed_browser_version(runtime: Path) -> str | None:
    import glob

    p = runtime / "fakehome/Library/Caches/camoufox/browsers/official/*/version.json"
    hits = glob.glob(str(p))
    if hits:
        v = json.loads(Path(hits[0]).read_text())
        return f"{v.get('version')}-{v.get('build')}"
    # fallback: ask camoufox only if a cache exists
    try:
        from camoufox.utils import installed_verstr

        return installed_verstr()
    except Exception:
        return None


def identity_fields(detail: dict) -> dict:
    """Drop broker execution metadata that is not page identity."""
    return {k: v for k, v in detail.items()
            if k not in ("parked_during_takeover", "elapsed_ms")}


def stable_fields(cap: dict) -> dict:
    keys = ("userAgent", "platform", "oscpu", "hardwareConcurrency", "languages",
            "timezone", "screen", "devicePixelRatio",
            "webglVendor", "webglRenderer")
    # innerSize excluded: window content size tracks window chrome state,
    # not the spoofed fingerprint; measured to vary across relaunches.
    return {k: cap[k] for k in keys if k in cap}


async def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--runtime", required=True)
    ap.add_argument("--results", required=True)
    ap.add_argument("--run-id", default=None)
    global RUN_ID
    ns = ap.parse_args()
    RUN_ID = ns.run_id or Path(ns.runtime).name
    runtime = Path(os.path.abspath(ns.runtime))
    runtime.mkdir(parents=True, exist_ok=True)

    fixture = Fixture()
    await fixture.start()
    broker = Broker(runtime, fixture)

    from importlib.metadata import version as pkg_version

    # Browser version is only knowable once a cache is resolved; the broker
    # records it at launch time instead of failing the run up front.
    versions = {
        "camoufox_python": pkg_version("camoufox"),
        "playwright": pkg_version("playwright"),
        "python": platform.python_version(),
        "camoufox_browser": None,
    }
    log(f"[run] versions: camoufox={pkg_version('camoufox')} playwright={pkg_version('playwright')}")
    checks: list[dict] = []
    human_observations: list[dict] = []
    identity: dict[str, dict] = {}
    canvas: dict[str, str] = {}
    sentinels: dict[str, dict] = {}

    wsA = broker.open_workspace("ws-a")
    wsB = broker.open_workspace("ws-b")

    # ---- C1: not-running before explicit user-invoked start ----------------
    log("== C1: pre-start commands return typed not-running; start is user-invoked ==")
    log("HUMAN OBSERVATION (C1): start launches the headed window now. Watch whether "
        "it takes keyboard/mouse focus once, and whether it is an ordinary Firefox "
        "window suitable for manual login.")
    try:
        pre = []
        for cmd, kwargs in (("open", {"url": "/"}),
                            ("snapshot", {"selector": "body"}),
                            ("read", {"selector": "body"})):
            ack = broker.submit(wsA, cmd, **kwargs)
            r = await wait_result(broker, ack["seq"])
            pre.append({"cmd": cmd, "type": r["type"]})
        await human_gate(
            "before first headed launch (C1)",
            "Stay focused on this terminal. Pressing Enter triggers the first "
            "headed browser launch. The moment the window appears, watch "
            "whether it takes keyboard/mouse focus (camoufox#739).",
        )
        start_res = await broker.start()
        ok = all(p["type"] == T_NOT_RUNNING for p in pre) and start_res["type"] == T_OK
        checks.append(check("C1", "not-running before start; user-invoked start launches",
                            ok, {"pre_start_results": pre,
                                 "start": start_res.get("detail", start_res)}))
        h1_shown = False
        if start_res["type"] == T_OK:
            h1_shown = await human_gate(
                "after first headed launch (C1): observe one-time focus",
                "The headed window is open and stays open. Observe whether it "
                "took keyboard/mouse focus exactly once at show time, not "
                "repeatedly. Press Enter to continue the automated checks; "
                "the window remains open.",
            )
        human_observations.append(observation(
            "H1-startup-focus", "C1",
            "one-time focus change when the headed window opens (camoufox#739)",
            f"launch completed in {start_res['detail'].get('ms')} ms",
            "the window appears and steals focus once, not repeatedly",
            h1_shown,
        ))
    except Exception as e:
        checks.append(check("C1", "not-running before start", False, {},
                            traceback.format_exc()[-350:]))
        if broker.state == "running":
            await broker.stop()

    # ---- C6a: identity capture #1 + set sentinel ----------------------------
    log("== C6a: identity capture on first launch; set auth sentinel ==")
    try:
        await wait_result(broker, broker.submit(wsA, "open", url="/identity")["seq"])
        r = await wait_result(broker, broker.submit(wsA, "get_identity")["seq"])
        identity["first_launch"] = identity_fields(r["detail"])
        canvas["first_launch"] = r["detail"].get("canvas_hash")
        await wait_result(broker, broker.submit(wsA, "open", url="/auth")["seq"])
        await wsA.page.evaluate(
            "() => { localStorage.setItem('lw_sentinel','sentinel-v1');"
            " document.cookie='lw_auth=1; path=/; max-age=86400'; }"
        )
        log("[c6a] sentinel set on fixture origin (localStorage + cookie)")
        checks.append(check("C6a", "identity capture on first launch; auth sentinel set",
                            True, {
                                "identity_fields_captured": sorted(r["detail"]),
                                "sentinel": "localStorage lw_sentinel + cookie lw_auth on fixture origin",
                            }))
    except Exception as e:
        checks.append(check("C6a", "identity capture / sentinel set", False, {},
                            traceback.format_exc()[-350:]))

    # ---- C2: ordering, concurrency, input lane ------------------------------
    log("== C2: acceptance order, independent workspaces, one input lane ==")
    try:
        accepted_a = [
            broker.submit(wsA, "open", url="/")["seq"],
            broker.submit(wsA, "read", selector="body")["seq"],
            broker.submit(wsA, "snapshot", selector="body")["seq"],
        ]
        t0 = now()
        slow_a = broker.submit(wsA, "open", url="/slow?ms=1800&tag=A")
        slow_b = broker.submit(wsB, "open", url="/slow?ms=1800&tag=B")
        ra = await wait_result(broker, slow_a["seq"])
        rb = await wait_result(broker, slow_b["seq"])
        wall_elapsed = now() - t0
        sum_parts = (ra["detail"]["elapsed_ms"] + rb["detail"]["elapsed_ms"]) / 1000

        await wait_result(broker, broker.submit(wsA, "open", url="/input")["seq"])
        await wait_result(broker, broker.submit(wsB, "open", url="/input")["seq"])
        tok_a = "alpha-" + str(os.getpid())
        tok_b = "beta-" + str(os.getpid())
        type_a = broker.submit(wsA, "type", selector="#f1", value=tok_a)
        type_b = broker.submit(wsB, "type", selector="#f2", value=tok_b)
        res_a = await wait_result(broker, type_a["seq"])
        res_b = await wait_result(broker, type_b["seq"])
        va = await wsA.page.locator("#f1").input_value()
        vb = await wsB.page.locator("#f2").input_value()

        lane = sorted(broker.lane_events, key=lambda e: e["t_start"])
        non_overlap = all(
            lane[i]["t_end"] <= lane[i + 1]["t_start"] + 1e-6
            for i in range(len(lane) - 1)
        )
        # Acceptance order: use the broker's actual result insertion order
        # (results append at execution completion). No sorting allowed into
        # the pass: every accepted ws-a command must appear exactly once, in
        # accepted sequence, and all must be T_OK.
        accepted_set = set(accepted_a)
        executed_in_order = [
            {"seq": r["seq"], "type": r["type"]}
            for r in broker.results
            if r["seq"] in accepted_set
        ]
        accepted_order_ok = (
            [r["seq"] for r in executed_in_order] == accepted_a
            and all(r["type"] == T_OK for r in executed_in_order)
        )
        values_ok = (va == tok_a and vb == tok_b
                     and res_a["type"] == T_OK and res_b["type"] == T_OK)

        # Concurrency: direct overlap of the two /slow fixture handling
        # intervals, plus a conservative wall bound. Serialized slow opens
        # need at least 2 * delay; a concurrent run finishes in about one
        # delay plus page overhead, so 2 * delay is a safe ceiling.
        slow_ms = 1800
        slow_reqs = sorted(
            (r for r in fixture.requests if r["path"].startswith("/slow")),
            key=lambda r: r["t_start"],
        )
        if len(slow_reqs) >= 2:
            first, second = slow_reqs[0], slow_reqs[1]
            overlap_s = round(
                min(first["t_end"], second["t_end"])
                - max(first["t_start"], second["t_start"]), 3)
        else:
            overlap_s = 0.0
        wall_bound_s = 2 * slow_ms / 1000
        concurrent = overlap_s > 0 and wall_elapsed < wall_bound_s
        evidence = {
            "acceptance_order_preserved": accepted_order_ok,
            "executed_order_ws_a": executed_in_order,
            "slow_request_intervals": [
                {"path": r["path"], "t_start": r["t_start"], "t_end": r["t_end"]}
                for r in slow_reqs
            ],
            "slow_overlap_seconds": overlap_s,
            "slow_overlap_direct": overlap_s > 0,
            "slow_nav_wall_seconds": round(wall_elapsed, 2),
            "slow_nav_wall_bound_seconds": round(wall_bound_s, 2),
            "slow_nav_sum_of_parts_seconds": round(sum_parts, 2),
            "concurrent_progress": concurrent,
            "lane_events": lane,
            "lane_non_overlapping": non_overlap,
            "typed_values_correct": values_ok,
        }
        ok = accepted_order_ok and non_overlap and concurrent and values_ok
        checks.append(check("C2", "acceptance order, independent workspaces, one input lane",
                            ok, evidence))
    except Exception as e:
        checks.append(check("C2", "ordering/concurrency/lane", False, {},
                            traceback.format_exc()[-350:]))

    # ---- C3: popup attribution ----------------------------------------------
    log("== C3: popup with owned opener is attributed to that workspace ==")
    try:
        await wait_result(broker, broker.submit(wsA, "open", url="/popup-source")["seq"])
        click_ack = broker.submit(wsA, "click", selector="#popup-link")
        popup = await wait_popup(broker)
        await wait_result(broker, click_ack["seq"])
        adopted = popup["workspace"] == "ws-a"
        recorded = broker.workspaces["ws-a"].popups
        ok = adopted and "/popup-target" in popup["url"]
        checks.append(check("C3", "popup attributed to opener's workspace", ok,
                            {"popup": popup, "ws_popups": recorded}))
    except Exception as e:
        checks.append(check("C3", "popup attribution", False, {},
                            traceback.format_exc()[-350:]))

    # ---- C4: takeover parks; release bumps epoch; stale actions rejected ----
    log("== C4: takeover epoch and stale-action rejection ==")
    try:
        await wait_result(broker, broker.submit(wsB, "open", url="/input")["seq"])
        take = broker.takeover()
        stale_click = broker.submit(wsB, "click", selector="#b1")  # epoch 0
        obs = broker.submit(wsB, "read", selector="body")  # parked, completes later
        obs_submit_wall = wall()
        # release after a beat so parking actually holds the commands
        await asyncio.sleep(1.0)
        rel = broker.release()  # epoch 0 -> 1
        rel_wall = wall()
        stale = await wait_result(broker, stale_click["seq"])
        obs_r = await wait_result(broker, obs["seq"])
        title_before = await wsB.page.title()
        fresh = await wait_result(
            broker, broker.submit(wsB, "click", selector="#b1")["seq"])
        title_after = await wsB.page.title()
        # prepared-action variant: stage under epoch 1, then release another
        # takeover cycle so the staged action becomes stale (epoch 2)
        prep = broker.submit(wsB, "prepare_click", selector="#b1")  # epoch 1
        prep_res = await wait_result(broker, prep["seq"])
        broker.takeover()
        rel2 = broker.release()  # epoch 1 -> 2
        exec_pre = await wait_result(
            broker, broker.submit(wsB, "execute_prepared")["seq"])
        parked_ok = obs_r["type"] == T_OK and (
            # parked: submitted during takeover, executed only after release
            obs_r["exec_wall"] > rel_wall
        )
        evidence = {
            "takeover": take["detail"],
            "release": rel["detail"],
            "release2": rel2["detail"],
            "parked_observation_completed_after_release": parked_ok,
            "observation": {"submitted_wall": obs_submit_wall,
                            "executed_wall": obs_r["exec_wall"]},
            "stale_accepted_click": {"type": stale["type"],
                                     "executed": stale["detail"].get("executed")},
            "stale_prepared": {"type": exec_pre["type"],
                               "staged_epoch": exec_pre["detail"].get("staged_epoch"),
                               "current_epoch": exec_pre["detail"].get("current_epoch"),
                               "executed": exec_pre["detail"].get("executed")},
            "fresh_click_after_release": fresh["type"],
            "title_before_fresh_click": title_before,
            "title_after_fresh_click": title_after,
        }
        ok = (
            rel["detail"]["epoch_after"] == 1
            and stale["type"] == T_STATE_CHANGED
            and stale["detail"].get("executed") is False
            and prep_res["type"] == T_OK
            and exec_pre["type"] == T_STATE_CHANGED
            and exec_pre["detail"].get("executed") is False
            and evidence["parked_observation_completed_after_release"]
            and fresh["type"] == T_OK
            and title_after == "clicked"
        )
        checks.append(check("C4", "takeover parks; release bumps epoch; stale rejected",
                            ok, evidence))
    except Exception as e:
        checks.append(check("C4", "takeover/epoch/stale", False, {},
                            traceback.format_exc()[-350:]))

    # ---- C5: snapshot without DOM markers; bounded read ---------------------
    log("== C5: accessibility snapshot + bounded rendered reading ==")
    try:
        await wait_result(broker, broker.submit(wsA, "open", url="/longtext")["seq"])
        snap = await wait_result(broker,
                                 broker.submit(wsA, "snapshot", selector="body")["seq"])
        rd = await wait_result(broker, broker.submit(wsA, "read", selector="body")["seq"])
        marker_free = snap["type"] == T_OK and snap["detail"]["ref_like_attributes"] == []
        bounded_ok = (
            rd["type"] == T_OK
            and rd["detail"]["truncated"] is True
            and rd["detail"]["returned_chars"] == BOUNDED_READ_DEFAULT
            and rd["detail"]["full_output_bytes"] == rd["detail"]["total_chars"]
        )
        ok = marker_free and bounded_ok and snap["detail"]["snapshot_len"] > 0
        checks.append(check("C5", "aria snapshot without DOM markers; bounded read with metadata",
                            ok, {"snapshot": snap["detail"], "bounded_read": rd["detail"]}))
    except Exception as e:
        checks.append(check("C5", "snapshot/bounded read", False, {},
                            traceback.format_exc()[-350:]))

    # ---- C6b: clean restart reuses fingerprint config; sentinel survives ----
    log("== C6b: clean restart (graceful stop + start) ==")
    try:
        await human_gate(
            "before clean-restart relaunch (C6b)",
            "Stay focused on this terminal. Pressing Enter gracefully closes "
            "the current window and immediately relaunches the headed browser "
            "from the same profile. Watch whether the new window takes "
            "keyboard/mouse focus.",
        )
        stop = await broker.stop()
        start = await broker.start()
        h2_shown = False
        if start["type"] == T_OK:
            h2_shown = await human_gate(
                "after clean-restart launch (C6b): observe focus, then interact manually",
                "The reopened headed window is up and stays open. First note "
                "whether it took focus once at show time. Then interact with "
                "the page manually (click, scroll, or type) to confirm it "
                "behaves as an ordinary Firefox window suitable for manual "
                "login. Press Enter only after you have interacted with the "
                "page; automation resumes on this same window.",
            )
        wsc = broker.open_workspace("ws-clean")
        await wait_result(broker, broker.submit(wsc, "open", url="/identity")["seq"])
        r = await wait_result(broker, broker.submit(wsc, "get_identity")["seq"])
        identity["clean_restart"] = identity_fields(r["detail"])
        canvas["clean_restart"] = r["detail"].get("canvas_hash")
        await wait_result(broker, broker.submit(wsc, "open", url="/auth")["seq"])
        sent = await wsc.page.evaluate(
            "() => JSON.parse(document.getElementById('auth-state').textContent)")
        sentinels["clean_restart"] = {
            "sentinel_ok": sent.get("sentinel") == "sentinel-v1",
            "cookie_ok": "lw_auth=1" in (sent.get("cookie") or ""),
        }
        stable1 = stable_fields(identity["first_launch"])
        stable2 = stable_fields(identity["clean_restart"])
        ok = (
            stable1 == stable2
            and start["detail"]["identity_reused"] is True
            and sentinels["clean_restart"]["sentinel_ok"]
            and sentinels["clean_restart"]["cookie_ok"]
        )
        checks.append(check("C6b", "clean restart: identity stable, sentinel survives",
                            ok, {"identity_reused_from_file": start["detail"].get("identity_reused"),
                                 "identity_equal": stable1 == stable2,
                                 "sentinel": sentinels["clean_restart"]}))
        human_observations.append(observation(
            "H2-manual-window", "C6b",
            "the reopened headed window is an ordinary Firefox window",
            "second headed launch; profile and storage retained",
            "manual interaction (e.g. a manual login) is feasible",
            h2_shown,
        ))
    except Exception as e:
        checks.append(check("C6b", "clean restart", False, {},
                            traceback.format_exc()[-350:]))

    # ---- C7: forced crash -> typed recovery -> preservation ------------------
    log("== C7: forced browser crash, typed recovery, preservation ==")
    try:
        pid = broker.browser_pid
        os.kill(pid, signal.SIGKILL)
        broker.journal("crash_forced", pid=pid)
        t0 = now()
        while broker.state != "crashed" and now() - t0 < CRASH_WAIT:
            await asyncio.sleep(0.1)
        state_after = broker.state
        post = await wait_result(broker, broker.submit(wsA, "open", url="/")["seq"])
        await human_gate(
            "before crash-recovery relaunch (C7)",
            "Stay focused on this terminal. The browser process was killed. "
            "Pressing Enter triggers the recovery relaunch from the same "
            "profile. Watch whether the new window takes keyboard/mouse "
            "focus.",
        )
        rec = await broker.recover()
        h3_shown = False
        if rec["type"] == T_RECOVERED:
            h3_shown = await human_gate(
                "after crash-recovery launch (C7): observe one-time focus",
                "The recovered headed window is open and stays open. Observe "
                "whether it took keyboard/mouse focus once at show time. "
                "Live tabs from before the crash are gone by design; the "
                "profile persists. Press Enter to continue the automated "
                "checks.",
            )
        wsr = broker.workspaces["ws-recovered"]
        await wait_result(broker, broker.submit(wsr, "open", url="/identity")["seq"])
        r = await wait_result(broker, broker.submit(wsr, "get_identity")["seq"])
        identity["crash_restart"] = identity_fields(r["detail"])
        canvas["crash_restart"] = r["detail"].get("canvas_hash")
        await wait_result(broker, broker.submit(wsr, "open", url="/auth")["seq"])
        sent = await wsr.page.evaluate(
            "() => JSON.parse(document.getElementById('auth-state').textContent)")
        sentinels["crash_restart"] = {
            "sentinel_ok": sent.get("sentinel") == "sentinel-v1",
            "cookie_ok": "lw_auth=1" in (sent.get("cookie") or ""),
        }
        server_saw_cookie = any(
            req["path"].startswith("/auth") and req["lw_auth_cookie"]
            for req in fixture.requests
        )
        journal_events = [
            json.loads(line)["event"]
            for line in broker.journal_path.read_text().splitlines()
        ]
        profile_ok = broker.profile_dir.exists() and any(broker.profile_dir.iterdir())
        stable1 = stable_fields(identity["first_launch"])
        stable3 = stable_fields(identity["crash_restart"])
        evidence = {
            "forced_pid": pid,
            "state_after_kill": state_after,
            "typed_result_under_crash": {"type": post["type"]},
            "recovery_result": rec["type"],
            "profile_dir_preserved": profile_ok,
            "identity_equal": stable1 == stable3,
            "sentinel": sentinels["crash_restart"],
            "fixture_saw_auth_cookie": server_saw_cookie,
            "journal_events": journal_events,
        }
        ok = (
            state_after == "crashed"
            and post["type"] in (T_CRASHED, T_NOT_RUNNING)
            and rec["type"] == T_RECOVERED
            and profile_ok
            and stable1 == stable3
            and sentinels["crash_restart"]["sentinel_ok"]
            and server_saw_cookie
        )
        checks.append(check("C7", "forced crash yields typed recovery; state preserved",
                            ok, evidence))
        human_observations.append(observation(
            "H3-recovery-focus", "C7",
            "one-time focus change on the crash-recovery relaunch",
            f"recovery relaunch completed with typed result {rec['type']}",
            "the recovered window takes focus once; live tabs are lost, the profile persists",
            h3_shown,
        ))
    except Exception as e:
        checks.append(check("C7", "crash recovery", False, {},
                            traceback.format_exc()[-350:]))

    # ---- teardown ----
    try:
        if broker.state == "running":
            await broker.stop()
    except Exception:
        pass

    constraints = [
        "Official Camoufox has no first-party agent CLI: snapshot, rendered reading, workspace, and takeover behavior must be built on pinned Playwright over Juggler (measured pair here: camoufox 0.5.5 / playwright 1.60.0 / browser 152.0.4-beta.29).",
        "Stable identity requires persisting the generated camoufox config dict beside the profile: without it camoufox regenerates fingerprint, seeds, font and voice subsets, and window size on every launch. The fill-if-absent merge means a replayed config fully controls page-visible identity.",
        "Canvas hash varies across launches even with the config pinned: beta.29 uses Firefox-native canvas randomization and ignores canvas:seed (daijro/camoufox#442). Canvas variation is diagnostic only.",
        "Headed launch on macOS takes keyboard/mouse focus one time at window show (daijro/camoufox#739): a one-time UX cost for the user; requires human confirmation on this host.",
        "A persistent context cannot be served over Playwright launchServer; only one in-process broker can own the shared authenticated profile (camoufox docs, daijro/camoufox#161/#253).",
        "Popup attribution relies on Playwright page.opener; popups without a discoverable opener would remain unattributed and fall under manual-tab rules.",
        "A crash loses live tabs by design; recovery relaunches a fresh context from the same profile, identity config, sentinel storage, and journal.",
        "Context/page creation is serialized in the broker because parallel creation can deadlock Juggler (daijro/camoufox#553).",
    ]

    results = {
        "run_id": RUN_ID,
        "completed_at": wall(),
        "host": {"os": f"macOS {platform.mac_ver()[0]}", "arch": platform.machine()},
        "versions": {
            **versions,
            # exact browser build recorded at launch from the resolved path
            "camoufox_browser": (
                broker.launched_browser_version
                or versions["camoufox_browser"]
                or _installed_browser_version(runtime)
            ),
        },
        "checks": checks,
        "human_evaluation": {
            "mode": "interactive" if INTERACTIVE else "noninteractive",
            "gates_shown": GATES_SHOWN,
            "escape_hatch": "LIVE_WEB_PROTOTYPE_NONINTERACTIVE=1 disables gates; "
                           "gates are also disabled when stdin is not a TTY",
            "note": "Enter gates pace the run only; human observations remain unresolved",
        },
        "human_observations": human_observations,
        "identity_captures": identity,
        "canvas_hashes": {
            "note": "diagnostic only; expected to vary across launches (camoufox#442)",
            "per_launch": canvas,
        },
        "constraints": constraints,
    }
    Path(ns.results).write_text(json.dumps(results, indent=1))
    statuses = [(c["id"], c["status"]) for c in checks]
    log(f"[done] checks: {statuses}")
    if any(s != "pass" for _, s in statuses):
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
