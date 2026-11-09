from __future__ import annotations

import asyncio
import inspect
import unittest
from collections.abc import Sequence
from typing import cast

from live_web.broker import Broker
from live_web.driver import (
    DriverAccessibilityNode,
    DriverChildFrameSnapshot,
    DriverElementMatch,
    DriverPageSnapshot,
    DriverSnapshotDocument,
    ObservationLookupKind,
    SemanticDriver,
)
from live_web.observation import (
    BROWSER_PAGE_DETAIL,
    SUPERSEDED_REFS_KEPT,
    InMemoryObservationAdapter,
    ObservationAdapter,
    ObservationAdapterError,
    ObservationAdapterFailure,
    ObservationDocument,
    ObservationEngine,
    ObservationEngineError,
    ObservationFrame,
    ObservationMatch,
    ObservationNode,
    ObservationPage,
    Supersession,
    near_names,
)
from live_web.output_bounds import FIND_TEXT_CONTEXT_CHARS, HARD_OUTPUT_BYTES
from live_web.protocol import ProtocolError


class ObservationEngineTests(unittest.IsolatedAsyncioTestCase):
    async def test_later_observations_keep_unlisted_refs_and_relist_held_ones(
        self,
    ) -> None:
        save, cancel, sheet = object(), object(), object()
        engine = ObservationEngine(
            InMemoryObservationAdapter(
                ObservationPage(
                    "https://example.test/",
                    ObservationDocument(
                        (
                            ObservationNode(
                                "dialog",
                                "Edit",
                                target=sheet,
                                children=(
                                    ObservationNode(
                                        "button", "Save", target=save, interactive=True
                                    ),
                                    ObservationNode(
                                        "button",
                                        "Cancel",
                                        target=cancel,
                                        interactive=True,
                                    ),
                                ),
                            ),
                        )
                    ),
                )
            )
        )

        saves = await engine.find(
            "workspace-1", "tab-1", ObservationLookupKind.ROLE, "button", name="Save"
        )
        dialogs = await engine.find(
            "workspace-1", "tab-1", ObservationLookupKind.ROLE, "dialog"
        )
        snapshot = await engine.snapshot("workspace-1", "tab-1")
        again = await engine.find(
            "workspace-1", "tab-1", ObservationLookupKind.ROLE, "dialog"
        )

        self.assertEqual({"@e1": save}, saves.refs)
        self.assertEqual({"@e2": sheet}, dialogs.refs)
        self.assertIs(save, engine.resolve("workspace-1", "tab-1", "@e1"))
        self.assertEqual({"@e2": sheet, "@e1": save, "@e3": cancel}, snapshot.refs)
        self.assertEqual({"@e2": sheet}, again.refs)
        self.assertEqual({"@e2": sheet}, engine.current_refs("workspace-1", "tab-1"))
        self.assertIs(cancel, engine.resolve("workspace-1", "tab-1", "@e3"))
        self.assertIsNone(engine.superseded("workspace-1", "tab-1", "@e1"))

    async def test_refs_beyond_the_kept_limit_record_what_superseded_them(
        self,
    ) -> None:
        buttons = {name: object() for name in ("One", "Two", "Three")}
        engine = ObservationEngine(
            InMemoryObservationAdapter(
                ObservationPage(
                    "https://example.test/",
                    ObservationDocument(
                        tuple(
                            ObservationNode(
                                "button", name, target=target, interactive=True
                            )
                            for name, target in buttons.items()
                        )
                    ),
                )
            ),
            kept_refs=2,
        )

        for name in buttons:
            await engine.find(
                "workspace-1", "tab-1", ObservationLookupKind.ROLE, "button", name=name
            )

        self.assertEqual(
            Supersession("find", buttons["One"]),
            engine.superseded("workspace-1", "tab-1", "@e1"),
        )
        with self.assertRaises(ObservationEngineError) as caught:
            engine.resolve("workspace-1", "tab-1", "@e1")
        self.assertEqual("stale_ref", caught.exception.code)
        self.assertIsNone(engine.superseded("workspace-1", "tab-1", "@e2"))
        self.assertIs(buttons["Two"], engine.resolve("workspace-1", "tab-1", "@e2"))
        engine.invalidate_tab("workspace-1", "tab-1")
        self.assertIsNone(engine.superseded("workspace-1", "tab-1", "@e1"))

    async def test_a_listing_beyond_the_kept_limit_keeps_all_it_lists(self) -> None:
        engine = ObservationEngine(
            InMemoryObservationAdapter(
                ObservationPage(
                    "https://example.test/",
                    ObservationDocument(
                        tuple(
                            ObservationNode(
                                "button", str(index), target=object(), interactive=True
                            )
                            for index in range(3)
                        )
                    ),
                )
            ),
            kept_refs=2,
        )

        snapshot = await engine.snapshot("workspace-1", "tab-1")

        self.assertEqual(
            dict(snapshot.refs), engine.active_refs("workspace-1", "tab-1")
        )
        self.assertEqual(3, len(snapshot.refs))

    async def test_only_the_latest_superseded_refs_are_kept(self) -> None:
        def page() -> ObservationPage:
            return ObservationPage(
                "https://example.test/",
                ObservationDocument(
                    tuple(
                        ObservationNode(
                            "button", str(index), target=object(), interactive=True
                        )
                        for index in range(SUPERSEDED_REFS_KEPT)
                    )
                ),
            )

        adapter = InMemoryObservationAdapter(page())
        engine = ObservationEngine(
            adapter, snapshot_bytes=HARD_OUTPUT_BYTES, kept_refs=1
        )

        for _ in range(3):
            await engine.snapshot("workspace-1", "tab-1")
            adapter.page = page()

        last = 2 * SUPERSEDED_REFS_KEPT
        self.assertIsNone(engine.superseded("workspace-1", "tab-1", "@e1"))
        self.assertIsNotNone(
            engine.superseded("workspace-1", "tab-1", f"@e{SUPERSEDED_REFS_KEPT + 1}")
        )
        self.assertIsNotNone(engine.superseded("workspace-1", "tab-1", f"@e{last}"))

    async def test_prepare_snapshot_does_not_publish_until_publish(self) -> None:
        save = object()
        page = ObservationPage(
            "https://example.test/",
            ObservationDocument(
                (ObservationNode("button", "Save", target=save, interactive=True),)
            ),
        )
        engine = ObservationEngine(InMemoryObservationAdapter(page))

        prepared = await engine.prepare_snapshot("workspace-1", "tab-1")

        self.assertEqual({}, engine.active_refs("workspace-1", "tab-1"))
        self.assertEqual({"@e1": save}, prepared.refs)
        self.assertEqual({}, engine.active_refs("workspace-1", "tab-1"))
        engine.publish(prepared)
        self.assertEqual({"@e1": save}, engine.active_refs("workspace-1", "tab-1"))

    async def test_publish_rejects_a_prepared_result_after_lifecycle_invalidation(
        self,
    ) -> None:
        first = object()
        second = object()
        adapter = InMemoryObservationAdapter(
            ObservationPage(
                "https://example.test/",
                ObservationDocument(
                    (
                        ObservationNode(
                            "button", "First", target=first, interactive=True
                        ),
                    )
                ),
            )
        )
        engine = ObservationEngine(adapter)
        prepared = await engine.prepare_snapshot("workspace-1", "tab-1")

        engine.invalidate_tab("workspace-1", "tab-1")
        with self.assertRaises(ObservationEngineError) as caught:
            engine.publish(prepared)

        self.assertEqual("browser_state_changed", caught.exception.code)
        self.assertEqual({}, engine.active_refs("workspace-1", "tab-1"))
        adapter.page = ObservationPage(
            "https://example.test/",
            ObservationDocument(
                (ObservationNode("button", "Second", target=second, interactive=True),)
            ),
        )
        next_result = await engine.snapshot("workspace-1", "tab-1")
        self.assertEqual({"@e2": second}, next_result.refs)

    async def test_tab_document_invalidation_covers_every_workspace_key(self) -> None:
        target = object()
        adapter = InMemoryObservationAdapter(
            ObservationPage(
                "https://example.test/",
                ObservationDocument(
                    (ObservationNode("button", "Save", target=target),)
                ),
            )
        )
        engine = ObservationEngine(adapter)
        await engine.snapshot("workspace-1", "tab-1")
        await engine.snapshot("workspace-2", "tab-1")

        engine.invalidate_tab_id("tab-1")

        for workspace_id in ("workspace-1", "workspace-2"):
            with self.subTest(workspace_id=workspace_id):
                with self.assertRaises(ObservationEngineError) as caught:
                    engine.resolve(workspace_id, "tab-1", "@e1")
                self.assertEqual("stale_ref", caught.exception.code)

    async def test_full_snapshot_renders_ordered_nodes_and_refs(self) -> None:
        save = object()
        page = ObservationPage(
            "https://example.test/",
            ObservationDocument(
                (
                    ObservationNode("heading", "Title"),
                    ObservationNode("button", "Save", target=save, interactive=True),
                )
            ),
        )
        engine = ObservationEngine(InMemoryObservationAdapter(page))

        observed = await engine.snapshot("workspace-1", "tab-1")

        self.assertEqual(
            '[tab=tab-1 url="https://example.test/"]\n'
            '- heading "Title"\n'
            '- button "Save" [ref=e1]',
            observed.content,
        )
        self.assertIs(save, observed.refs["@e1"])

    async def test_targetless_nodes_and_unavailable_frames_follow_mode_rules(
        self,
    ) -> None:
        child_target = object()
        page = ObservationPage(
            "https://example.test/",
            ObservationDocument(
                (
                    ObservationNode("heading", "Observed title"),
                    ObservationNode(
                        "generic",
                        children=(
                            ObservationNode(
                                "button", "Child", target=child_target, interactive=True
                            ),
                        ),
                    ),
                    ObservationNode("button", "Missing", interactive=True),
                    ObservationFrame(None),
                    ObservationNode("heading", "After frame"),
                )
            ),
        )
        engine = ObservationEngine(InMemoryObservationAdapter(page))

        full = await engine.snapshot("workspace-1", "tab-1")
        interactive = await engine.snapshot(
            "workspace-1", "tab-1", interactive_only=True
        )

        self.assertIn('- heading "Observed title"', full.content)
        self.assertIn('- button "Missing" [no-ref]', full.content)
        self.assertIn("[frame 1 unavailable]", full.content)
        self.assertNotIn(
            "[no-ref]", full.content.split('- heading "Observed title"', 1)[0]
        )
        self.assertNotIn('heading "Observed title"', interactive.content)
        self.assertIn('- button "Child" [ref=e1]', interactive.content)
        self.assertIn('- button "Missing" [no-ref]', interactive.content)
        self.assertIn("[frame 1 unavailable]", interactive.content)
        self.assertNotIn('heading "After frame"', interactive.content)
        self.assertEqual({"@e1": child_target}, interactive.refs)

    async def test_bounds_publish_only_visible_refs_and_reserve_hidden_numbers(
        self,
    ) -> None:
        first = object()
        second = object()
        page = ObservationPage(
            "https://example.test/",
            ObservationDocument(
                (
                    ObservationNode("button", "First", target=first, interactive=True),
                    ObservationNode(
                        "button", "ref=e2", target=second, interactive=True
                    ),
                )
            ),
        )
        engine = ObservationEngine(InMemoryObservationAdapter(page), snapshot_bytes=75)

        bounded = await engine.snapshot("workspace-1", "tab-1")
        next_observation = await engine.snapshot("workspace-1", "tab-1")

        self.assertEqual({"@e1": first}, bounded.refs)
        self.assertTrue(bounded.truncated)
        self.assertNotIn('button "ref=e2"', bounded.content)
        self.assertEqual({"@e1": first}, next_observation.refs)
        self.assertEqual(first, engine.resolve("workspace-1", "tab-1", "@e1"))
        for hidden in ("@e2", "@e3"):
            with self.assertRaises(ObservationEngineError) as caught:
                engine.resolve("workspace-1", "tab-1", hidden)
            self.assertEqual("not_found", caught.exception.code)

    async def test_snapshot_uses_shared_line_and_utf8_output_bound(self) -> None:
        page = ObservationPage(
            "https://example.test/",
            ObservationDocument((ObservationNode("text", "éééé"),)),
        )
        engine = ObservationEngine(InMemoryObservationAdapter(page), snapshot_bytes=45)

        result = await engine.prepare_snapshot("workspace-1", "tab-1")

        self.assertEqual(
            '[tab=tab-1 url="https://example.test/"]\n',
            result.content,
        )
        self.assertEqual(len(result.content.encode("utf-8")), result.returned_bytes)
        self.assertGreater(result.total_bytes, result.returned_bytes)
        self.assertTrue(result.truncated)

    async def test_overlong_first_snapshot_line_returns_no_partial_line_or_ref(
        self,
    ) -> None:
        target = object()
        page = ObservationPage(
            f"https://example.test/{'x' * 20_000}",
            ObservationDocument(
                (ObservationNode("button", "Save", target=target, interactive=True),)
            ),
        )
        engine = ObservationEngine(InMemoryObservationAdapter(page))

        result = await engine.prepare_snapshot("workspace-1", "tab-1")

        self.assertEqual("", result.content)
        self.assertEqual(0, result.returned_bytes)
        self.assertGreater(result.total_bytes, result.returned_bytes)
        self.assertEqual({}, result.refs)

    async def test_bounded_adapter_collection_keeps_observed_only_matches(self) -> None:
        first = object()
        second = object()
        adapter = InMemoryObservationAdapter()
        adapter.find_results[(ObservationLookupKind.TEXT, "match", None)] = (
            ObservationMatch("button", "Observed only"),
            ObservationMatch("button", "First", first),
            ObservationMatch("button", "Second", second),
        )

        matches = await adapter.find(
            "tab-1", ObservationLookupKind.TEXT, "match", limit=2
        )

        self.assertEqual(
            ("Observed only", "First", "Second"),
            tuple(match.name for match in matches),
        )
        self.assertIsNone(matches[0].target)
        self.assertIs(first, matches[1].target)
        self.assertIs(second, matches[2].target)

    async def test_find_reports_has_more_and_hints_adapter_with_n_plus_one(
        self,
    ) -> None:
        first = object()
        second = object()
        third = object()
        adapter = InMemoryObservationAdapter()
        adapter.find_results[(ObservationLookupKind.TEXT, "match", None)] = (
            ObservationMatch("link", "first", first),
            ObservationMatch("link", "second", second),
            ObservationMatch("link", "third", third),
        )
        engine = ObservationEngine(adapter)

        result = await engine.find(
            "workspace-1", "tab-1", ObservationLookupKind.TEXT, "match", limit=2
        )

        self.assertEqual(
            (
                {"ref": "@e1", "role": "link", "name": "first", "text": None},
                {"ref": "@e2", "role": "link", "name": "second", "text": None},
            ),
            result.matches,
        )
        self.assertTrue(result.has_more)
        self.assertEqual(
            [("tab-1", ObservationLookupKind.TEXT, "match", None, 3)],
            adapter.find_calls,
        )
        self.assertEqual({"@e1": first, "@e2": second}, result.refs)

    async def test_text_find_rows_carry_an_excerpt_around_the_first_match(
        self,
    ) -> None:
        before = " ".join(f"lead{index}" for index in range(30))
        after = " ".join(f"tail{index}" for index in range(30))
        adapter = InMemoryObservationAdapter()
        adapter.set_matches(
            ObservationLookupKind.TEXT,
            "Price",
            (
                ObservationMatch("listitem", None, object(), "Price 9"),
                ObservationMatch(
                    "paragraph", None, object(), f"{before}\n  Price: 12 EUR  {after}"
                ),
                ObservationMatch("button", "Buy", object(), "Buy at this price"),
                ObservationMatch("generic", None, object()),
            ),
        )
        engine = ObservationEngine(adapter)

        result = await engine.find(
            "workspace-1", "tab-1", ObservationLookupKind.TEXT, "Price"
        )

        texts = [row["text"] for row in result.matches]
        self.assertEqual("Price 9", texts[0])
        excerpt = cast("str", texts[1])
        self.assertTrue(excerpt.startswith("…lead"))
        self.assertTrue(excerpt.endswith("…"))
        self.assertIn(" Price: 12 EUR tail0 ", excerpt)
        self.assertNotIn("lead0 ", excerpt)
        self.assertLessEqual(
            len(excerpt), len("Price") + 2 * FIND_TEXT_CONTEXT_CHARS + 2
        )
        for word in excerpt.strip("…").split(" "):
            self.assertIn(word, f"{before} Price: 12 EUR {after}".split(" "))
        self.assertEqual("Buy at this price", texts[2])
        self.assertIsNone(texts[3])

    async def test_role_and_label_rows_have_no_text_column(self) -> None:
        adapter = InMemoryObservationAdapter()
        for kind in (ObservationLookupKind.ROLE, ObservationLookupKind.LABEL):
            adapter.set_matches(
                kind, "query", (ObservationMatch("button", "Save", object(), "Save"),)
            )
        engine = ObservationEngine(adapter)

        for kind in (ObservationLookupKind.ROLE, ObservationLookupKind.LABEL):
            with self.subTest(kind=kind):
                result = await engine.find("workspace-1", "tab-1", kind, "query")
                self.assertEqual(
                    (
                        {
                            "ref": result.matches[0]["ref"],
                            "role": "button",
                            "name": "Save",
                        },
                    ),
                    result.matches,
                )

    async def test_find_projects_urls_from_exact_targets_and_keeps_nulls(self) -> None:
        first = object()
        second = object()
        adapter = InMemoryObservationAdapter(
            url_results={first: "https://example.test/first", second: None}
        )
        adapter.find_results[(ObservationLookupKind.ROLE, "link", None)] = (
            ObservationMatch("link", "First", first),
            ObservationMatch("link", None, second),
        )
        engine = ObservationEngine(adapter)

        result = await engine.find(
            "workspace-1", "tab-1", ObservationLookupKind.ROLE, "link", with_url=True
        )

        self.assertEqual(
            (
                {
                    "ref": "@e1",
                    "role": "link",
                    "name": "First",
                    "url": "https://example.test/first",
                },
                {"ref": "@e2", "role": "link", "name": None, "url": None},
            ),
            result.matches,
        )
        self.assertEqual(
            [("tab-1", first), ("tab-1", second)], adapter.resolve_url_calls
        )
        self.assertFalse(result.has_more)

    async def test_find_url_failure_preserves_refs_and_consumes_reserved_numbers(
        self,
    ) -> None:
        first = object()
        replacement = object()
        adapter = InMemoryObservationAdapter(
            matches={
                (ObservationLookupKind.ROLE, "link", None): (
                    ObservationMatch("link", "First", first),
                )
            },
            url_results={first: "https://example.test/first", replacement: None},
        )
        engine = ObservationEngine(adapter)
        await engine.find("workspace-1", "tab-1", ObservationLookupKind.ROLE, "link")

        adapter.find_results[(ObservationLookupKind.ROLE, "link", None)] = (
            ObservationMatch("link", "Replacement", replacement),
        )
        adapter.resolve_url_failure = ObservationAdapterFailure.TRANSPORT
        with self.assertRaises(ObservationEngineError) as caught:
            await engine.find(
                "workspace-1",
                "tab-1",
                ObservationLookupKind.ROLE,
                "link",
                with_url=True,
            )

        self.assertEqual("browser_crashed", caught.exception.code)
        self.assertIs(first, engine.resolve("workspace-1", "tab-1", "@e1"))
        adapter.resolve_url_failure = None
        next_result = await engine.find(
            "workspace-1", "tab-1", ObservationLookupKind.ROLE, "link", with_url=True
        )
        self.assertEqual("@e3", next_result.matches[0]["ref"])

    async def test_find_url_output_obeys_hard_ceiling_before_publication(
        self,
    ) -> None:
        first = object()
        oversized = object()
        adapter = InMemoryObservationAdapter(
            matches={
                (ObservationLookupKind.ROLE, "link", None): (
                    ObservationMatch("link", "First", first),
                )
            },
            url_results={first: "https://example.test/first"},
        )
        engine = ObservationEngine(adapter)
        await engine.find("workspace-1", "tab-1", ObservationLookupKind.ROLE, "link")

        adapter.find_results[(ObservationLookupKind.ROLE, "link", None)] = (
            ObservationMatch("link", "Oversized", oversized),
        )
        adapter.url_results[oversized] = "https://example.test/" + "x" * (
            HARD_OUTPUT_BYTES
        )
        with self.assertRaises(ObservationEngineError) as caught:
            await engine.find(
                "workspace-1",
                "tab-1",
                ObservationLookupKind.ROLE,
                "link",
                limit=1,
                with_url=True,
            )

        self.assertEqual("output_too_large", caught.exception.code)
        self.assertIs(first, engine.resolve("workspace-1", "tab-1", "@e1"))

    async def test_find_preserves_adapter_order_bounds_rows_and_publishes_returned_refs(
        self,
    ) -> None:
        first = object()
        second = object()
        third = object()
        adapter = InMemoryObservationAdapter()
        adapter.find_results[(ObservationLookupKind.TEXT, "match", None)] = (
            ObservationMatch("link", "third", third),
            ObservationMatch("link", "first", first),
            ObservationMatch("link", "second", second),
        )
        engine = ObservationEngine(adapter)

        result = await engine.find(
            "workspace-1", "tab-1", ObservationLookupKind.TEXT, "match", limit=2
        )

        self.assertEqual(
            (
                {"ref": "@e1", "role": "link", "name": "third", "text": None},
                {"ref": "@e2", "role": "link", "name": "first", "text": None},
            ),
            result.matches,
        )
        self.assertTrue(result.has_more)
        self.assertFalse(hasattr(result, "truncated"))
        self.assertFalse(hasattr(result, "total_items"))
        self.assertEqual({"@e1": third, "@e2": first}, result.refs)
        with self.assertRaises(ObservationEngineError) as caught:
            engine.resolve("workspace-1", "tab-1", "@e3")
        self.assertEqual("not_found", caught.exception.code)

    async def test_targetless_find_matches_are_omitted_without_consuming_ref_numbers(
        self,
    ) -> None:
        first = object()
        second = object()
        hidden_target = object()
        next_target = object()
        adapter = InMemoryObservationAdapter(
            ObservationPage(
                "https://example.test/",
                ObservationDocument(
                    (
                        ObservationNode("button", "First", target=first),
                        ObservationNode("button", "Observed only"),
                        ObservationNode("button", None, target=second),
                        ObservationNode("button", "Hidden", target=hidden_target),
                        ObservationNode("link", "Next", target=next_target),
                    )
                ),
            )
        )
        engine = ObservationEngine(adapter)

        result = await engine.find(
            "workspace-1", "tab-1", ObservationLookupKind.ROLE, "button", limit=2
        )

        self.assertEqual(
            (
                {"ref": "@e1", "role": "button", "name": "First"},
                {"ref": "@e2", "role": "button", "name": None},
            ),
            result.matches,
        )
        self.assertTrue(result.has_more)
        self.assertFalse(hasattr(result, "truncated"))
        self.assertEqual({"@e1": first, "@e2": second}, result.refs)

        next_result = await engine.find(
            "workspace-1", "tab-1", ObservationLookupKind.ROLE, "link"
        )

        self.assertEqual(
            ({"ref": "@e4", "role": "link", "name": "Next"},),
            next_result.matches,
        )
        self.assertEqual({"@e4": next_target}, next_result.refs)

    async def test_empty_named_find_lists_close_names_of_the_same_role(
        self,
    ) -> None:
        adapter = InMemoryObservationAdapter(
            ObservationPage(
                "https://example.test/",
                ObservationDocument(
                    (
                        ObservationNode("button", "Theme Custom", target=object()),
                        ObservationNode("button", "Publish", target=object()),
                        ObservationNode("link", "Theme", target=object()),
                        ObservationNode("button", "Themes"),
                    )
                ),
            )
        )
        engine = ObservationEngine(adapter)

        missing = await engine.prepare_find(
            "workspace-1", "tab-1", ObservationLookupKind.ROLE, "button", name="Theme"
        )
        found = await engine.prepare_find(
            "workspace-1", "tab-1", ObservationLookupKind.ROLE, "button", name="Publish"
        )

        self.assertEqual((), missing.matches)
        self.assertEqual({}, missing.refs)
        self.assertEqual(("Themes", "Theme Custom"), missing.near_names)
        self.assertEqual((), found.near_names)
        self.assertEqual(["@e1"], list(found.refs))

    async def test_name_mismatch_rows_never_receive_refs(self) -> None:
        adapter = InMemoryObservationAdapter()
        adapter.find_results[(ObservationLookupKind.ROLE, "button", "Theme")] = (
            ObservationMatch("button", "Theme Custom", object(), name_mismatch=True),
        )
        engine = ObservationEngine(adapter)

        result = await engine.prepare_find(
            "workspace-1", "tab-1", ObservationLookupKind.ROLE, "button", name="Theme"
        )

        self.assertEqual((), result.matches)
        self.assertEqual({}, result.refs)
        self.assertEqual(("Theme Custom",), result.near_names)

    def test_near_names_rank_containing_names_first_and_stop_at_five(self) -> None:
        names = (
            "Save",
            "Thyme",
            "Custom  THEME",
            "Theme Custom",
            "Theme Custom",
            "Theme 1",
            "Theme 22",
            "Theme 333",
            "Theme 4444",
        )

        self.assertEqual(
            ("Theme 1", "Theme 22", "Theme 333", "Theme 4444", "Custom  THEME"),
            near_names("theme", names),
        )
        self.assertEqual(("Thyme",), near_names("theme", ("Save", "Thyme")))
        self.assertEqual(
            ("Theme Custom",), near_names("theme", ("Theme Custom", "Theme Custom"))
        )
        self.assertEqual(("Theme",), near_names("Theme Custom", ("Theme", "Them")))
        self.assertEqual((), near_names("  ", names))

    async def test_replacement_and_detachment_keep_exact_ref_identity(self) -> None:
        old = object()
        replacement = object()
        adapter = InMemoryObservationAdapter()
        adapter.find_results[(ObservationLookupKind.ROLE, "button", None)] = (
            ObservationMatch("button", "Save", old),
        )
        engine = ObservationEngine(adapter)
        await engine.find("workspace-1", "tab-1", ObservationLookupKind.ROLE, "button")
        adapter.find_results[(ObservationLookupKind.ROLE, "button", None)] = (
            ObservationMatch("button", "Save", replacement),
        )

        replaced = await engine.find(
            "workspace-1", "tab-1", ObservationLookupKind.ROLE, "button"
        )

        self.assertIs(replacement, replaced.refs["@e2"])
        self.assertIs(replacement, engine.resolve("workspace-1", "tab-1", "@e2"))
        self.assertIs(old, engine.resolve("workspace-1", "tab-1", "@e1"))
        for target, public_ref in ((old, "@e1"), (replacement, "@e2")):
            engine.expire_target("workspace-1", "tab-1", target)
            with self.assertRaises(ObservationEngineError) as caught:
                engine.resolve("workspace-1", "tab-1", public_ref)
            self.assertEqual("stale_ref", caught.exception.code)

    async def test_failed_and_empty_finds_preserve_refs(
        self,
    ) -> None:
        target = object()
        adapter = InMemoryObservationAdapter()
        adapter.find_results[(ObservationLookupKind.TEXT, "save", None)] = (
            ObservationMatch("button", "Save", target),
        )
        engine = ObservationEngine(adapter)
        await engine.find("workspace-1", "tab-1", ObservationLookupKind.TEXT, "save")
        adapter.find_failure = ObservationAdapterFailure.TRANSPORT

        with self.assertRaises(ObservationEngineError) as caught:
            await engine.find(
                "workspace-1", "tab-1", ObservationLookupKind.TEXT, "save"
            )

        self.assertEqual("browser_crashed", caught.exception.code)
        self.assertIs(target, engine.resolve("workspace-1", "tab-1", "@e1"))
        adapter.find_failure = None
        adapter.find_results[(ObservationLookupKind.TEXT, "missing", None)] = ()
        await engine.find("workspace-1", "tab-1", ObservationLookupKind.TEXT, "missing")
        self.assertIs(target, engine.resolve("workspace-1", "tab-1", "@e1"))

    async def test_malformed_capture_is_sanitized_and_preserves_prior_refs(
        self,
    ) -> None:
        target = object()
        adapter = InMemoryObservationAdapter(
            ObservationPage(
                "https://example.test/",
                ObservationDocument(
                    (
                        ObservationNode(
                            "button", "Save", target=target, interactive=True
                        ),
                    )
                ),
            )
        )
        engine = ObservationEngine(adapter)
        await engine.snapshot("workspace-1", "tab-1")
        adapter.set_page("tab-1", cast(ObservationPage, object()))

        with self.assertRaises(ObservationEngineError) as caught:
            await engine.snapshot("workspace-1", "tab-1")

        self.assertEqual("observation_failed", caught.exception.code)
        self.assertEqual(
            "captured observation data was malformed", caught.exception.detail
        )
        self.assertNotIn("object at", caught.exception.detail)
        self.assertIs(target, engine.resolve("workspace-1", "tab-1", "@e1"))

    async def test_lifecycle_change_prevents_publication(self) -> None:
        target = object()
        adapter = InMemoryObservationAdapter(
            ObservationPage(
                "https://example.test/",
                ObservationDocument(
                    (
                        ObservationNode(
                            "button", "Save", target=target, interactive=True
                        ),
                    )
                ),
            )
        )
        entered = asyncio.Event()
        release = asyncio.Event()

        class GatedAdapter(InMemoryObservationAdapter):
            async def capture(
                self, tab_id: str, *, target: object | None = None
            ) -> ObservationPage:
                entered.set()
                await release.wait()
                return await super().capture(tab_id, target=target)

        gated = GatedAdapter(adapter.pages)
        engine = ObservationEngine(gated)
        task = asyncio.create_task(engine.snapshot("workspace-1", "tab-1"))
        await entered.wait()
        engine.invalidate_tab("workspace-1", "tab-1")
        release.set()

        with self.assertRaises(ObservationEngineError) as caught:
            await task

        self.assertEqual("browser_state_changed", caught.exception.code)
        self.assertEqual({}, engine.active_refs("workspace-1", "tab-1"))

    async def test_driver_reexports_neutral_types_and_keeps_observation_seam(
        self,
    ) -> None:
        from live_web.observation import (
            ObservationDocument,
            ObservationFrame,
            ObservationMatch,
            ObservationNode,
            ObservationPage,
        )

        self.assertIs(ObservationNode, DriverAccessibilityNode)
        self.assertIs(ObservationDocument, DriverSnapshotDocument)
        self.assertIs(ObservationFrame, DriverChildFrameSnapshot)
        self.assertIs(ObservationPage, DriverPageSnapshot)
        self.assertIs(ObservationMatch, DriverElementMatch)
        self.assertIn("capture", SemanticDriver.__dict__)
        self.assertIn("find", SemanticDriver.__dict__)

    async def test_adapter_seam_has_no_presentation_options(self) -> None:
        capture = inspect.signature(ObservationAdapter.capture)
        find = inspect.signature(ObservationAdapter.find)

        self.assertNotIn("interactive_only", capture.parameters)
        self.assertNotIn("full", capture.parameters)
        self.assertIn("limit", find.parameters)
        self.assertIn("resolve_url", ObservationAdapter.__dict__)
        self.assertNotIn("interactive_only", find.parameters)

    async def test_in_memory_find_reports_closed_failures(self) -> None:
        adapter = InMemoryObservationAdapter(
            ObservationPage(
                "https://example.test/",
                ObservationDocument((cast(ObservationNode, object()),)),
            )
        )

        for kind in (cast("ObservationLookupKind", "unknown"),):
            with self.subTest(kind=kind):
                with self.assertRaises(ObservationAdapterError) as caught:
                    await adapter.find("tab-1", kind, "value")
                self.assertEqual(
                    ObservationAdapterFailure.MALFORMED_CAPTURE,
                    caught.exception.failure,
                )

        with self.assertRaises(ObservationAdapterError) as caught:
            await adapter.find("tab-1", ObservationLookupKind.ROLE, "button")
        self.assertEqual(
            ObservationAdapterFailure.MALFORMED_CAPTURE, caught.exception.failure
        )

    async def test_closed_adapter_failures_map_to_closed_engine_codes(self) -> None:
        expected = {
            ObservationAdapterFailure.TRANSPORT: "browser_crashed",
            ObservationAdapterFailure.ACCESSIBILITY_CAPTURE: "observation_failed",
            ObservationAdapterFailure.MALFORMED_CAPTURE: "observation_failed",
            ObservationAdapterFailure.TARGET_DETACHED: "stale_ref",
            ObservationAdapterFailure.BROWSER_PAGE: "browser_page",
        }

        for failure, code in expected.items():
            adapter = InMemoryObservationAdapter()
            adapter.capture_failure = failure
            with self.subTest(failure=failure):
                with self.assertRaises(ObservationEngineError) as caught:
                    await ObservationEngine(adapter).snapshot("workspace-1", "tab-1")
                self.assertEqual(code, caught.exception.code)
                self.assertNotIsInstance(caught.exception, ProtocolError)

    def test_a_browser_page_reaches_the_caller_with_its_own_code(self) -> None:
        error = Broker._protocol_error_for_observation(
            ObservationEngineError("browser_page", BROWSER_PAGE_DETAIL)
        )

        self.assertEqual(
            ("browser_page", BROWSER_PAGE_DETAIL), (error.code, error.detail)
        )

    async def test_untyped_adapter_failures_are_sanitized(self) -> None:
        class BrokenAdapter:
            async def capture(
                self, tab_id: str, *, target: object | None = None
            ) -> ObservationPage:
                raise ProtocolError("browser_crashed", "engine secret and page data")

            async def find(
                self,
                tab_id: str,
                kind: ObservationLookupKind,
                query: str,
                *,
                name: str | None = None,
                limit: int | None = None,
            ) -> tuple[ObservationMatch, ...]:
                return ()

            async def resolve_url(self, tab_id: str, *, target: object) -> str | None:
                raise NotImplementedError

            async def same_elements(
                self, tab_id: str, known: Sequence[object], found: Sequence[object]
            ) -> tuple[int | None, ...]:
                raise NotImplementedError

        with self.assertRaises(ObservationEngineError) as caught:
            await ObservationEngine(BrokenAdapter()).snapshot("workspace-1", "tab-1")

        self.assertEqual("observation_failed", caught.exception.code)
        self.assertNotIn("engine secret", str(caught.exception))
        self.assertIsNone(caught.exception.__cause__)

    async def test_adapter_failures_are_closed_and_not_protocol_errors(self) -> None:
        error = ObservationAdapterError(ObservationAdapterFailure.TRANSPORT)

        self.assertNotIsInstance(error, ProtocolError)
        self.assertEqual(ObservationAdapterFailure.TRANSPORT, error.failure)
        with self.assertRaises(ObservationEngineError) as caught:
            adapter = InMemoryObservationAdapter()
            adapter.capture_failure = ObservationAdapterFailure.TRANSPORT
            await ObservationEngine(adapter).snapshot("workspace-1", "tab-1")
        self.assertEqual("browser_crashed", caught.exception.code)


if __name__ == "__main__":
    unittest.main()
