from __future__ import annotations

import contextlib
import io
import os
import shutil
import tempfile
import threading
import unittest
from collections.abc import Iterable, Iterator
from contextlib import ExitStack, contextmanager
from pathlib import Path
from types import TracebackType
from typing import ClassVar, Self
from unittest import mock

from benchmark import cli
from benchmark.binaries import BROKER_ENV, CLI_ENV, Binaries
from benchmark.person import Attendance
from benchmark.pi_stream import BashCall, PiRun
from benchmark.runner import RunConfig, run_pi, run_suite, run_task
from benchmark.server import FixtureServer
from benchmark.synthetic_identity import SYNTHETIC_IDENTITY_RECORD
from benchmark.tasks import select_tasks

ADDON_PATHS_ENV = "BETAKE_ADDON_PATHS"
PATCHED_BROWSER_DIR_ENV = "BETAKE_FIREFOX_PATCHED_BROWSER_DIR"
PHISHING_LIST_ENV = "BETAKE_UBLOCK_PHISHING_LIST"


class RecordedBroker:
    made: ClassVar[list[RecordedBroker]] = []

    def __init__(self, **options: object) -> None:
        self.options = options
        self.root = Path(tempfile.mkdtemp(prefix="lwb-test-"))
        (self.root / "work").mkdir()
        RecordedBroker.made.append(self)

    @property
    def work_dir(self) -> Path:
        return self.root / "work"

    @property
    def data_dir(self) -> Path:
        return self.root / "data"

    def agent_environment(self) -> dict[str, str]:
        return {}

    def __enter__(self) -> Self:
        return self

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        shutil.rmtree(self.root)


def agent_run(
    *_arguments: object, **_options: object
) -> tuple[PiRun, float, int, bool]:
    run = PiRun(
        calls=[
            BashCall(
                "betake click @e2 2>/dev/null",
                1,
                0,
                None,
                "browser_state_changed: re-observe\n",
            )
        ],
        final_answer="done",
    )
    return run, 1.5, 0, False


def config(results_dir: Path) -> RunConfig:
    return RunConfig(
        model="m",
        skill_dir=results_dir,
        tasks=(),
        results_dir=results_dir,
        browser_dir=results_dir,
        addon_path=None,
        binaries=Binaries(results_dir / "betake", results_dir / "betake-broker"),
        agent="claude",
    )


@contextmanager
def recorded(agent: object = agent_run) -> Iterator[list[RecordedBroker]]:
    RecordedBroker.made = []
    with ExitStack() as stack:
        stack.enter_context(
            mock.patch("benchmark.runner.IsolatedBroker", RecordedBroker)
        )
        if agent is not None:
            stack.enter_context(mock.patch("benchmark.runner.run_pi", agent))
        stack.enter_context(mock.patch("benchmark.runner.install_project_skill"))
        yield RecordedBroker.made


class RunTaskTests(unittest.TestCase):
    def run_one(
        self, task_id: str, agent: object = agent_run
    ) -> tuple[dict[str, object], RecordedBroker]:
        with (
            tempfile.TemporaryDirectory() as results,
            FixtureServer() as server,
            recorded(agent) as made,
        ):
            (task,) = select_tasks(False, (task_id,), True)
            result = run_task(task, config(Path(results)), server, Path(results) / "t")
        return result, made[0]

    def test_the_broker_is_the_binaries_the_run_names(self) -> None:
        _result, broker = self.run_one("form-register")

        chosen = broker.options["binaries"]
        assert isinstance(chosen, Binaries)
        self.assertEqual(
            ("betake", "betake-broker"), (chosen.cli.name, chosen.broker.name)
        )
        self.assertEqual(
            {
                "browser_dir",
                "addon_path",
                "binaries",
                "machine_identity",
                "phishing_list",
            },
            set(broker.options),
        )

    def test_results_carry_friction_the_person_and_the_transcript(self) -> None:
        result, _broker = self.run_one("mail-attachments")
        plain, _ = self.run_one("form-register")

        friction = result["friction"]
        assert isinstance(friction, dict)
        self.assertEqual(1, friction["refused_browser_state_changed"])
        self.assertEqual(1, friction["stderr_discarded"])
        self.assertEqual({"handoffs": 0, "attended": []}, result["person"])
        self.assertIsNone(plain["person"])
        self.assertTrue(str(result["transcript"]).endswith("/t"))

    def test_the_broker_presents_the_synthetic_identity(self) -> None:
        _result, broker = self.run_one("form-register")

        self.assertEqual(SYNTHETIC_IDENTITY_RECORD, broker.options["machine_identity"])

    def test_the_person_opens_each_link_the_agents_stream_shows_once(self) -> None:
        link = "http://127.0.0.1:4001/h/Zm9v-YmFy_0/"
        opened: list[str] = []
        attended = threading.Event()

        def attend(url: str, *_arguments: object) -> Attendance:
            opened.append(url)
            attended.set()
            return Attendance.SIGNED_IN

        def stream(*arguments: object, **options: object) -> object:
            heard = options.get("heard") or arguments[-1]
            assert callable(heard)
            heard('{"type":"tool_execution_end","result":"open ' + link + ' now"}\n')
            heard('{"text":"' + link.replace("/", "\\/") + '"}\n')
            heard('{"text":"http://127.0.0.1:4001/elsewhere/"}\n')
            attended.wait(10)
            return agent_run(*arguments, **options)

        with (
            mock.patch("benchmark.person.attend_once", attend),
            mock.patch("benchmark.runner.run_pi", stream),
        ):
            result, _broker = self.run_one("mail-attachments", agent=None)

        self.assertEqual([link], opened)
        self.assertEqual({"handoffs": 1, "attended": ["signed_in"]}, result["person"])


class RunSuiteTests(unittest.TestCase):
    def test_results_name_the_patched_engine(self) -> None:
        with tempfile.TemporaryDirectory() as results, FixtureServer() as server:
            document, _path = run_suite(config(Path(results)), server)

        self.assertEqual("firefox-patched", document["engine"])


class RunPiTests(unittest.TestCase):
    def test_keeps_the_agents_raw_stream_as_the_transcript(self) -> None:
        def lines_seen(lines: Iterable[str]) -> PiRun:
            return PiRun(final_answer="|".join(lines))

        with tempfile.TemporaryDirectory() as directory:
            transcript = Path(directory) / "run.jsonl"
            run, _elapsed, code, timed_out = run_pi(
                ["/bin/sh", "-c", "printf 'one\\ntwo\\n'"],
                dict(os.environ),
                Path(directory),
                10,
                lines_seen,
                transcript,
            )

            self.assertEqual("one\ntwo\n", transcript.read_text(encoding="utf-8"))
        self.assertEqual(("one|two", 0, False), (run.final_answer, code, timed_out))

    def test_each_line_is_heard_while_the_agent_still_runs(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            heard: list[str] = []

            def hear(line: str) -> None:
                heard.append(line)
                (Path(directory) / "heard").touch()

            _run, _elapsed, code, timed_out = run_pi(
                [
                    "/bin/sh",
                    "-c",
                    (
                        "printf 'one\\n'; "
                        "while [ ! -e heard ]; do sleep 0.05; done; printf 'two\\n'"
                    ),
                ],
                dict(os.environ),
                Path(directory),
                10,
                heard=hear,
            )

        self.assertEqual((["one\n", "two\n"], 0, False), (heard, code, timed_out))

    def test_an_agent_that_outlives_its_time_is_stopped_and_its_stream_kept(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            transcript = Path(directory) / "run.jsonl"
            _run, _elapsed, _code, timed_out = run_pi(
                ["/bin/sh", "-c", "printf 'one\\n'; sleep 30"],
                dict(os.environ),
                Path(directory),
                0.5,
                transcript=transcript,
            )

            self.assertEqual("one\n", transcript.read_text(encoding="utf-8"))
        self.assertTrue(timed_out)


class EnvironmentTests(unittest.TestCase):
    def configured(self, environment: dict[str, str]) -> RunConfig:
        seen: list[RunConfig] = []

        def suite(config: RunConfig, *_arguments: object) -> None:
            seen.append(config)
            raise cli.BrokerStartError("stop")

        with (
            tempfile.TemporaryDirectory() as directory,
            mock.patch.dict(os.environ, environment),
            mock.patch("benchmark.cli.run_suite", suite),
            mock.patch("benchmark.cli.resolve_pi_executable", lambda name: name),
            contextlib.redirect_stderr(io.StringIO()),
        ):
            skill = Path(directory)
            (skill / "SKILL.md").write_text("skill", encoding="utf-8")
            arguments = cli.build_parser().parse_args(["run", "--model", "m"])
            cli.run(arguments, skill)
        return seen[0]

    def test_the_patched_build_brings_its_add_ons_and_list(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            named = Binaries(Path(directory) / "cli", Path(directory) / "broker")
            named.cli.touch()
            named.broker.touch()
            chosen = self.configured(
                {
                    PATCHED_BROWSER_DIR_ENV: "/patched",
                    ADDON_PATHS_ENV: "/ublock",
                    PHISHING_LIST_ENV: "/phishing.txt",
                    CLI_ENV: str(named.cli),
                    BROKER_ENV: str(named.broker),
                }
            )

        self.assertEqual(
            (Path("/patched"), "/ublock", Path("/phishing.txt")),
            (chosen.browser_dir, chosen.addon_path, chosen.phishing_list),
        )

    def test_the_run_judges_the_binaries_the_environment_names(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            named = Binaries(Path(directory) / "cli", Path(directory) / "broker")
            named.cli.touch()
            named.broker.touch()
            chosen = self.configured(
                {
                    PATCHED_BROWSER_DIR_ENV: "/patched",
                    CLI_ENV: str(named.cli),
                    BROKER_ENV: str(named.broker),
                }
            )

        self.assertEqual(named, chosen.binaries)

    def test_a_named_binary_that_is_missing_stops_the_run_in_one_line(self) -> None:
        stderr = io.StringIO()
        with tempfile.TemporaryDirectory() as directory:
            cli_binary = Path(directory) / "cli"
            cli_binary.touch()
            with (
                mock.patch.dict(
                    os.environ,
                    {
                        PATCHED_BROWSER_DIR_ENV: "/patched",
                        CLI_ENV: str(cli_binary),
                        BROKER_ENV: str(Path(directory) / "absent"),
                    },
                ),
                mock.patch("benchmark.cli.resolve_pi_executable", lambda name: name),
                contextlib.redirect_stderr(stderr),
            ):
                skill = Path(directory)
                (skill / "SKILL.md").write_text("skill", encoding="utf-8")
                arguments = cli.build_parser().parse_args(["run", "--model", "m"])
                code = cli.run(arguments, skill)
                expected = f"benchmark stopped: {BROKER_ENV} names no file: " + str(
                    (Path(directory) / "absent").absolute()
                )

        self.assertEqual((1, expected + "\n"), (code, stderr.getvalue()))


if __name__ == "__main__":
    unittest.main()
