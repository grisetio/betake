from __future__ import annotations

import subprocess
import sys
import unittest

from live_web.cli import render_help
from live_web.registry import HANDOFF_REASON_CHARS
from live_web.skill import SKILL_NAME, render_skill

MAX_SKILL_BYTES = 9 * 1024


class GeneratedSkillTests(unittest.TestCase):
    def test_frontmatter_names_the_skill_and_describes_when_to_use_it(self) -> None:
        header, separator, _ = render_skill().removeprefix("---\n").partition("---\n")

        self.assertTrue(separator)
        fields = dict(line.split(": ", 1) for line in header.splitlines())
        self.assertEqual(SKILL_NAME, fields["name"])
        self.assertTrue(fields["description"])
        self.assertNotIn(": ", fields["description"])

    def test_the_skill_embeds_the_current_model_help(self) -> None:
        self.assertIn(render_help(), render_skill())

    def test_the_skill_never_mentions_workspaces_credentials_or_admin(self) -> None:
        skill = render_skill().lower()

        for word in ("workspace", "credential", "live-web admin"):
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
        self.assertIn("do all you can around it, then run handoff once", handoff)
        self.assertIn("unasked and unannounced", handoff)
        self.assertIn("naming all that is left for them", handoff)
        self.assertIn("finish", handoff)
        self.assertIn(
            f"REASON says what to do in at most {HANDOFF_REASON_CHARS} characters",
            render_skill(),
        )
        for word in ("solve", "bypass", "work around", "puzzle", "captcha"):
            with self.subTest(word=word):
                self.assertNotIn(word, handoff.lower())

    def test_the_skill_stays_small(self) -> None:
        self.assertLessEqual(len(render_skill().encode()), MAX_SKILL_BYTES)

    def test_the_module_prints_the_skill(self) -> None:
        completed = subprocess.run(
            [sys.executable, "-m", "live_web.skill"],
            capture_output=True,
            text=True,
            check=True,
        )

        self.assertEqual(render_skill(), completed.stdout)
