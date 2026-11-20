from __future__ import annotations

import re
import subprocess
import sys
import unittest

from betake.cli import render_help
from betake.registry import (
    COMMON_ARGUMENTS,
    HANDOFF_REASON_CHARS,
    REGISTRY,
    Audience,
)
from betake.skill import GUIDANCE, SKILL_NAME, render_skill

MAX_SKILL_BYTES = 10031
BARE_OPTION_LEADS = frozenset({"Use", "another"})
ARGUMENT_VALUE = r"[A-Z][A-Z0-9_,]*|@\w+|[0-9][0-9,.]*"


class GeneratedSkillTests(unittest.TestCase):
    def test_frontmatter_names_the_skill_and_describes_when_to_use_it(self) -> None:
        header, separator, _ = render_skill().removeprefix("---\n").partition("---\n")

        self.assertTrue(separator)
        fields = dict(line.split(": ", 1) for line in header.splitlines())
        self.assertEqual(SKILL_NAME, fields["name"])
        self.assertTrue(fields["description"])
        self.assertNotIn(": ", fields["description"])

    def test_the_description_says_the_user_can_take_over_a_tab(self) -> None:
        header, _, _ = render_skill().removeprefix("---\n").partition("---\n")

        description = next(
            line for line in header.splitlines() if line.startswith("description: ")
        )
        self.assertIn("the user can take over a tab", description)

    def test_the_skill_embeds_the_current_model_help(self) -> None:
        self.assertIn(render_help(), render_skill())

    def test_the_skill_never_mentions_workspaces_credentials_or_admin(self) -> None:
        skill = render_skill().lower()

        for word in ("workspace", "credential", "betake admin"):
            with self.subTest(word=word):
                self.assertNotIn(word, skill)

    def test_visual_guidance_sends_agents_to_data_only_after_the_image(
        self,
    ) -> None:
        visual = next(
            paragraph
            for paragraph in render_skill().split("\n\n")
            if paragraph.startswith("When meaning is visual")
        )

        self.assertLess(visual.index("run look first"), visual.index("run data"))
        self.assertNotIn("Before reading numbers off an image", visual)
        self.assertIn("Skip data when the image already answered.", visual)

    def test_precision_guidance_names_region_zoom_and_held_drags(self) -> None:
        precise = next(
            paragraph
            for paragraph in render_skill().split("\n\n")
            if paragraph.startswith("Points are pixels of the latest look")
        )

        for usage in (
            "look --region",
            "plain-look pixels",
            "drag --hold",
            "drag --by",
            "drag --release",
            "match",
            "drag --measure",
            "match --loose",
            "orient",
            "help COMMAND",
        ):
            with self.subTest(usage=usage):
                self.assertIn(usage, precise)

    def test_the_skill_says_private_tabs_are_not_anonymous(self) -> None:
        skill = render_skill()

        self.assertIn("Private is not anonymous", skill)
        self.assertIn("address and device", skill)

    def test_handoff_guidance_asks_nothing_the_request_decided(
        self,
    ) -> None:
        handoff = next(
            paragraph
            for paragraph in render_skill().split("\n\n")
            if "run handoff" in paragraph
        )

        self.assertIn("take them without asking", handoff)
        self.assertIn(
            "do all you can around it, then run handoff once, unasked.", handoff
        )
        self.assertIn("naming all that is left for them", handoff)
        self.assertIn("but not use passkeys or browser pop-ups.", handoff)
        self.assertTrue(
            handoff.endswith(
                "Put its link in your reply and end your turn; run takeback "
                "only after they reply."
            )
        )
        for gone in ("unannounced", "Done", "Cancel", "alert", "read again and"):
            with self.subTest(gone=gone):
                self.assertNotIn(gone, render_skill())
        self.assertIn(
            f"REASON says what to do in at most {HANDOFF_REASON_CHARS} characters",
            render_skill(),
        )
        for word in ("solve", "bypass", "work around", "puzzle", "captcha"):
            with self.subTest(word=word):
                self.assertNotIn(word, handoff.lower())

    def test_failure_guidance_keeps_the_whole_output(self) -> None:
        failure = next(
            paragraph
            for paragraph in render_skill().split("\n\n")
            if "what to run next" in paragraph
        )

        self.assertIn(
            "Read every command's output whole, never through 2>/dev/null, tail or "
            "head",
            failure,
        )
        self.assertIn("prints why and what to run next together", failure)
        self.assertIn("any can carry a late download", failure)

    def test_downloads_are_taken_from_reports_not_from_a_folder(self) -> None:
        reading = next(
            paragraph
            for paragraph in render_skill().split("\n\n")
            if paragraph.startswith("read shows the page")
        )

        self.assertIn("reports each download with the path of the saved file", reading)
        self.assertIn(
            "on the command that started it or as a late download on a later command",
            reading,
        )
        self.assertIn(
            "If an action's download is not reported, run wait --download", reading
        )
        self.assertNotIn("nothing to wait for", reading)

    def test_actions_go_through_refs_and_points_only_from_a_fresh_look(
        self,
    ) -> None:
        paragraphs = render_skill().split("\n\n")
        reading = next(p for p in paragraphs if p.startswith("read shows the page"))
        precise = next(p for p in paragraphs if p.startswith("Points are pixels"))

        self.assertIn("find returns only matching elements, with refs", reading)
        self.assertIn("pass a ref to any element command", reading)
        self.assertIn(
            "only for what no ref reaches, from a look taken since the page last "
            "changed",
            precise,
        )

    def test_the_guidance_names_only_commands_and_options_the_model_help_has(
        self,
    ) -> None:
        flags_by_command: dict[str, set[str]] = {}
        for command in REGISTRY:
            if command.audience is Audience.MODEL:
                flags_by_command.setdefault(command.path[0], set()).update(
                    flag
                    for argument in (
                        *command.arguments,
                        *(
                            COMMON_ARGUMENTS[option]
                            for option in command.accepted_common_options
                        ),
                    )
                    for flag in argument.flags
                )
        any_flag = set().union(*flags_by_command.values())

        for word in re.findall(r"(?<!to )\b[Rr]un ([a-z]+)", GUIDANCE):
            with self.subTest(run=word):
                self.assertIn(word, flags_by_command)
        named: str | None = None
        previous = ""
        for raw in GUIDANCE.split():
            token = raw.strip(".,;:()")
            if token.startswith("--"):
                with self.subTest(command=named or previous, flag=token):
                    if named is None:
                        self.assertIn(previous, BARE_OPTION_LEADS)
                        self.assertIn(token, any_flag)
                    else:
                        self.assertIn(token, flags_by_command[named])
            elif token in flags_by_command:
                named = token
            elif not re.fullmatch(ARGUMENT_VALUE, token):
                named = None
            if raw.rstrip(".,;:)") != raw:
                named = None
            previous = token

    def test_the_skill_stays_small(self) -> None:
        self.assertLessEqual(len(render_skill().encode()), MAX_SKILL_BYTES)

    def test_the_module_prints_the_skill(self) -> None:
        completed = subprocess.run(
            [sys.executable, "-m", "betake.skill"],
            capture_output=True,
            text=True,
            check=True,
        )

        self.assertEqual(render_skill(), completed.stdout)
