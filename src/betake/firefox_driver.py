from __future__ import annotations

import asyncio
import configparser
import contextlib
import dataclasses
import hashlib
import importlib.resources
import io
import itertools
import json
import os
import re
import socket
import time
import zipfile
from collections.abc import Awaitable, Callable, Iterator, Mapping
from dataclasses import dataclass, field
from enum import StrEnum
from pathlib import Path
from typing import Final, Protocol, cast

from .browser_processes import BrowserProcesses, ShutdownPolicy
from .deadlines import engine_timeout_ms
from .downloads import DOWNLOAD_MAX_BYTES
from .driver import (
    BrowserMode,
    DocumentChangedHandler,
    DriverPageOpened,
    DriverTab,
    HistoryDirection,
    LaunchConfiguration,
    LoadState,
    NavigationHandler,
    PageClosedHandler,
    PageOpenedHandler,
    invalid_target,
)
from .firefox_addons import (
    ADDONS_EXPERIMENT_FILES,
    addon_policy_arguments,
    enabled_addons,
    install_addons,
)
from .firefox_channel import (
    CHANNEL_ENV,
    ChannelListener,
    FirefoxChannel,
)
from .firefox_data import (
    DATA_EVENTS,
    DATA_EXPERIMENT_FILES,
    FirefoxPageData,
    FirefoxResponseTap,
    data_watch_request,
)
from .firefox_dialogs import (
    DIALOG_CLOSED_EVENT,
    DIALOG_EXPERIMENT_FILES,
    DIALOG_OPENED_EVENT,
    FirefoxDialogs,
)
from .firefox_downloads import (
    DOWNLOAD_EXPERIMENT_FILES,
    DOWNLOAD_FINISHED_EVENT,
    DOWNLOAD_LIMIT_COMMAND,
    DOWNLOAD_STARTED_EVENT,
    FirefoxDownloads,
)
from .firefox_handoff import (
    FIELD_EXPERIMENT_FILES,
    FRAME_CAPTURE_GATE,
    STREAM_EXPERIMENT_FILES,
    FirefoxHandoffOperations,
    StreamState,
    carries_gate,
    stream_source,
)
from .firefox_identity import (
    DISPLAY_EARLY_FRAMES,
    EARLY_FRAMES_GATE,
    firefox_presentation,
)
from .firefox_input import DOUBLE_CLICK_SECONDS, InputState
from .firefox_install import (
    FirefoxPlatform,
    app_copy,
    firefox_platform,
    launch_install,
    policies_document,
    prepare_launch_install,
)
from .firefox_page import PAGE_EXPERIMENT_FILES
from .firefox_signals import (
    PAGE_LOAD_EVENT,
    SIGNAL_EXPERIMENT_FILES,
    FirefoxPageLoads,
    FirefoxPageSignals,
)
from .firefox_unsupported import UnsupportedPageOperations
from .firefox_uploads import UPLOAD_EXPERIMENT_FILES, FirefoxUploads
from .held_dialogs import HeldDialogs
from .launch_failures import LaunchCheckError, LaunchFailureCause
from .machine_identity import Graphics, MachineIdentity, MachineIdentityError
from .page_activity import PageActivityTracker
from .profile_lock import ProfileLock
from .protected_fs import ensure_private_directory
from .protocol import ProtocolError
from .protocol.errors import (
    BROWSER_CRASHED,
    BROWSER_STATE_CHANGED,
    PROFILE_IN_USE,
)
from .ublock_policy import installed_addons, ublock_policy_arguments

EXTENSION_ID: Final = "driver@betake.invalid"
FORMER_EXTENSION_IDS: Final = ("driver@live-web.invalid",)
EXPERIMENT_PACKAGE: Final = "betake.firefox_experiment"
EXPERIMENT_FILES: Final = (
    "manifest.json",
    "schema.json",
    "parent.js",
    "background.js",
    *PAGE_EXPERIMENT_FILES,
    *SIGNAL_EXPERIMENT_FILES,
    *ADDONS_EXPERIMENT_FILES,
    "jars_schema.json",
    "jars_parent.js",
    *DIALOG_EXPERIMENT_FILES,
    *UPLOAD_EXPERIMENT_FILES,
    *DOWNLOAD_EXPERIMENT_FILES,
    "pickers_schema.json",
    "pickers_parent.js",
    "outside_schema.json",
    "outside_parent.js",
    *DATA_EXPERIMENT_FILES,
    *STREAM_EXPERIMENT_FILES,
    *FIELD_EXPERIMENT_FILES,
    "input.js",
    "clickable.js",
    "input_content.js",
)
PLATFORM: Final = firefox_platform()
EXECUTABLE_IN_APP: Final = PLATFORM.executable
APPLICATION_INI: Final = "application.ini"
PATCH_MANIFEST: Final = "betake-patches.json"
APPLICATION_INI_IN_APP: Final = PLATFORM.resources / APPLICATION_INI
PATCH_MANIFEST_IN_APP: Final = PLATFORM.resources / PATCH_MANIFEST
PATCH_MANIFEST_FORMAT: Final = 1
TERMS_OF_USE_VERSION: Final = 4
BROWSER_MODE: Final = BrowserMode.HEADLESS
LAUNCH_TIMEOUT_SECONDS: Final = 90.0
HANDSHAKE_TIMEOUT_SECONDS: Final = 10.0
REFUSAL_POLL_SECONDS: Final = 0.1
REQUEST_TIMEOUT_SECONDS: Final = 30.0
WEBGL_RENDERER_COMMAND: Final = "webgl_renderer"
STRIPPED_ENVIRONMENT_PREFIXES: Final = ("MOZ_", "XRE_")
HOME_DIRECTORIES: Final = ("tmp", "Documents", "Downloads")
ADDONS_IN_HOME: Final = "addons"
PATCH_GATE_PREFIX: Final = "MOZ_HEADLESS_"
NONLOCAL_CONNECTIONS_ENV: Final = "MOZ_DISABLE_NONLOCAL_CONNECTIONS"
SERIAL_BLOCKED_GATE: Final = "MOZ_HEADLESS_SERIAL_BLOCKED"
PATCH_GATES: Final[Mapping[str, str]] = {
    "MOZ_HEADLESS_MOUSE_BUTTONS": "1",
    "MOZ_HEADLESS_DRAG": "1",
    "MOZ_HEADLESS_REFRESH_RATE": "60",
    EARLY_FRAMES_GATE: DISPLAY_EARLY_FRAMES.gate,
    "MOZ_HEADLESS_CLICK_COUNT": str(round(DOUBLE_CLICK_SECONDS * 1000)),
    FRAME_CAPTURE_GATE: "1",
    SERIAL_BLOCKED_GATE: "1",
}
TAB_OPENED_EVENT: Final = "tab_opened"
TAB_NAVIGATED_EVENT: Final = "tab_navigated"
TAB_CLOSED_EVENT: Final = "tab_closed"
FILE_CHOOSER_OPENED_EVENT: Final = "file_chooser_opened"
EXTERNAL_APP_REQUESTED_EVENT: Final = "external_app_requested"
PRINT_REQUESTED_EVENT: Final = "print_requested"
URL_SCHEME: Final = re.compile(r"[a-z][a-z0-9+.-]{0,31}")
GPU_PROCESS_PREF: Final = "layers.gpu-process.allow-headless"
STARTUP_SCAN_SCOPES_PREF: Final = "extensions.startupScanScopes"
PROFILE_ADDON_SCOPE: Final = 1

DRIVER_PREFS: Final[Mapping[str, object]] = {
    "xpinstall.signatures.required": False,
    "extensions.experiments.enabled": True,
    "extensions.autoDisableScopes": 0,
    STARTUP_SCAN_SCOPES_PREF: PROFILE_ADDON_SCOPE,
    "termsofuse.acceptedVersion": TERMS_OF_USE_VERSION,
    "termsofuse.bypassNotification": True,
    "browser.shell.checkDefaultBrowser": False,
    "browser.startup.homepage_override.mstone": "ignore",
    "startup.homepage_welcome_url": "",
    "startup.homepage_welcome_url.additional": "",
    "browser.aboutwelcome.enabled": False,
    "browser.startup.page": 0,
    "browser.sessionstore.resume_from_crash": False,
    "browser.tabs.warnOnClose": False,
    "browser.warnOnQuit": False,
    "toolkit.startup.max_resumed_crashes": -1,
    "datareporting.policy.dataSubmissionEnabled": False,
    "datareporting.healthreport.uploadEnabled": False,
    "app.shield.optoutstudies.enabled": False,
    "app.normandy.enabled": False,
    "signon.rememberSignons": False,
    "signon.autofillForms": False,
    "browser.formfill.enable": False,
    "extensions.formautofill.addresses.enabled": False,
    "extensions.formautofill.creditCards.enabled": False,
    "widget.macos.native-context-menus": False,
    "browser.download.alwaysOpenPanel": False,
    "browser.download.force_save_internally_handled_attachments": True,
    "print.always_print_silent": False,
    "print.prefer_system_dialog": False,
    "browser.toolbars.bookmarks.visibility": "never",
    "media.eme.enabled": False,
    GPU_PROCESS_PREF: True,
}
POLICY_ARGUMENTS: Final = (
    "-DisableAppUpdate",
    "true",
    f"-ExtensionSettings__{EXTENSION_ID}__updates_disabled",
    "true",
)
SERIAL_POLICY_ARGUMENTS: Final = (
    "-DefaultSerialGuardSetting",
    "<integer>3</integer>",
)
AUTHENTICATION_BROKER_REFRESHED_ARGUMENTS: Final = (
    "-ASWebAuthSessionBrokerRefreshed",
    "true",
)


class FirefoxBuild(StrEnum):
    PATCHED = "patched"
    SIGNED = "signed"


@dataclass(frozen=True)
class FirefoxRelease:
    version: str
    build_id: str


def find_app(browser_dir: Path, platform: FirefoxPlatform = PLATFORM) -> Path:
    if (browser_dir / platform.executable).is_file():
        return browser_dir
    apps = sorted(
        candidate
        for candidate in browser_dir.glob(platform.pattern)
        if (candidate / platform.executable).is_file()
    )
    if len(apps) != 1:
        raise ProtocolError(
            BROWSER_CRASHED, f"expected one Firefox app in {browser_dir}"
        )
    return apps[0]


def executable_path(browser_dir: Path, platform: FirefoxPlatform = PLATFORM) -> str:
    return str(find_app(browser_dir, platform) / platform.executable)


def read_release(app: Path, platform: FirefoxPlatform = PLATFORM) -> FirefoxRelease:
    parser = configparser.ConfigParser(interpolation=None)
    try:
        ini = app / platform.resources / APPLICATION_INI
        parser.read_string(ini.read_text(encoding="utf-8"))
        return FirefoxRelease(parser["App"]["Version"], parser["App"]["BuildID"])
    except (OSError, UnicodeError, KeyError, configparser.Error) as error:
        raise ProtocolError(
            BROWSER_CRASHED, f"the Firefox release at {app} cannot be read"
        ) from error


@dataclass(frozen=True)
class FirefoxDriverConfig:
    profile_dir: Path
    browser_dir: Path
    build: FirefoxBuild
    release: FirefoxRelease
    profile_authority_path: Path
    home_dir: Path | None = None
    app_copy_home: Path | None = None
    extra_prefs: Mapping[str, object] = field(default_factory=dict)
    launch_timeout: float = LAUNCH_TIMEOUT_SECONDS
    shutdown_policy: ShutdownPolicy = field(default_factory=ShutdownPolicy)
    channel_parent: Path | None = None
    patch_gates: Mapping[str, str] = field(default_factory=lambda: dict(PATCH_GATES))
    refuse_nonlocal_connections: bool = False
    addon_paths: tuple[Path, ...] = ()
    disable_addons: bool = False
    phishing_list: Path | None = None
    browser_output: Path | None = None
    machine_identity: MachineIdentity | None = None
    platform: FirefoxPlatform = PLATFORM

    def __post_init__(self) -> None:
        for name in self.patch_gates:
            if not name.startswith(PATCH_GATE_PREFIX):
                raise ValueError(f"{name} is not a {PATCH_GATE_PREFIX}* patch gate")
        if self.machine_identity is not None and self.build is not FirefoxBuild.PATCHED:
            raise ValueError("only the patched build presents a machine identity")

    @property
    def app(self) -> Path:
        return find_app(self.browser_dir, self.platform)

    @property
    def addons(self) -> dict[str, Path]:
        return enabled_addons(self.addon_paths, disabled=self.disable_addons)

    @property
    def browser_home(self) -> Path:
        if self.home_dir is not None:
            return self.home_dir
        return self.profile_dir.with_name(f"{self.profile_dir.name}-home")

    @property
    def executable(self) -> Path:
        return launch_install(self.browser_home) / self.platform.executable


class MachineSource(Protocol):
    def current(self) -> MachineIdentity: ...

    def observe_graphics(self, graphics: Graphics | None) -> None: ...


def reported_graphics(report: object) -> Graphics | None:
    if not isinstance(report, dict):
        return None
    found = cast("dict[str, object]", report)
    vendor, renderer = found.get("vendor"), found.get("renderer")
    if not isinstance(vendor, str) or not isinstance(renderer, str):
        return None
    try:
        return Graphics(vendor, renderer)
    except MachineIdentityError:
        return None


@dataclass(frozen=True)
class FirefoxLaunch:
    arguments: tuple[str, ...]
    environment: Mapping[str, str] = field(repr=False)
    prefs: Mapping[str, object]
    web_serial: bool = False
    policies: Mapping[str, object] = field(default_factory=dict)


def pref_line(name: str, value: object) -> str:
    return f"user_pref({json.dumps(name)}, {json.dumps(value)});"


def launch_prefs(config: FirefoxDriverConfig) -> dict[str, object]:
    identity = config.machine_identity
    return {
        **DRIVER_PREFS,
        "termsofuse.acceptedDate": str(int(time.time() * 1000)),
        **config.extra_prefs,
        **(
            {}
            if identity is None
            else firefox_presentation(identity, config.platform.frame_rate_pref).prefs
        ),
    }


def launch_environment(
    config: FirefoxDriverConfig,
    channel: Path,
    environ: Mapping[str, str] = os.environ,
) -> dict[str, str]:
    home = config.browser_home
    environment = {
        name: value
        for name, value in environ.items()
        if not name.startswith(STRIPPED_ENVIRONMENT_PREFIXES) and name != CHANNEL_ENV
    }
    environment.update(
        {
            "HOME": str(home),
            "CFFIXED_USER_HOME": str(home),
            "TMPDIR": str(home / "tmp"),
            "MOZ_CRASHREPORTER_DISABLE": "1",
            "MOZ_DISABLE_SAFE_MODE_KEY": "1",
            CHANNEL_ENV: str(channel),
        }
    )
    if config.build is FirefoxBuild.PATCHED:
        environment.update(config.patch_gates)
    if config.machine_identity is not None:
        presentation = firefox_presentation(
            config.machine_identity, config.platform.frame_rate_pref
        )
        environment.update(presentation.patch_gates)
        environment.update(presentation.environment)
    if config.refuse_nonlocal_connections:
        environment[NONLOCAL_CONNECTIONS_ENV] = "1"
    return environment


def read_patch_manifest(
    app: Path, platform: FirefoxPlatform = PLATFORM
) -> Mapping[str, object] | None:
    try:
        manifest_path = app / platform.resources / PATCH_MANIFEST
        manifest = json.loads(manifest_path.read_text("utf-8"))
    except (OSError, ValueError):
        return None
    return cast("dict[str, object]", manifest) if isinstance(manifest, dict) else None


def serial_blocked(
    config: FirefoxDriverConfig, patches: Mapping[str, object] | None
) -> bool:
    return (
        config.build is FirefoxBuild.PATCHED
        and config.patch_gates.get(SERIAL_BLOCKED_GATE)
        == PATCH_GATES[SERIAL_BLOCKED_GATE]
        and carries_gate(patches, SERIAL_BLOCKED_GATE)
    )


def plan_launch(
    config: FirefoxDriverConfig,
    channel: Path,
    environ: Mapping[str, str] = os.environ,
) -> FirefoxLaunch:
    web_serial = serial_blocked(
        config,
        read_patch_manifest(config.app, config.platform)
        if config.build is FirefoxBuild.PATCHED
        else None,
    )
    policy_arguments = (
        *POLICY_ARGUMENTS,
        *(SERIAL_POLICY_ARGUMENTS if web_serial else ()),
        *addon_policy_arguments(config.addons),
        *ublock_policy_arguments(config.addons),
    )
    return FirefoxLaunch(
        arguments=(
            str(config.executable),
            "-headless",
            "-no-remote",
            "-profile",
            str(config.profile_dir),
            *(
                AUTHENTICATION_BROKER_REFRESHED_ARGUMENTS
                if config.platform.user_defaults_in_arguments
                else ()
            ),
        ),
        environment=launch_environment(config, channel, environ),
        prefs=launch_prefs(config),
        web_serial=web_serial,
        policies=policies_document(policy_arguments),
    )


@contextlib.contextmanager
def browser_output_target(path: Path | None) -> Iterator[int]:
    if path is None:
        yield asyncio.subprocess.DEVNULL
        return
    descriptor = os.open(path, os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o600)
    try:
        yield descriptor
    finally:
        os.close(descriptor)


def experiment_archive() -> bytes:
    package = importlib.resources.files(EXPERIMENT_PACKAGE)
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_DEFLATED) as archive:
        for name in EXPERIMENT_FILES:
            info = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            archive.writestr(info, package.joinpath(name).read_bytes())
    return buffer.getvalue()


def _write_if_changed(path: Path, payload: bytes) -> None:
    try:
        if path.read_bytes() == payload:
            return
    except FileNotFoundError:
        pass
    staged = path.with_name(f".{path.name}.staged")
    staged.write_bytes(payload)
    staged.chmod(0o600)
    staged.replace(path)


def experiment_path(profile_dir: Path) -> Path:
    return profile_dir / "extensions" / f"{EXTENSION_ID}.xpi"


def prepare_profile(config: FirefoxDriverConfig, launch: FirefoxLaunch) -> None:
    ensure_private_directory(config.profile_dir)
    ensure_private_directory(config.browser_home)
    for name in HOME_DIRECTORIES:
        ensure_private_directory(config.browser_home / name)
    experiment = experiment_path(config.profile_dir)
    ensure_private_directory(experiment.parent)
    for former in FORMER_EXTENSION_IDS:
        (experiment.parent / f"{former}.xpi").unlink(missing_ok=True)
    _write_if_changed(experiment, experiment_archive())
    install_addons(
        config.profile_dir,
        installed_addons(
            config.addons, config.phishing_list, config.browser_home / ADDONS_IN_HOME
        ),
    )
    prefs = "".join(
        f"{pref_line(name, value)}\n" for name, value in launch.prefs.items()
    )
    _write_if_changed(config.profile_dir / "user.js", prefs.encode("utf-8"))
    prepare_launch_install(
        config.app,
        launch_install(config.browser_home),
        launch.policies,
        config.platform,
        app_copy(config.app_copy_home or config.browser_home),
    )


def _check(condition: bool, cause: LaunchFailureCause, detail: str) -> None:
    if not condition:
        raise LaunchCheckError(cause, detail)


def check_startup_report(
    report: object,
    config: FirefoxDriverConfig,
    expected_pid: int,
    web_serial: bool = False,
) -> Mapping[str, object] | None:
    _check(
        isinstance(report, dict),
        LaunchFailureCause.CHANNEL_REFUSED,
        "the browser sent no startup report",
    )
    report = cast("dict[str, object]", report)
    _check(
        report.get("pid") == expected_pid,
        LaunchFailureCause.CHANNEL_REFUSED,
        "the startup report came from another process",
    )
    _check(
        report.get("experimentsEnabled") is True,
        LaunchFailureCause.EXPERIMENTS_DISABLED,
        "the browser has experiments disabled",
    )
    _check(
        report.get("updaterDisabled") is True
        and report.get("updatesCheckable") is False,
        LaunchFailureCause.UPDATER_ENABLED,
        "the browser's updater is enabled",
    )
    _check(
        report.get("marionetteRunning") is False
        and report.get("remoteAgentRunning") is False,
        LaunchFailureCause.REMOTE_PROTOCOL_ACTIVE,
        "the browser runs a remote protocol",
    )
    _check(
        report.get("inAutomation") is False,
        LaunchFailureCause.AUTOMATION_FLAGGED,
        "the browser reports that it is under automation",
    )
    _check(
        report.get("headless") is True,
        LaunchFailureCause.NOT_HEADLESS,
        "the browser is not headless",
    )
    _check(
        report.get("version") == config.release.version
        and report.get("buildId") == config.release.build_id,
        LaunchFailureCause.BROWSER_VERSION_MISMATCH,
        "the browser is not the expected release",
    )
    patches = report.get("patches")
    if config.build is FirefoxBuild.SIGNED:
        _check(
            patches is None,
            LaunchFailureCause.PATCH_MANIFEST_MISMATCH,
            "a signed build carries a patch manifest",
        )
        return None
    _check(
        isinstance(patches, dict)
        and patches.get("format") == PATCH_MANIFEST_FORMAT
        and isinstance(patches.get("patches"), list),
        LaunchFailureCause.PATCH_MANIFEST_MISMATCH,
        "the patched build has no readable patch manifest",
    )
    patches = cast("dict[str, object]", patches)
    _check(
        not web_serial or carries_gate(patches, SERIAL_BLOCKED_GATE),
        LaunchFailureCause.PATCH_MANIFEST_MISMATCH,
        "Web Serial was enabled but the running build does not block port requests",
    )
    return patches


async def _await_removal(path: Path) -> None:
    while path.exists():
        await asyncio.sleep(REFUSAL_POLL_SECONDS)


async def _finish_despite_cancellation[T](work: Awaitable[T]) -> T:
    task = asyncio.ensure_future(work)
    try:
        return await asyncio.shield(task)
    except asyncio.CancelledError:
        await asyncio.wait({task})
        raise


@dataclass
class _Running:
    process: asyncio.subprocess.Process
    channel: FirefoxChannel
    patches: Mapping[str, object] | None


class FirefoxDriver(
    FirefoxDialogs,
    FirefoxDownloads,
    FirefoxUploads,
    FirefoxHandoffOperations,
    FirefoxPageSignals,
    FirefoxPageData,
    UnsupportedPageOperations,
):
    def __init__(
        self,
        config: FirefoxDriverConfig,
        *,
        processes: BrowserProcesses | None = None,
        tab_numbers: Iterator[int] | None = None,
        machine: MachineSource | None = None,
    ) -> None:
        self._config = config
        self._machine = machine
        self._processes = (
            processes
            if processes is not None
            else BrowserProcesses(config.profile_dir, policy=config.shutdown_policy)
        )
        self._tab_numbers = itertools.count(1) if tab_numbers is None else tab_numbers
        self._profile_lock: ProfileLock | None = None
        self._running: _Running | None = None
        self._process: asyncio.subprocess.Process | None = None
        self._launch_channel: FirefoxChannel | None = None
        self._tabs: dict[str, str] = {}
        self._handles: dict[str, str] = {}
        self._page_loads = FirefoxPageLoads()
        self._tap = FirefoxResponseTap()
        self._page_opened_handler: PageOpenedHandler | None = None
        self._opened_reports: dict[str, str | None] = {}
        self._report_tasks: set[asyncio.Task[None]] = set()
        self._document_changed_handler: DocumentChangedHandler | None = None
        self._navigation_handler: NavigationHandler | None = None
        self._page_closed_handler: PageClosedHandler | None = None
        self._input = InputState()
        self._streams = StreamState()
        self._activity = PageActivityTracker()
        self._dialogs = HeldDialogs()
        self._dismissals: set[asyncio.Task[None]] = set()
        self._downloads = {}
        self._awaited = {}
        self._discards = set()
        self._download_session = 0
        self._download_started_handler = None
        self._report_handler: Callable[[], None] | None = None

    def set_report_handler(self, handler: Callable[[], None] | None) -> None:
        self._report_handler = handler

    def _report(self) -> None:
        if self._report_handler is not None:
            self._report_handler()

    def set_page_opened_handler(self, handler: PageOpenedHandler) -> None:
        self._page_opened_handler = handler

    def set_document_changed_handler(self, handler: DocumentChangedHandler) -> None:
        self._document_changed_handler = handler

    def set_navigation_handler(self, handler: NavigationHandler) -> None:
        self._navigation_handler = handler

    def set_page_closed_handler(self, handler: PageClosedHandler) -> None:
        self._page_closed_handler = handler

    def plan_launch(self, channel: Path) -> FirefoxLaunch:
        return plan_launch(self._config, channel)

    @property
    def _profile_dir(self) -> Path:
        return self._config.profile_dir

    @property
    def browser_pid(self) -> int | None:
        return None if self._process is None else self._process.pid

    async def start(self) -> None:
        if self._running is not None:
            raise RuntimeError("firefox driver is already started")
        if self._profile_lock is not None or self._processes.tracking:
            await self._teardown(shutdown_failure_detail=None, require_exit=True)
        found = read_release(self._config.app, self._config.platform)
        if found != self._config.release:
            raise LaunchCheckError(
                LaunchFailureCause.BROWSER_VERSION_MISMATCH,
                "the browser on disk is not the expected release",
            )
        await self._claim_profile()
        try:
            await self._present_machine()
            self._running = await self._launch()
        except BaseException as error:
            exited = await _finish_despite_cancellation(
                self._release_after_failed_launch()
            )
            if not exited:
                raise ProtocolError(
                    BROWSER_CRASHED,
                    "the browser failed to start and its process did not exit",
                ) from error
            raise
        await self._processes.adopt()
        self._running.channel.set_event_handler(self._on_event)
        self._running.channel.set_binary_handler(self._on_binary)

    async def _present_machine(self) -> None:
        if self._machine is not None:
            identity = await asyncio.to_thread(self._machine.current)
            self._config = dataclasses.replace(self._config, machine_identity=identity)

    async def _observe_machine(self, channel: FirefoxChannel) -> None:
        if self._machine is None:
            return
        try:
            report = await channel.call(
                WEBGL_RENDERER_COMMAND, timeout=REQUEST_TIMEOUT_SECONDS
            )
        except ProtocolError:
            return
        await asyncio.to_thread(
            self._machine.observe_graphics, reported_graphics(report)
        )

    async def _claim_profile(self) -> None:
        executable = str(self._config.executable)
        profile_lock = ProfileLock(
            self._config.profile_dir, self._config.profile_authority_path
        )
        profile_lock.claim()
        try:
            cleared = await self._processes.reap_leftovers(
                executable, profile_lock_held=profile_lock.held
            )
            if not cleared:
                raise ProtocolError(
                    PROFILE_IN_USE,
                    "a browser outside this broker's control is using the profile",
                )
            profile_lock.assert_native_lock_safe()
        except BaseException:
            profile_lock.release()
            raise
        self._profile_lock = profile_lock

    async def _launch(self) -> _Running:
        listener = ChannelListener.open(self._config.channel_parent)
        try:
            launch = self.plan_launch(listener.path)
            await asyncio.to_thread(prepare_profile, self._config, launch)
            with browser_output_target(self._config.browser_output) as output:
                process = await asyncio.create_subprocess_exec(
                    *launch.arguments,
                    env=dict(launch.environment),
                    stdin=asyncio.subprocess.DEVNULL,
                    stdout=output,
                    stderr=output,
                )
            self._process = process
            connection = await self._await_connection(listener, process)
            channel = await asyncio.wait_for(
                FirefoxChannel.handshake(connection), HANDSHAKE_TIMEOUT_SECONDS
            )
            self._launch_channel = channel
        finally:
            listener.close()
        report = await channel.call("startup_report", timeout=REQUEST_TIMEOUT_SECONDS)
        patches = check_startup_report(
            report, self._config, process.pid, launch.web_serial
        )
        await self._observe_machine(channel)
        await channel.call(
            DOWNLOAD_LIMIT_COMMAND,
            {"maxBytes": DOWNLOAD_MAX_BYTES},
            timeout=REQUEST_TIMEOUT_SECONDS,
        )
        await self._watch_responses(channel)
        self._launch_channel = None
        return _Running(process, channel, patches)

    async def _await_connection(
        self,
        listener: ChannelListener,
        process: asyncio.subprocess.Process,
    ) -> socket.socket:
        accepting = asyncio.ensure_future(listener.accept(process.pid))
        exiting = asyncio.ensure_future(process.wait())
        refusing = asyncio.ensure_future(
            _await_removal(experiment_path(self._config.profile_dir))
        )
        try:
            done, _pending = await asyncio.wait(
                {accepting, exiting, refusing},
                timeout=self._config.launch_timeout,
                return_when=asyncio.FIRST_COMPLETED,
            )
        finally:
            exiting.cancel()
            refusing.cancel()
            if not accepting.done():
                accepting.cancel()
                with contextlib.suppress(BaseException):
                    await accepting
        if accepting in done:
            return accepting.result()
        if refusing in done:
            raise LaunchCheckError(
                LaunchFailureCause.EXPERIMENTS_DISABLED,
                "the browser refused the driver's experiment",
            )
        if exiting in done:
            raise ProtocolError(BROWSER_CRASHED, "the browser exited while starting")
        raise LaunchCheckError(
            LaunchFailureCause.EXPERIMENT_UNAVAILABLE,
            "the browser never connected its driver",
        )

    async def _release_after_failed_launch(self) -> bool:
        process, self._process = self._process, None
        channel, self._launch_channel = self._launch_channel, None
        self._running = None
        shutdown = (
            None if process is None else self._shutdown_callable(process, channel)
        )
        outcome = await self._processes.close(shutdown)
        if channel is not None:
            await channel.close()
        if process is not None and outcome.exited:
            with contextlib.suppress(ProcessLookupError):
                await asyncio.wait_for(process.wait(), 1)
        if outcome.exited:
            self._release_profile_lock()
        return outcome.exited

    def _release_profile_lock(self) -> None:
        profile_lock, self._profile_lock = self._profile_lock, None
        if profile_lock is not None:
            profile_lock.release()

    async def stop(self) -> None:
        await self._teardown(
            shutdown_failure_detail="the browser failed to close", require_exit=True
        )

    async def recover(self) -> None:
        await self._teardown(shutdown_failure_detail=None, require_exit=True)
        await self.start()

    async def check_health(self) -> None:
        running = self._running
        if running is None or not running.channel.is_open:
            raise ProtocolError(BROWSER_CRASHED, "the browser is not running")
        try:
            await running.channel.call("ping", timeout=engine_timeout_ms() / 1000)
        except Exception as error:
            raise ProtocolError(
                BROWSER_CRASHED, "the browser failed its liveness probe"
            ) from error

    async def round_trip(self) -> None:
        running = self._running
        if running is None or not running.channel.is_open:
            return
        with contextlib.suppress(Exception):
            await running.channel.call("ping", timeout=engine_timeout_ms() / 1000)

    async def _watch_responses(self, channel: FirefoxChannel) -> None:
        await channel.call(
            "data_watch", data_watch_request(), timeout=REQUEST_TIMEOUT_SECONDS
        )

    async def _teardown(
        self, *, shutdown_failure_detail: str | None, require_exit: bool
    ) -> None:
        running, self._running = self._running, None
        process, self._process = self._process, None
        await self._cancel_opened_reports()
        await self._cancel_dismissals()
        await self._reset_downloads()
        self._dialogs.reset()
        self._tabs.clear()
        self._handles.clear()
        self._page_loads.reset()
        self._tap.reset()
        self._input.pointers.clear()
        self._streams.reset()
        self._input.wheeled.clear()
        self._input.held.clear()
        self._activity.reset()
        if (
            running is None
            and self._profile_lock is None
            and not self._processes.tracking
        ):
            return
        shutdown = (
            None
            if running is None
            else self._shutdown_callable(running.process, running.channel)
        )
        outcome = await self._processes.close(shutdown)
        if running is not None:
            await running.channel.close()
        if process is not None and outcome.exited:
            with contextlib.suppress(Exception):
                await asyncio.wait_for(process.wait(), 1)
        if outcome.exited:
            self._release_profile_lock()
        elif require_exit:
            raise ProtocolError(
                BROWSER_CRASHED,
                "the browser process did not exit; its profile is still in use",
            )
        if shutdown_failure_detail is not None and outcome.shutdown_error is not None:
            raise ProtocolError(
                BROWSER_CRASHED, shutdown_failure_detail
            ) from outcome.shutdown_error

    @staticmethod
    def _shutdown_callable(
        process: asyncio.subprocess.Process, channel: FirefoxChannel | None
    ) -> Callable[[], Awaitable[None]]:
        async def shutdown() -> None:
            if channel is None:
                with contextlib.suppress(ProcessLookupError):
                    process.terminate()
            elif channel.is_open:
                with contextlib.suppress(Exception):
                    await channel.call("quit", timeout=REQUEST_TIMEOUT_SECONDS)
            await process.wait()

        return shutdown

    async def startup_report(self) -> Mapping[str, object]:
        report = await self._call("startup_report")
        if not isinstance(report, dict):
            raise ProtocolError(BROWSER_CRASHED, "the browser sent no startup report")
        return cast("dict[str, object]", report)

    def launch_configuration(self) -> LaunchConfiguration | None:
        release = self._config.release
        patches = (
            ""
            if self._running is None
            else json.dumps(self._running.patches, sort_keys=True)
        )
        identity = self._config.machine_identity
        if identity is not None:
            patches += json.dumps(identity.record(), sort_keys=True)
        build = (
            f"firefox-{self._config.build.value}-{release.version}-{release.build_id}"
        )
        return LaunchConfiguration(
            browser_mode=BROWSER_MODE,
            browser_build=build,
            addons=tuple(self._config.addons),
            identity_digest=hashlib.sha256(patches.encode("utf-8")).hexdigest()[:16],
        )

    def _channel(self) -> FirefoxChannel:
        running = self._running
        if running is None or not running.channel.is_open:
            raise ProtocolError(BROWSER_CRASHED, "the browser is not running")
        return running.channel

    def _stream_source(self) -> str:
        running = self._running
        return stream_source(
            running.patches if running is not None else None,
            self._config.patch_gates,
        )

    def _handle(self, tab_id: str) -> str:
        handle = self._tabs.get(tab_id)
        if handle is None:
            raise ProtocolError("not_found", "tab was not found")
        return handle

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        timeout_ms = engine_timeout_ms()
        return await self._channel().call(
            method,
            {**(params or {}), "timeoutMs": timeout_ms},
            timeout=timeout_ms / 1000 + 1,
        )

    async def _tab_call(
        self, tab_id: str, method: str, params: Mapping[str, object] | None = None
    ) -> DriverTab:
        handle = self._handle(tab_id)
        try:
            described = await self._call(method, {"tab": handle, **(params or {})})
        except ProtocolError as error:
            if error.code == "not_found":
                self._forget(tab_id)
            raise
        return self._driver_tab(tab_id, described)

    @staticmethod
    def _driver_tab(tab_id: str, described: object) -> DriverTab:
        if not isinstance(described, dict):
            raise ProtocolError(BROWSER_CRASHED, "the browser described no tab")
        url = described.get("url")
        title = described.get("title")
        return DriverTab(
            tab_id,
            url if isinstance(url, str) else "",
            title if isinstance(title, str) else "",
        )

    def _forget(self, tab_id: str) -> None:
        handle = self._tabs.pop(tab_id, None)
        self._page_loads.forget(tab_id)
        self._tap.forget(tab_id)
        self._input.pointers.pop(tab_id, None)
        self._input.wheeled.pop(tab_id, None)
        self._input.held.pop(tab_id, None)
        self._activity.forget(tab_id)
        self._dialogs.forget(tab_id)
        self._forget_downloads(tab_id)
        if handle is not None:
            self._handles.pop(handle, None)

    def _on_event(self, message: Mapping[str, object]) -> None:
        try:
            self._dispatch_event(message)
        finally:
            self._report()

    def _dispatch_event(self, message: Mapping[str, object]) -> None:
        handle = message.get("tab")
        if not isinstance(handle, str):
            return
        name = message.get("name")
        if name == TAB_OPENED_EVENT:
            self._on_tab_opened(handle, message)
            return
        tab_id = self._handles.get(handle)
        if tab_id is None:
            return
        if name in DATA_EVENTS:
            self._tap.event(tab_id, message)
        elif name == PAGE_LOAD_EVENT:
            self._page_loads.loaded(tab_id, message)
        elif name == TAB_NAVIGATED_EVENT:
            self._on_tab_navigated(tab_id, message)
        elif name == DIALOG_OPENED_EVENT:
            self._on_dialog_opened(tab_id, message)
        elif name == DIALOG_CLOSED_EVENT:
            self._on_dialog_closed(tab_id, message)
        elif name == DOWNLOAD_STARTED_EVENT:
            self._on_download_started(tab_id, message)
        elif name == DOWNLOAD_FINISHED_EVENT:
            self._on_download_finished(message)
        elif name == FILE_CHOOSER_OPENED_EVENT:
            self._activity.file_chooser_opened(tab_id)
        elif name == EXTERNAL_APP_REQUESTED_EVENT:
            scheme = message.get("scheme")
            if isinstance(scheme, str) and URL_SCHEME.fullmatch(scheme):
                self._activity.external_app_requested(tab_id, scheme)
        elif name == PRINT_REQUESTED_EVENT:
            self._activity.print_requested(tab_id)
        elif name == TAB_CLOSED_EVENT:
            self._forget(tab_id)
            if self._page_closed_handler is not None:
                self._page_closed_handler(tab_id)

    def _next_tab_id(self) -> str:
        while True:
            tab_id = f"tab-{next(self._tab_numbers)}"
            if tab_id not in self._tabs:
                return tab_id

    def _on_tab_opened(self, handle: str, message: Mapping[str, object]) -> None:
        if handle in self._handles:
            return
        tab_id = self._next_tab_id()
        self._tabs[tab_id] = handle
        self._handles[handle] = tab_id
        opener = message.get("opener")
        opened = DriverPageOpened(
            tab=self._driver_tab(tab_id, message),
            opener_tab_id=self._handles.get(opener)
            if isinstance(opener, str)
            else None,
        )
        self._opened_reports[tab_id] = None
        task = asyncio.get_running_loop().create_task(self._report_opened(opened))
        self._report_tasks.add(task)
        task.add_done_callback(self._report_tasks.discard)

    def _on_tab_navigated(self, tab_id: str, message: Mapping[str, object]) -> None:
        self._tap.navigated(tab_id)
        url = message.get("url")
        if not isinstance(url, str):
            return
        if tab_id in self._opened_reports:
            self._opened_reports[tab_id] = url
        if self._navigation_handler is not None:
            self._navigation_handler(tab_id, url)
        if self._document_changed_handler is not None:
            self._document_changed_handler(tab_id)

    async def _report_opened(self, opened: DriverPageOpened) -> None:
        tab_id = opened.tab.tab_id
        try:
            if self._page_opened_handler is not None:
                await self._page_opened_handler(opened)
        except Exception:  # noqa: BLE001
            self._opened_reports.pop(tab_id, None)
            if tab_id in self._tabs:
                with contextlib.suppress(Exception):
                    await self.close_tab(tab_id)
            return
        url = self._opened_reports.pop(tab_id, None)
        if (
            url is not None
            and tab_id in self._tabs
            and self._navigation_handler is not None
        ):
            self._navigation_handler(tab_id, url)

    async def _cancel_opened_reports(self) -> None:
        tasks = tuple(self._report_tasks)
        for task in tasks:
            task.cancel()
        if tasks:
            await asyncio.gather(*tasks, return_exceptions=True)
        self._report_tasks.clear()
        self._opened_reports.clear()

    async def create_tab(
        self,
        url: str | None = None,
        *,
        tab_id: str | None = None,
        jar: str | None = None,
    ) -> DriverTab:
        if jar is not None:
            raise invalid_target("this browser keeps no private jars")
        return await self._open_tab("open_tab", {}, url, tab_id)

    async def _open_tab(
        self,
        method: str,
        params: Mapping[str, object],
        url: str | None,
        tab_id: str | None,
    ) -> DriverTab:
        if tab_id is not None and tab_id in self._tabs:
            raise ProtocolError(BROWSER_STATE_CHANGED, "the tab ID is already in use")
        opened = await self._call(method, params)
        if not isinstance(opened, dict) or not isinstance(opened.get("tab"), str):
            raise ProtocolError(BROWSER_CRASHED, "the browser tab could not be created")
        handle = cast("str", opened["tab"])
        created_id = self._next_tab_id() if tab_id is None else tab_id
        self._tabs[created_id] = handle
        self._handles[handle] = created_id
        if url is None:
            return self._driver_tab(created_id, opened)
        try:
            return await self.navigate(
                created_id, url, wait_until=LoadState.DOM_CONTENT_LOADED
            )
        except BaseException:
            with contextlib.suppress(Exception):
                await self.close_tab(created_id)
            self._forget(created_id)
            raise

    async def navigate(
        self, tab_id: str, url: str, *, wait_until: LoadState
    ) -> DriverTab:
        return await self._tab_call(tab_id, "navigate", {"url": url})

    async def traverse_history(
        self, tab_id: str, direction: HistoryDirection, *, wait_until: LoadState
    ) -> DriverTab:
        return await self._tab_call(tab_id, "traverse", {"direction": direction.value})

    async def reload(self, tab_id: str, *, wait_until: LoadState) -> DriverTab:
        return await self._tab_call(tab_id, "reload")

    async def get_url(self, tab_id: str) -> str:
        return (await self._tab_call(tab_id, "describe_tab")).url

    async def get_title(self, tab_id: str) -> str:
        return (await self._tab_call(tab_id, "describe_tab")).title

    async def close_tab(self, tab_id: str) -> None:
        handle = self._handle(tab_id)
        if self._input.held.pop(tab_id, None) is not None:
            with contextlib.suppress(Exception):
                async with self._exclusive():
                    await self._call("input_release", {"tab": handle})
        try:
            await self._call("close_tab", {"tab": handle})
        finally:
            self._forget(tab_id)

    async def settle(self, tab_id: str, *, quiet_ms: int, timeout_ms: int) -> None:
        if self._dialogs.open(tab_id) is not None:
            return
        await self._dialogs.until_dialog(
            tab_id, super().settle(tab_id, quiet_ms=quiet_ms, timeout_ms=timeout_ms)
        )

    def take_unanswered_file_chooser(self, tab_id: str) -> bool:
        return self._activity.take_unanswered_file_chooser(tab_id)

    def take_external_app_requests(self, tab_id: str) -> tuple[str, ...]:
        return self._activity.take_external_app_requests(tab_id)

    def take_print_request(self, tab_id: str) -> bool:
        return self._activity.take_print_request(tab_id)
