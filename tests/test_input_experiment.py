from __future__ import annotations

import importlib.util
import random
import unittest

DISCRIMINATOR = importlib.util.find_spec("sklearn") is not None


def _examples(shift: float, seed: int):
    from benchmark.input.experiment import Example

    rng = random.Random(seed)
    examples = []
    for group in range(12):
        label = 1 if group < 4 else 0
        for _ in range(40):
            value = rng.gauss(shift * label, 1.0)
            examples.append(
                Example(
                    label,
                    f"g{group}",
                    {"a": value, "b": rng.gauss(0, 1)},
                    [[value, 0.0]] * 3,
                )
            )
    return examples


@unittest.skipUnless(DISCRIMINATOR, "needs the input-discriminator dependency group")
class EvaluateTests(unittest.TestCase):
    def test_separable_classes_score_near_one(self) -> None:
        from benchmark.input.experiment import evaluate

        result = evaluate(
            _examples(4.0, 1),
            ("a", "b"),
            (),
            ("a",),
            epochs=0,
            seed=1,
            importance=False,
        )

        best, univariate = result["best_behavioural"], result["univariate"]
        assert isinstance(best, dict) and isinstance(univariate, list)
        self.assertGreater(best["auc"], 0.95)
        self.assertEqual(univariate[0]["feature"], "a")

    def test_identical_classes_score_near_chance(self) -> None:
        from benchmark.input.experiment import evaluate

        result = evaluate(
            _examples(0.0, 2),
            ("a", "b"),
            (),
            ("a",),
            epochs=0,
            seed=2,
            importance=False,
        )

        models = result["models"]
        assert isinstance(models, dict)
        self.assertLess(abs(models["boosting"]["auc"] - 0.5), 0.1)

    def test_distance_matching_follows_the_agent_histogram(self) -> None:
        from benchmark.input.experiment import _distance_matched
        from benchmark.input.traces import Hop

        def hop(distance: float) -> Hop:
            return Hop(
                "t",
                "g",
                (0.0, 1.0, 2.0),
                (0.0, distance / 2, distance),
                (0.0, 0.0, 0.0),
                3.0,
                4.0,
            )

        agent = [hop(100 + i) for i in range(50)]
        humans = [hop(50 + 5 * i) for i in range(400)]
        matched = _distance_matched(agent, humans, random.Random(3))

        self.assertTrue(all(90 <= h.distance <= 160 for h in matched))
