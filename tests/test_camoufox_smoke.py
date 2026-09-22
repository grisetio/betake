"""Opt-in live smoke test for the pinned Camoufox driver core (issue #35).

This test launches a real headed persistent Camoufox context through the
public broker and CLI contract. It is skipped unless ``LIVE_WEB_CAMOUFOX_SMOKE``
is set to ``1`` so ordinary test runs stay browser-free.

Prerequisites:

- the pinned optional extra is installed: ``devenv shell -- uv sync --extra camoufox``
- fetch the pinned browser build with
  ``devenv shell -- uv run camoufox fetch official/152.0.4-beta.30``
- set ``LIVE_WEB_CAMOUFOX_BROWSER_DIR`` to ``uv run camoufox path``

Example:

    LIVE_WEB_CAMOUFOX_SMOKE=1 devenv shell -- uv run python -m unittest tests.test_camoufox_smoke
"""

from __future__ import annotations

import json
import os
import subprocess
import tempfile
import threading
import unittest
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from live_web.authority import AdministratorCredential
from live_web.broker import Broker
from live_web.camoufox_driver import CamoufoxDriver, CamoufoxDriverConfig
from tests.broker_test_support import RunningBroker, run_cli, seed_credential_file

_SMOKE_ENV = "LIVE_WEB_CAMOUFOX_SMOKE"
_BROWSER_DIR_ENV = "LIVE_WEB_CAMOUFOX_BROWSER_DIR"
_ADMIN_CREDENTIAL = "camoufox-smoke-administrator"
_BROWSER_TIMEOUT = "120s"
_PROCESS_TIMEOUT = 180.0


class _FixturePages:
    """One local HTTP server serving two static pages for navigation."""

    def __init__(self, root: Path) -> None:
        pages = root / "fixture-pages"
        pages.mkdir()
        (pages / "index.html").write_text(
            "<html><head><title>Fixture Index</title></head>"
            '<body><h1>index</h1><a href="next.html">next</a></body></html>',
            encoding="utf-8",
        )
        (pages / "next.html").write_text(
            "<html><head><title>Fixture Next</title></head>"
            "<body><h1>next</h1></body></html>",
            encoding="utf-8",
        )
        handler = partial(_QuietHandler, directory=str(pages))
        self._server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def index_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/index.html"

    @property
    def next_url(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}/next.html"

    def close(self) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


class _QuietHandler(SimpleHTTPRequestHandler):
    def log_message(self, format: str, *args: object) -> None:
        pass


@unittest.skipUnless(
    os.environ.get(_SMOKE_ENV) == "1",
    f"set {_SMOKE_ENV}=1 to run the live Camoufox smoke test",
)
class CamoufoxSmokeTests(unittest.TestCase):
    admin_credential = _ADMIN_CREDENTIAL

    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.root = Path(self._temporary.name)
        self.pages = _FixturePages(self.root)
        browser_dir = os.environ.get(_BROWSER_DIR_ENV)
        if browser_dir is None:
            raise RuntimeError(f"set {_BROWSER_DIR_ENV} to `uv run camoufox path`")
        self.browser_dir = Path(browser_dir)
        self.profile_dir = self.root / "profile"
        self.identity_path = self.profile_dir / "identity.json"

    def tearDown(self) -> None:
        self.pages.close()
        self._temporary.cleanup()

    def cli(
        self, credential_path: Path, *arguments: str, admin: bool = False
    ) -> subprocess.CompletedProcess[str]:
        return run_cli(
            self.root,
            arguments,
            credential_path=credential_path,
            administrator_tty=admin,
            timeout=_PROCESS_TIMEOUT,
        )

    def admin_cli(
        self, admin_path: Path, *arguments: str
    ) -> subprocess.CompletedProcess[str]:
        return self.cli(admin_path, "admin", *arguments, "--json", admin=True)

    def workspace_result(
        self, workspace_path: Path, *arguments: str
    ) -> dict[str, object]:
        completed = self.cli(workspace_path, *arguments, "--json")
        self.assertEqual(0, completed.returncode, completed.stderr)
        payload = json.loads(completed.stdout)
        self.assertEqual("succeeded", payload["status"], payload)
        return payload["result"]

    def broker(self) -> Broker:
        driver = CamoufoxDriver(
            CamoufoxDriverConfig(
                profile_dir=self.profile_dir,
                browser_dir=self.browser_dir,
            )
        )
        return Broker(
            self.root / "broker.sock",
            credentials=(),
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="smoke-administrator",
                    credential=self.admin_credential,
                ),
            ),
            workspace_authority_path=self.root / "data" / "workspace-authority.json",
            driver=driver,
        )

    def start_browser(self, admin_path: Path) -> None:
        completed = self.admin_cli(
            admin_path, "browser", "start", "--timeout", _BROWSER_TIMEOUT
        )
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        self.assertEqual("succeeded", json.loads(completed.stdout)["status"])

    def test_public_command_surface_over_the_pinned_camoufox_core(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            status = json.loads(self.admin_cli(admin_path, "status").stdout)
            self.assertEqual("stopped", status["result"]["browser_state"])

            self.start_browser(admin_path)
            self.assertTrue(
                self.identity_path.exists(), "start must persist the identity"
            )
            identity_before = self.identity_path.read_bytes()

            created = json.loads(
                self.admin_cli(admin_path, "workspace", "create").stdout
            )
            workspace_secret = created["result"]["credential"]
            workspace_path = seed_credential_file(
                self.root / "workspace.credential", workspace_secret
            )

            tab = self.workspace_result(
                workspace_path, "tab", "new", self.pages.index_url
            )
            tab_id = tab["tab_id"]
            self.assertTrue(str(tab_id).startswith("tab-"))

            url = self.workspace_result(workspace_path, "get", "url")
            self.assertEqual(self.pages.index_url, url["url"])
            title = self.workspace_result(workspace_path, "get", "title")
            self.assertEqual("Fixture Index", title["title"])

            self.workspace_result(workspace_path, "open", self.pages.next_url)
            url = self.workspace_result(workspace_path, "get", "url")
            self.assertEqual(self.pages.next_url, url["url"])

            self.workspace_result(workspace_path, "back")
            url = self.workspace_result(workspace_path, "get", "url")
            self.assertEqual(self.pages.index_url, url["url"])

            self.workspace_result(workspace_path, "forward")
            url = self.workspace_result(workspace_path, "get", "url")
            self.assertEqual(self.pages.next_url, url["url"])

            self.workspace_result(workspace_path, "reload")
            title = self.workspace_result(workspace_path, "get", "title")
            self.assertEqual("Fixture Next", title["title"])

            listing = self.workspace_result(workspace_path, "tab", "list")
            self.assertTrue(listing["tabs"])

            self.workspace_result(workspace_path, "tab", "close", str(tab_id))

            status = json.loads(self.admin_cli(admin_path, "status").stdout)
            self.assertEqual("running", status["result"]["browser_state"])

            completed = self.admin_cli(
                admin_path, "browser", "stop", "--timeout", _BROWSER_TIMEOUT
            )
            self.assertEqual(0, completed.returncode, completed.stderr)
            status = json.loads(self.admin_cli(admin_path, "status").stdout)
            self.assertEqual("stopped", status["result"]["browser_state"])

            self.start_browser(admin_path)
            self.assertEqual(
                identity_before,
                self.identity_path.read_bytes(),
                "restart must reuse the persisted identity",
            )

            completed = self.admin_cli(
                admin_path, "browser", "stop", "--timeout", _BROWSER_TIMEOUT
            )
            self.assertEqual(0, completed.returncode, completed.stderr)


if __name__ == "__main__":
    unittest.main()
