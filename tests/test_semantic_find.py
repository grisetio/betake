from __future__ import annotations

import json
import os
import shlex
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

from live_web.authority import AdministratorCredential
from live_web.broker import Broker
from live_web.driver import DriverElementMatch
from live_web.observation import ObservationAdapterFailure, ObservationEngine
from live_web.output_bounds import HARD_OUTPUT_BYTES
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    DEFAULT_WORKSPACE_ID,
    FakeDriver,
    RunningBroker,
    open_command_request,
    receive_message,
    run_cli,
)


class SemanticFindContractTests(unittest.TestCase):
    first_session = "first"
    second_session = "second"

    def broker(
        self,
        root: Path,
        driver: FakeDriver,
        *,
        observations: ObservationEngine | None = None,
    ) -> Broker:
        return Broker(
            root / "broker.sock",
            driver=driver,
            observations=observations,
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="test-administrator",
                    credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                ),
            ),
        )

    def test_wire_find_rejects_limit_and_full_before_driver_dispatch(self) -> None:
        driver = FakeDriver()

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with (
                RunningBroker(self.broker(root, driver)),
                open_command_request(
                    root / "broker.sock",
                    request_id="invalid-find-options",
                    operation="page.find_text",
                    arguments={"text": "match", "limit": 2, "full": True},
                ) as connection,
            ):
                rejected = receive_message(connection)

        self.assertEqual("error", rejected["type"])
        error = rejected["error"]
        self.assertIsInstance(error, dict)
        assert isinstance(error, dict)
        self.assertEqual("protocol_violation", error["code"])
        self.assertIn("mutually exclusive", error["detail"])
        self.assertEqual([], driver.find_calls)

    def test_shell_composition_keeps_browser_steps_as_separate_requests(self) -> None:
        driver = FakeDriver()

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            executable = shutil.which("live-web")
            if executable is None:
                self.fail("live-web executable was not found")
            environment = os.environ.copy()
            environment["LIVE_WEB_SOCKET_PATH"] = str(root / "broker.sock")
            environment.pop("LIVE_WEB_CREDENTIAL_PATH", None)
            environment.pop("LIVE_WEB_SESSION", None)
            commands = (
                f"{shlex.quote(executable)} open https://example.test/start --json",
                f"{shlex.quote(executable)} scroll down 1 --json",
                f"{shlex.quote(executable)} wait --url {shlex.quote('https://example.test/start/final')} --json",
                f"{shlex.quote(executable)} get url --json",
            )
            with RunningBroker(self.broker(root, driver)):
                completed = subprocess.run(
                    ["/bin/sh", "-c", " && ".join(commands)],
                    text=True,
                    capture_output=True,
                    env=environment,
                    check=False,
                    timeout=10,
                )

        envelopes = [json.loads(line) for line in completed.stdout.splitlines()]
        self.assertEqual(0, completed.returncode)
        self.assertEqual(4, len(envelopes))
        self.assertEqual(4, len({envelope["request_id"] for envelope in envelopes}))
        self.assertTrue(
            all(envelope["status"] == "succeeded" for envelope in envelopes)
        )
        self.assertEqual(1, len(driver.navigation_calls))
        self.assertEqual("scroll", driver.action_calls[0][0])
        self.assertEqual(1, len(driver.wait_url_calls))
        self.assertEqual(["tab-1", "tab-1"], driver.get_url_calls)

    def test_plain_lookup_renders_copyable_refs_in_document_order(self) -> None:
        driver = FakeDriver()
        driver.text_matches = (
            DriverElementMatch("button", "Save\tchanges", object(), "Save\tchanges"),
            DriverElementMatch("separator", None, object()),
        )

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("find", "text", "Save"),
                )

        self.assertEqual(0, completed.returncode)
        self.assertEqual(
            '@e1\tbutton\t"Save\\tchanges"\t"Save changes"\n'
            "@e2\tseparator\tnull\tnull\n",
            completed.stdout,
        )

    def test_role_links_project_exact_target_urls_and_detect_more(self) -> None:
        first = object()
        second = object()
        third = object()
        driver = FakeDriver()
        driver.role_matches = (
            DriverElementMatch("link", "First", first),
            DriverElementMatch("link", "Second", second),
            DriverElementMatch("link", "Third", third),
        )
        driver.element_urls.update(
            {
                first: "https://example.test/first",
                second: "https://frame.test/second",
                third: "https://example.test/third",
            }
        )

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("find", "role", "link", "--limit", "2", "--with-url", "--json"),
                )

        response = json.loads(completed.stdout)
        self.assertEqual(0, completed.returncode)
        self.assertEqual(
            [
                {
                    "ref": "@e1",
                    "role": "link",
                    "name": "First",
                    "url": "https://example.test/first",
                },
                {
                    "ref": "@e2",
                    "role": "link",
                    "name": "Second",
                    "url": "https://frame.test/second",
                },
            ],
            response["result"]["matches"],
        )
        self.assertEqual(True, response["result"]["has_more"])
        self.assertEqual([("role", "tab-1", "link", None, 3)], driver.find_calls)
        self.assertEqual(
            [("tab-1", first), ("tab-1", second)], driver.resolve_url_calls
        )

    def test_url_ceiling_failure_preserves_active_refs_and_consumes_numbers(
        self,
    ) -> None:
        original = object()
        oversized = object()
        replacement = object()
        driver = FakeDriver()
        driver.text_matches = (DriverElementMatch("button", "Original", original),)
        observations = ObservationEngine(driver)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, observations=observations)):
                run_cli(
                    root,
                    ("find", "text", "Original", "--json"),
                )
                driver.role_matches = (
                    DriverElementMatch("link", "Oversized", oversized),
                )
                driver.element_urls[oversized] = "https://example.test/" + "x" * (
                    HARD_OUTPUT_BYTES
                )
                failed = run_cli(
                    root,
                    (
                        "find",
                        "role",
                        "link",
                        "--limit",
                        "1",
                        "--with-url",
                        "--json",
                    ),
                )
                preserved = run_cli(
                    root,
                    ("read", "@e1", "--json"),
                )
                driver.role_matches = (
                    DriverElementMatch("link", "Replacement", replacement),
                )
                driver.element_urls[replacement] = "https://example.test/replacement"
                after = run_cli(
                    root,
                    ("find", "role", "link", "--with-url", "--json"),
                )

        self.assertEqual(1, failed.returncode)
        self.assertEqual("output_too_large", json.loads(failed.stdout)["error"]["code"])
        self.assertEqual(0, preserved.returncode)
        self.assertEqual("@e3", json.loads(after.stdout)["result"]["matches"][0]["ref"])

    def test_link_urls_are_omitted_without_explicit_projection(self) -> None:
        target = object()
        driver = FakeDriver()
        driver.role_matches = (DriverElementMatch("link", "First", target),)
        driver.element_urls[target] = "https://example.test/first"

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("find", "role", "link", "--json"),
                )

        self.assertEqual(0, completed.returncode)
        self.assertEqual(
            [{"ref": "@e1", "role": "link", "name": "First"}],
            json.loads(completed.stdout)["result"]["matches"],
        )
        self.assertEqual([], driver.resolve_url_calls)

    def test_default_lookup_bounds_results_and_active_refs_to_100(self) -> None:
        driver = FakeDriver()
        driver.text_matches = tuple(
            DriverElementMatch("link", f"Match {number}", object())
            for number in range(1, 102)
        )
        observations = ObservationEngine(driver)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, observations=observations)):
                completed = run_cli(
                    root,
                    ("find", "text", "Match", "--json"),
                )
                default_active = set(
                    observations.active_refs(DEFAULT_WORKSPACE_ID, "tab-1")
                )
                full = run_cli(
                    root,
                    ("find", "text", "Match", "--full", "--json"),
                )
                full_active = set(
                    observations.active_refs(DEFAULT_WORKSPACE_ID, "tab-1")
                )

        result = json.loads(completed.stdout)["result"]
        self.assertEqual(0, completed.returncode)
        self.assertEqual(100, len(result["matches"]))
        self.assertEqual("@e1", result["matches"][0]["ref"])
        self.assertEqual("@e100", result["matches"][-1]["ref"])
        self.assertTrue(result["has_more"])
        for field in (
            "truncated",
            "returned_items",
            "total_items",
            "returned_bytes",
            "total_bytes",
            "recovery",
        ):
            self.assertNotIn(field, result)
        self.assertEqual({f"@e{number}" for number in range(1, 101)}, default_active)
        full_result = json.loads(full.stdout)["result"]
        self.assertEqual(101, len(full_result["matches"]))
        self.assertNotIn("truncated", full_result)
        self.assertEqual(
            [f"@e{number}" for number in (*range(1, 101), 102)],
            [match["ref"] for match in full_result["matches"]],
        )
        self.assertEqual(
            {f"@e{number}" for number in (*range(1, 101), 102)},
            full_active,
        )

    def test_targetless_match_is_omitted_without_recovery(self) -> None:
        driver = FakeDriver()
        driver.text_matches = (DriverElementMatch("button", "Active", object()),)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                run_cli(
                    root,
                    ("find", "text", "Active", "--json"),
                )
                driver.text_matches = (
                    DriverElementMatch("button", "Minted", object()),
                    DriverElementMatch("button", "Broken", None),
                )
                failed = run_cli(
                    root,
                    ("find", "text", "Broken", "--json"),
                )
                kept = run_cli(
                    root,
                    ("read", "@e1", "--json"),
                )
                driver.text_matches = (
                    DriverElementMatch("button", "After failure", object()),
                )
                after_failure = run_cli(
                    root,
                    ("find", "text", "After failure", "--json"),
                )

        self.assertEqual(0, failed.returncode)
        failed_result = json.loads(failed.stdout)["result"]
        self.assertEqual(
            [{"ref": "@e2", "role": "button", "name": "Minted", "text": None}],
            failed_result["matches"],
        )
        self.assertEqual(0, kept.returncode, kept.stdout)
        self.assertEqual([], driver.recover_calls)
        self.assertEqual(
            "@e3",
            json.loads(after_failure.stdout)["result"]["matches"][0]["ref"],
        )

    def test_lookup_refs_are_session_monotonic_tab_scoped_and_private(self) -> None:
        driver = FakeDriver()
        driver.text_matches = (DriverElementMatch("button", "Action", object()),)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                first = run_cli(
                    root,
                    ("find", "text", "Action", "--json"),
                    session=self.first_session,
                )
                run_cli(root, ("tab", "new"), session=self.first_session)
                second_tab = run_cli(
                    root,
                    ("find", "text", "Action", "--json"),
                    session=self.first_session,
                )
                other_session = run_cli(
                    root,
                    ("find", "text", "Action", "--json"),
                    session=self.second_session,
                )
                attempts = (
                    run_cli(
                        root,
                        ("read", "@e1", "--tab", "tab-2", "--json"),
                        session=self.first_session,
                    ),
                    run_cli(
                        root,
                        ("read", "@e2", "--json"),
                        session=self.second_session,
                    ),
                    run_cli(
                        root,
                        ("read", "@e999", "--json"),
                        session=self.second_session,
                    ),
                )

        self.assertEqual("@e1", json.loads(first.stdout)["result"]["matches"][0]["ref"])
        self.assertEqual(
            "@e2", json.loads(second_tab.stdout)["result"]["matches"][0]["ref"]
        )
        self.assertEqual(
            "@e1",
            json.loads(other_session.stdout)["result"]["matches"][0]["ref"],
        )
        for attempt in attempts:
            response = json.loads(attempt.stdout)
            self.assertEqual("not_found", response["error"]["code"])
            detail = response["error"]["detail"]
            self.assertNotIn(DEFAULT_WORKSPACE_ID, detail)
            self.assertNotIn("tab-1", detail)
            self.assertNotIn("@e2", detail)

    def test_failed_and_empty_lookups_preserve_refs(self) -> None:
        target = object()

        driver = FakeDriver()
        driver.text_matches = (DriverElementMatch("button", "Save", target),)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                observed = run_cli(
                    root,
                    ("find", "text", "Save", "--json"),
                )
                driver.find_failure = ObservationAdapterFailure.MALFORMED_CAPTURE
                failed = run_cli(
                    root,
                    ("find", "text", "Save", "--json"),
                )
                preserved = run_cli(
                    root,
                    ("read", "@e1", "--json"),
                )
                driver.find_failure = None
                driver.text_matches = ()
                empty = run_cli(
                    root,
                    ("find", "text", "Missing", "--json"),
                )
                kept = run_cli(
                    root,
                    ("read", "@e1", "--json"),
                )

        self.assertEqual(0, observed.returncode)
        self.assertEqual(
            "observation_failed", json.loads(failed.stdout)["error"]["code"]
        )
        self.assertEqual(0, preserved.returncode)
        self.assertEqual(1, empty.returncode)
        self.assertEqual("not_found", json.loads(empty.stdout)["error"]["code"])
        self.assertEqual(0, kept.returncode, kept.stdout)
        self.assertEqual([target, target], driver.read_targets)

    def test_all_lookup_forms_return_every_match_in_document_order(self) -> None:
        targets = [object() for _ in range(4)]
        driver = FakeDriver()
        driver.role_matches = (DriverElementMatch("button", "Save", targets[0]),)
        driver.label_matches = (
            DriverElementMatch("textbox", "Primary email", targets[1]),
            DriverElementMatch("textbox", "Backup email", targets[2]),
        )
        driver.text_matches = (
            DriverElementMatch("link", "Sign in", targets[3], "Sign in"),
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                role = run_cli(
                    root,
                    ("find", "role", "button", "--name", "Save", "--json"),
                )
                label = run_cli(
                    root,
                    ("find", "label", "Email", "--json"),
                )
                text = run_cli(
                    root,
                    ("find", "text", "Sign in", "--json"),
                )

        self.assertEqual(
            [{"ref": "@e1", "role": "button", "name": "Save"}],
            json.loads(role.stdout)["result"]["matches"],
        )
        self.assertEqual(
            [
                {"ref": "@e2", "role": "textbox", "name": "Primary email"},
                {"ref": "@e3", "role": "textbox", "name": "Backup email"},
            ],
            json.loads(label.stdout)["result"]["matches"],
        )
        self.assertEqual(
            [{"ref": "@e4", "role": "link", "name": "Sign in", "text": "Sign in"}],
            json.loads(text.stdout)["result"]["matches"],
        )
        self.assertEqual(
            [
                ("role", "tab-1", "button", "Save", 101),
                ("label", "tab-1", "Email", None, 101),
                ("text", "tab-1", "Sign in", None, 101),
            ],
            driver.find_calls,
        )

    def test_empty_role_lookup_fails_and_names_the_closest_buttons(self) -> None:
        target = object()
        driver = FakeDriver()
        driver.role_matches = (DriverElementMatch("button", "Publish", target),)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                observed = run_cli(root, ("find", "role", "button", "--json"))
                driver.role_matches = tuple(
                    DriverElementMatch("button", name, name_mismatch=True)
                    for name in (
                        "Publish",
                        "Theme Custom",
                        "Them",
                        "Custom theme",
                        "Theme 2",
                        "Themes",
                        "Theme Dark",
                        "Theme Light",
                    )
                )
                plain = run_cli(root, ("find", "role", "button", "--name", "Theme"))
                completed = run_cli(
                    root,
                    ("find", "role", "button", "--name", "Theme", "--json"),
                )
                clicked = run_cli(root, ("click", "@e1"))

        self.assertEqual(0, observed.returncode)
        self.assertEqual(1, plain.returncode)
        self.assertEqual("", plain.stdout)
        self.assertEqual(
            "not_found: no matches: --name must match the whole name, ignoring "
            'case; closest names: "Themes", "Theme 2", "Theme Dark", '
            '"Theme Light", "Theme Custom"\n'
            "Try:\n"
            "  live-web snapshot -i\n",
            plain.stderr,
        )
        self.assertEqual(1, completed.returncode)
        error = json.loads(completed.stdout)["error"]
        self.assertEqual("not_found", error["code"])
        self.assertEqual(plain.stderr.splitlines()[0], f"not_found: {error['detail']}")
        self.assertEqual(0, clicked.returncode, clicked.stderr)
        self.assertIn(("click", "tab-1", target), driver.action_calls)

    def test_empty_lookups_without_a_close_name_only_say_so(self) -> None:
        driver = FakeDriver()
        driver.role_matches = (
            DriverElementMatch("button", "Publish", name_mismatch=True),
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                role = run_cli(root, ("find", "role", "button", "--name", "Theme"))
                text = run_cli(root, ("find", "text", "Theme"))
                label = run_cli(root, ("find", "label", "Theme", "--full"))

        self.assertEqual(
            (
                1,
                (
                    "not_found: no matches: --name must match the whole name, "
                    "ignoring case\n"
                ),
            ),
            (role.returncode, role.stderr.split("Try:")[0]),
        )
        for completed in (text, label):
            self.assertEqual(1, completed.returncode)
            self.assertEqual(
                "not_found: no matches\nTry:\n  live-web snapshot -i\n",
                completed.stderr,
            )
        self.assertEqual(
            [
                ("role", "tab-1", "button", "Theme", 101),
                ("text", "tab-1", "Theme", None, 101),
                ("label", "tab-1", "Theme", None, None),
            ],
            driver.find_calls,
        )


if __name__ == "__main__":
    unittest.main()
