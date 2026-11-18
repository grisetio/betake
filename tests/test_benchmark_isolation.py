from __future__ import annotations

import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from typing import ClassVar
from unittest import mock

from benchmark.broker import MACOS_CHMOD, ROOT_PREFIX, IsolatedBroker
from benchmark.isolation import (
    BROWSER_DIR_ENV,
    REPOSITORY,
    IsolationError,
    guarded_paths,
    isolated_variables,
    managed_roots,
    process_environment,
    refuse_managed_paths,
    resolve_pi_executable,
    results_outside_tree,
)
from betake.installation import (
    ADDON_PATHS_ENV,
    BROKER_ENGINE_ENV,
    PHISHING_LIST_ENV,
    SERVE_VIEW_ON_LOOPBACK_ENV,
    BrokerEngine,
    InstallationPaths,
)
from betake.machine_identity import identity_path, load_machine_identity
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY

PATH_VARIABLES = (
    "BETAKE_DATA_DIR",
    "BETAKE_RUNTIME_DIR",
    "BETAKE_SOCKET_PATH",
)


class ManagedRootTests(unittest.TestCase):
    def test_roots_are_the_managed_data_and_cache_directories(self) -> None:
        roots = managed_roots(Path("/home/someone"))

        self.assertEqual(
            (
                Path("/home/someone/.local/share/betake"),
                Path("/home/someone/Library/Caches/betake"),
            ),
            roots,
        )

    def test_refuses_paths_equal_to_or_below_a_managed_root(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "managed"
            root.mkdir()
            for candidate in (root, root / "profile", root / "a" / "b"):
                with (
                    self.subTest(candidate=candidate),
                    self.assertRaises(IsolationError),
                ):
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


class ResultsTests(unittest.TestCase):
    def test_results_must_live_outside_the_repository(self) -> None:
        with self.assertRaises(IsolationError):
            results_outside_tree(REPOSITORY / ".work" / "results")
        with tempfile.TemporaryDirectory() as directory:
            self.assertEqual(
                Path(directory).resolve(), results_outside_tree(Path(directory))
            )


class VariableTests(unittest.TestCase):
    def test_every_path_variable_is_inside_the_temporary_root(self) -> None:
        root = Path("/tmp/lwb-test")

        variables = isolated_variables(root, Path("/browser"), None)

        for name in PATH_VARIABLES:
            with self.subTest(name=name):
                self.assertTrue(Path(variables[name]).is_relative_to(root))
        self.assertEqual("/browser", variables[BROWSER_DIR_ENV])
        self.assertNotIn(ADDON_PATHS_ENV, variables)

    def test_the_broker_drives_the_patched_build_with_its_add_ons(self) -> None:
        variables = isolated_variables(Path("/tmp/x"), Path("/b"), "/a:/c")

        self.assertEqual(
            BrokerEngine.FIREFOX_PATCHED.value, variables[BROKER_ENGINE_ENV]
        )
        self.assertEqual("/a:/c", variables[ADDON_PATHS_ENV])
        paths = guarded_paths(variables)
        self.assertNotIn(BROKER_ENGINE_ENV, paths)
        self.assertEqual(Path("/a"), paths[f"{ADDON_PATHS_ENV}[0]"])
        self.assertEqual(Path("/c"), paths[f"{ADDON_PATHS_ENV}[1]"])

    def test_a_given_phishing_list_reaches_the_installation(self) -> None:
        variables = isolated_variables(
            Path("/tmp/x"), Path("/b"), None, Path("/lists/phishing-filter.txt")
        )

        paths = InstallationPaths.from_environment(variables)

        self.assertEqual(Path("/lists/phishing-filter.txt"), paths.phishing_list)
        self.assertNotIn(
            PHISHING_LIST_ENV, isolated_variables(Path("/tmp/x"), Path("/b"), None)
        )

    def test_the_resolved_installation_is_the_patched_build(self) -> None:
        variables = isolated_variables(Path("/tmp/x"), Path("/b"), "/a")

        paths = InstallationPaths.from_environment(variables)

        self.assertIs(BrokerEngine.FIREFOX_PATCHED, paths.engine)
        self.assertEqual(Path("/b"), paths.browser_dir)
        self.assertEqual((Path("/a"),), paths.addon_paths)

    def test_the_benchmark_person_opens_the_view_on_loopback(self) -> None:
        variables = isolated_variables(Path("/tmp/x"), Path("/b"), None)

        paths = InstallationPaths.from_environment(variables)

        self.assertTrue(paths.serve_view_on_loopback)
        self.assertNotIn(SERVE_VIEW_ON_LOOPBACK_ENV, guarded_paths(variables))


class ProcessEnvironmentTests(unittest.TestCase):
    inherited: ClassVar[dict[str, str]] = {
        "PATH": "/usr/bin",
        "HOME": "/home/someone",
        "BETAKE_SOCKET_PATH": "/managed/socket",
        "BETAKE_CREDENTIAL_PATH": "/managed/credential",
    }

    def environment(self) -> dict[str, str]:
        variables = isolated_variables(Path("/tmp/lwb-x"), Path("/b"), None)
        return process_environment(self.inherited, variables, Path("/venv/bin"))

    def test_inherited_betake_variables_are_replaced_by_isolated_ones(self) -> None:
        environment = self.environment()

        self.assertEqual("/tmp/lwb-x/broker.sock", environment["BETAKE_SOCKET_PATH"])
        self.assertEqual([], [name for name in environment if "CREDENTIAL" in name])

    def test_worktree_executables_come_first_on_path(self) -> None:
        path = self.environment()["PATH"].split(os.pathsep)

        self.assertEqual(["/venv/bin", "/usr/bin"], path)

    def test_unrelated_variables_pass_through(self) -> None:
        self.assertEqual("/home/someone", self.environment()["HOME"])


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
            "#!/bin/bash\nexport BETAKE_SOCKET_PATH=/x\nexec pi\n",
            '#!/bin/bash\nexec pi --extension /x.ts "$@"\n',
            '#!/bin/bash\nexec pi --skill /x "$@"\n',
        ):
            with (
                self.subTest(text=text),
                tempfile.TemporaryDirectory() as directory,
            ):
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
            machine_identity=SYNTHETIC_IDENTITY,
            inherited={"PATH": "/usr/bin"},
        )

    def test_the_broker_presents_the_given_identity_privately(self) -> None:
        with tempfile.TemporaryDirectory() as browser:
            broker = self.build(Path(browser))
            try:
                stored = identity_path(Path(broker.variables["BETAKE_DATA_DIR"]))

                self.assertEqual(SYNTHETIC_IDENTITY, load_machine_identity(stored))
                self.assertEqual(0o600, stored.stat().st_mode & 0o777)
            finally:
                broker.close()

    def test_root_is_a_fresh_private_directory_removed_on_close(self) -> None:
        with tempfile.TemporaryDirectory() as browser:
            broker = self.build(Path(browser))

            self.assertTrue(broker.root.name.startswith(ROOT_PREFIX))
            self.assertTrue(broker.work_dir.is_dir())
            self.assertEqual(0o700, broker.root.stat().st_mode & 0o777)
            broker.close()
            self.assertFalse(broker.root.exists())

    @unittest.skipUnless(MACOS_CHMOD.is_file(), "needs the macOS chmod for ACLs")
    def test_close_removes_a_profile_home_that_macos_guards_with_an_acl(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as browser:
            broker = self.build(Path(browser))
            guarded = broker.root / "data" / "home" / "Library" / "Application Support"
            guarded.mkdir(parents=True)
            subprocess.run(
                [str(MACOS_CHMOD), "+a", "group:everyone deny delete", str(guarded)],
                check=True,
            )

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
                self.assertRaises(IsolationError),
            ):
                self.build(Path(directory))

            self.assertEqual([], list(managed.iterdir()))

    def test_refuses_a_browser_directory_under_the_managed_install(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            managed = Path(directory) / "managed"
            managed.mkdir()
            with (
                mock.patch(
                    "benchmark.isolation.managed_roots", return_value=(managed,)
                ),
                self.assertRaises(IsolationError),
            ):
                self.build(managed / "browser")


if __name__ == "__main__":
    unittest.main()
