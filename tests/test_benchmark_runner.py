from __future__ import annotations

import os
import shutil
import tempfile
import unittest
from collections.abc import Iterable, Iterator
from contextlib import contextmanager
from pathlib import Path
from types import TracebackType
from typing import ClassVar, Self
from unittest import mock

from benchmark import cli
from benchmark.person import Attendant
from benchmark.pi_stream import BashCall, PiRun
from benchmark.runner import RunConfig, run_pi, run_task
from benchmark.server import FixtureServer
from benchmark.synthetic_identity import SYNTHETIC_IDENTITY
from benchmark.tasks import select_tasks
from betake.installation import (
    ADDON_PATHS_ENV,
    BROWSER_DIR_ENVS,
    PHISHING_LIST_ENV,
    BrokerEngine,
)


class RecordedBroker:
    made: ClassVar[list[RecordedBroker]] = []

    def __init__(self, **options: object) -> None:
        self.options = options
        self.root = Path(tempfile.mkdtemp(prefix="lwb-test-"))
        (self.root / "work").mkdir()
        self.variables = {"BETAKE_DATA_DIR": str(self.root / "data")}
        RecordedBroker.made.append(self)

    @property
    def work_dir(self) -> Path:
        return self.root / "work"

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
        executable_dir=results_dir,
        agent="claude",
    )


@contextmanager
def recorded() -> Iterator[list[RecordedBroker]]:
    RecordedBroker.made = []
    with (
        mock.patch("benchmark.runner.IsolatedBroker", RecordedBroker),
        mock.patch("benchmark.runner.run_pi", agent_run),
        mock.patch("benchmark.runner.install_project_skill"),
    ):
        yield RecordedBroker.made


class RunTaskTests(unittest.TestCase):
    def run_one(self, task_id: str) -> tuple[dict[str, object], RecordedBroker]:
        with (
            tempfile.TemporaryDirectory() as results,
            FixtureServer() as server,
            recorded() as made,
        ):
            (task,) = select_tasks(False, (task_id,), True)
            result = run_task(task, config(Path(results)), server, Path(results) / "t")
        return result, made[0]

    def test_handoffs_reach_a_file_notice_outside_the_agents_folders(self) -> None:
        _result, broker = self.run_one("form-register")

        command = broker.options["broker_command"]
        assert isinstance(command, list)
        notice = Path(command[command.index("--handoff-viewer-file") + 1])
        self.assertIn("--handoff-file", command)
        self.assertFalse(notice.is_relative_to(broker.root))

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

    def test_the_attendant_watches_the_notice_the_broker_writes(self) -> None:
        watched: list[Path] = []

        class Watching(Attendant):
            def __enter__(self) -> Self:
                watched.append(self.viewer_file)
                return self

        with mock.patch("benchmark.runner.Attendant", Watching):
            _result, broker = self.run_one("mail-attachments")

        command = broker.options["broker_command"]
        assert isinstance(command, list)
        self.assertEqual(
            [Path(command[command.index("--handoff-viewer-file") + 1])], watched
        )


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


class EngineOptionTests(unittest.TestCase):
    def configured(self, *options: str) -> RunConfig:
        seen: list[RunConfig] = []

        def suite(config: RunConfig, *_arguments: object) -> None:
            seen.append(config)
            raise cli.BrokerStartError("stop")

        environment = {
            BROWSER_DIR_ENVS[BrokerEngine.FIREFOX_PATCHED]: "/patched",
            BROWSER_DIR_ENVS[BrokerEngine.CAMOUFOX]: "/camoufox",
            ADDON_PATHS_ENV: "/ublock",
            PHISHING_LIST_ENV: "/phishing.txt",
        }
        with (
            tempfile.TemporaryDirectory() as directory,
            mock.patch.dict(os.environ, environment),
            mock.patch("benchmark.cli.run_suite", suite),
            mock.patch("benchmark.cli.resolve_pi_executable", lambda name: name),
        ):
            skill = Path(directory)
            (skill / "SKILL.md").write_text("skill", encoding="utf-8")
            arguments = cli.build_parser().parse_args(["run", "--model", "m", *options])
            cli.run(arguments, skill)
        return seen[0]

    def test_the_patched_engine_brings_its_add_ons_list_and_identity(self) -> None:
        chosen = self.configured("--engine", "firefox-patched")

        self.assertEqual(
            (
                BrokerEngine.FIREFOX_PATCHED,
                Path("/patched"),
                "/ublock",
                Path("/phishing.txt"),
                SYNTHETIC_IDENTITY,
            ),
            (
                chosen.engine,
                chosen.browser_dir,
                chosen.addon_path,
                chosen.phishing_list,
                chosen.machine_identity,
            ),
        )

    def test_camoufox_stays_the_default_without_an_identity(self) -> None:
        chosen = self.configured()

        self.assertEqual(
            (BrokerEngine.CAMOUFOX, Path("/camoufox"), None, None),
            (
                chosen.engine,
                chosen.browser_dir,
                chosen.phishing_list,
                chosen.machine_identity,
            ),
        )


if __name__ == "__main__":
    unittest.main()
