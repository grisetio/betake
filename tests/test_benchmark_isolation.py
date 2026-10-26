from __future__ import annotations

import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from benchmark.broker import ROOT_PREFIX, IsolatedBroker
from benchmark.isolation import (
    ADDON_PATH_ENV,
    BROWSER_DIR_ENV,
    IsolationError,
    guarded_paths,
    isolated_variables,
    managed_roots,
    process_environment,
    resolve_pi_executable,
    refuse_managed_paths,
)

PATH_VARIABLES = (
    "LIVE_WEB_DATA_DIR",
    "LIVE_WEB_RUNTIME_DIR",
    "LIVE_WEB_SOCKET_PATH",
    "LIVE_WEB_CREDENTIAL_PATH",
    "LIVE_WEB_ADMIN_CREDENTIAL_PATH",
    "LIVE_WEB_PARENT_CREDENTIAL_PATH",
    "LIVE_WEB_PARENT_WORKSPACE_ID_PATH",
)


class ManagedRootTests(unittest.TestCase):
    def test_roots_are_the_managed_data_and_cache_directories(self) -> None:
        roots = managed_roots(Path("/home/someone"))

        self.assertEqual(
            (
                Path("/home/someone/.local/share/live-web"),
                Path("/home/someone/Library/Caches/live-web"),
            ),
            roots,
        )

    def test_refuses_paths_equal_to_or_below_a_managed_root(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "managed"
            root.mkdir()
            for candidate in (root, root / "profile", root / "a" / "b"):
                with self.subTest(candidate=candidate):
                    with self.assertRaises(IsolationError):
                        refuse_managed_paths({"x": candidate}, (root,))

    def test_refuses_symlinks_that_resolve_into_a_managed_root(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "managed"
            root.mkdir()
            link = Path(directory) / "link"
            link.symlink_to(root)

            with self.assertRaises(IsolationError):
                refuse_managed_paths({"x": link / "profile"}, (root,))

    def test_accepts_paths_elsewhere_including_sibling_prefixes(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "managed"
            sibling = Path(directory) / "managed-other"

            refuse_managed_paths({"x": sibling, "y": Path(directory)}, (root,))


class VariableTests(unittest.TestCase):
    def test_every_path_variable_is_inside_the_temporary_root(self) -> None:
        root = Path("/tmp/lwb-test")

        variables = isolated_variables(root, Path("/browser"), None)

        for name in PATH_VARIABLES:
            with self.subTest(name=name):
                self.assertTrue(Path(variables[name]).is_relative_to(root))
        self.assertEqual("/browser", variables[BROWSER_DIR_ENV])
        self.assertNotIn(ADDON_PATH_ENV, variables)

    def test_addon_entries_are_guarded_individually(self) -> None:
        variables = isolated_variables(Path("/tmp/x"), Path("/b"), "/a:/c")

        paths = guarded_paths(variables)

        self.assertEqual(Path("/a"), paths[f"{ADDON_PATH_ENV}[0]"])
        self.assertEqual(Path("/c"), paths[f"{ADDON_PATH_ENV}[1]"])

    def test_admin_credential_is_shared_with_the_broker_credential(self) -> None:
        variables = isolated_variables(Path("/tmp/x"), Path("/b"), None)

        self.assertEqual(
            variables["LIVE_WEB_CREDENTIAL_PATH"],
            variables["LIVE_WEB_ADMIN_CREDENTIAL_PATH"],
        )
        self.assertEqual(
            Path(variables["LIVE_WEB_ADMIN_CREDENTIAL_PATH"]).parent,
            Path(variables["LIVE_WEB_PARENT_CREDENTIAL_PATH"]).parent,
        )


class ProcessEnvironmentTests(unittest.TestCase):
    inherited = {
        "PATH": "/usr/bin",
        "HOME": "/home/someone",
        "LIVE_WEB_SOCKET_PATH": "/managed/socket",
        "LIVE_WEB_CREDENTIAL_PATH": "/managed/credential",
    }

    def environment(self, *, broker: bool) -> dict[str, str]:
        variables = isolated_variables(Path("/tmp/lwb-x"), Path("/b"), None)
        return process_environment(
            self.inherited, variables, Path("/venv/bin"), broker=broker
        )

    def test_agent_never_sees_inherited_or_unprefixed_credentials(self) -> None:
        environment = self.environment(broker=False)

        self.assertEqual("/tmp/lwb-x/broker.sock", environment["LIVE_WEB_SOCKET_PATH"])
        self.assertNotIn("LIVE_WEB_CREDENTIAL_PATH", environment)
        self.assertIn("LIVE_WEB_ADMIN_CREDENTIAL_PATH", environment)

    def test_broker_receives_the_installation_credential(self) -> None:
        environment = self.environment(broker=True)

        self.assertEqual(
            "/tmp/lwb-x/secrets/admin.credential",
            environment["LIVE_WEB_CREDENTIAL_PATH"],
        )

    def test_worktree_executables_come_first_on_path(self) -> None:
        for broker in (False, True):
            with self.subTest(broker=broker):
                path = self.environment(broker=broker)["PATH"].split(os.pathsep)
                self.assertEqual(["/venv/bin", "/usr/bin"], path)

    def test_unrelated_variables_pass_through(self) -> None:
        self.assertEqual("/home/someone", self.environment(broker=False)["HOME"])


class PiExecutableTests(unittest.TestCase):
    def script(self, directory: str, text: str) -> str:
        path = Path(directory) / "pi"
        path.write_text(text, encoding="utf-8")
        path.chmod(0o755)
        return str(path)

    def test_accepts_a_plain_launcher(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = self.script(directory, '#!/bin/bash\nexec "/opt/pi/bin/pi" "$@"\n')

            self.assertEqual(path, resolve_pi_executable(path))

    def test_refuses_wrappers_that_inject_environment_extensions_or_skills(
        self,
    ) -> None:
        for text in (
            "#!/bin/bash\nexport LIVE_WEB_SOCKET_PATH=/x\nexec pi\n",
            '#!/bin/bash\nexec pi --extension /x.ts "$@"\n',
            '#!/bin/bash\nexec pi --skill /x "$@"\n',
        ):
            with self.subTest(text=text):
                with tempfile.TemporaryDirectory() as directory:
                    path = self.script(directory, text)
                    with self.assertRaises(IsolationError):
                        resolve_pi_executable(path)

    def test_refuses_a_missing_executable(self) -> None:
        with self.assertRaises(IsolationError):
            resolve_pi_executable("/nonexistent/pi")


class IsolatedBrokerTests(unittest.TestCase):
    def build(self, browser_dir: Path) -> IsolatedBroker:
        return IsolatedBroker(
            browser_dir=browser_dir,
            addon_path=None,
            executable_dir=Path("/venv/bin"),
            inherited={"PATH": "/usr/bin"},
        )

    def test_root_is_a_fresh_private_directory_removed_on_close(self) -> None:
        with tempfile.TemporaryDirectory() as browser:
            broker = self.build(Path(browser))

            self.assertTrue(broker.root.name.startswith(ROOT_PREFIX))
            self.assertTrue(broker.work_dir.is_dir())
            self.assertEqual(0o700, broker.root.stat().st_mode & 0o777)
            broker.close()
            self.assertFalse(broker.root.exists())

    def test_refuses_a_temporary_root_under_the_managed_install(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            managed = Path(directory) / "managed"
            managed.mkdir()
            with (
                mock.patch.object(tempfile, "tempdir", str(managed)),
                mock.patch(
                    "benchmark.isolation.managed_roots", return_value=(managed,)
                ),
            ):
                with self.assertRaises(IsolationError):
                    self.build(Path(directory))

            self.assertEqual([], list(managed.iterdir()))

    def test_refuses_a_browser_directory_under_the_managed_install(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            managed = Path(directory) / "managed"
            managed.mkdir()
            with mock.patch(
                "benchmark.isolation.managed_roots", return_value=(managed,)
            ):
                with self.assertRaises(IsolationError):
                    self.build(managed / "browser")


if __name__ == "__main__":
    unittest.main()
