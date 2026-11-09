from __future__ import annotations

import math
import unittest

from benchmark.switch.stats import (
    compare_ratio,
    compare_success,
    discordant_tasks,
    exact_mcnemar,
    geometric_mean,
    rule_of_three,
    sign_flip_p_greater,
    sign_flip_p_two_sided,
    wilson,
)

A = "camoufox"
B = "firefox-patched"


def outcomes(
    rows: dict[str, tuple[list[bool], list[bool]]],
) -> dict[str, dict[str, list[bool]]]:
    return {task: {A: first, B: second} for task, (first, second) in rows.items()}


class WilsonTests(unittest.TestCase):
    def test_matches_the_published_interval_for_a_known_case(self) -> None:
        low, high = wilson(8, 10)

        self.assertAlmostEqual(0.4902, low, places=3)
        self.assertAlmostEqual(0.9433, high, places=3)

    def test_stays_inside_zero_and_one_at_the_extremes(self) -> None:
        self.assertEqual(1.0, wilson(10, 10)[1])
        self.assertEqual(0.0, wilson(0, 10)[0])
        self.assertLess(wilson(10, 10)[0], 1.0)
        self.assertEqual((0.0, 1.0), wilson(0, 0))

    def test_rule_of_three_bounds_a_rate_never_seen(self) -> None:
        self.assertAlmostEqual(0.1, rule_of_three(30))
        self.assertEqual(1.0, rule_of_three(0))
        self.assertEqual(1.0, rule_of_three(2))


class SignFlipTests(unittest.TestCase):
    def test_exact_enumeration_gives_the_one_sided_tail(self) -> None:
        self.assertAlmostEqual(1 / 16, sign_flip_p_greater([1.0, 1.0, 1.0, 1.0]))
        self.assertAlmostEqual(1 / 8, sign_flip_p_two_sided([1.0, 1.0, 1.0, 1.0]))

    def test_zero_differences_never_reject(self) -> None:
        self.assertEqual(1.0, sign_flip_p_two_sided([0.0] * 10))
        self.assertEqual(1.0, sign_flip_p_greater([]))

    def test_large_samples_use_a_seeded_monte_carlo_that_repeats(self) -> None:
        values = [0.1 * (index % 3) for index in range(40)]

        first = sign_flip_p_two_sided(values)

        self.assertEqual(first, sign_flip_p_two_sided(values))
        self.assertLess(first, 0.01)


class SuccessComparisonTests(unittest.TestCase):
    def test_identical_saturated_tasks_are_non_inferior_at_the_margin(self) -> None:
        rows = {f"t{index}": ([True] * 3, [True] * 3) for index in range(30)}

        compared = compare_success(outcomes(rows), A, B)

        self.assertEqual(30, compared.tasks)
        self.assertEqual(0.0, compared.difference)
        self.assertTrue(compared.noninferior)
        self.assertEqual(1.0, compared.p_difference)

    def test_a_drop_beyond_the_margin_is_not_non_inferior(self) -> None:
        rows = {f"t{index}": ([True] * 3, [False] * 3) for index in range(5)}
        rows |= {f"s{index}": ([True] * 3, [True] * 3) for index in range(15)}

        compared = compare_success(outcomes(rows), A, B)

        self.assertAlmostEqual(-0.25, compared.difference)
        self.assertFalse(compared.noninferior)

    def test_a_small_drop_with_a_wide_interval_is_not_non_inferior(self) -> None:
        rows = {"t": ([True] * 3, [False] * 3)}
        rows |= {f"s{index}": ([True] * 3, [True] * 3) for index in range(19)}

        compared = compare_success(outcomes(rows), A, B)

        self.assertGreater(compared.difference, -0.10)
        self.assertLessEqual(compared.difference_interval[0], -0.10)
        self.assertFalse(compared.noninferior)

    def test_tasks_missing_an_engine_are_left_out_of_the_pairing(self) -> None:
        rows = outcomes({"t": ([True], [True])})
        rows["only"] = {A: [True]}

        self.assertEqual(1, compare_success(rows, A, B).tasks)

    def test_no_tasks_is_never_non_inferior(self) -> None:
        self.assertFalse(compare_success({}, A, B).noninferior)


class DiscordanceTests(unittest.TestCase):
    def test_lists_tasks_whose_rates_differ_in_either_direction(self) -> None:
        found = discordant_tasks(
            outcomes(
                {
                    "same": ([True, False, True], [True, True, False]),
                    "worse": ([True] * 3, [True, False, True]),
                    "better": ([False] * 3, [True, False, False]),
                }
            ),
            A,
            B,
        )

        self.assertEqual(["better", "worse"], [item.task for item in found])
        self.assertEqual([False, True], [item.candidate_worse for item in found])

    def test_compares_rates_across_unequal_trial_counts(self) -> None:
        found = discordant_tasks(
            outcomes({"extended": ([True] * 8, [True, True, True] + [True] * 5)}),
            A,
            B,
        )
        self.assertEqual([], found)
        found = discordant_tasks(
            {"x": {A: [True, False], B: [True, True, False, False]}}, A, B
        )
        self.assertEqual([], found)


class RatioTests(unittest.TestCase):
    def test_geometric_mean_refuses_non_positive_values(self) -> None:
        self.assertAlmostEqual(4.0, geometric_mean([2.0, 8.0]))
        with self.assertRaises(ValueError):
            geometric_mean([0.0, 1.0])

    def test_a_uniform_rise_shows_as_its_ratio_and_beyond_the_margin(self) -> None:
        values = {
            f"t{index}": {A: [100.0 * (index + 1)] * 3, B: [120.0 * (index + 1)] * 3}
            for index in range(10)
        }

        ratio = compare_ratio("prompt_tokens", values, A, B)

        self.assertAlmostEqual(1.2, ratio.ratio)
        self.assertTrue(ratio.beyond_margin)
        self.assertTrue(ratio.clearly_worse)
        self.assertAlmostEqual(1.2, ratio.interval[0])

    def test_a_rise_within_the_margin_is_recorded_but_not_flagged(self) -> None:
        values = {f"t{index}": {A: [10.0], B: [10.5]} for index in range(5)}

        ratio = compare_ratio("tool_calls", values, A, B)

        self.assertAlmostEqual(1.05, ratio.ratio)
        self.assertFalse(ratio.beyond_margin)

    def test_no_paired_values_gives_a_neutral_ratio(self) -> None:
        ratio = compare_ratio("tool_calls", {"t": {A: [1.0]}}, A, B)

        self.assertEqual((0, 1.0), (ratio.tasks, ratio.ratio))
        self.assertFalse(ratio.beyond_margin)


class McNemarTests(unittest.TestCase):
    def test_exact_two_sided_binomial_on_discordant_pairs(self) -> None:
        self.assertEqual(1.0, exact_mcnemar(0, 0))
        self.assertAlmostEqual(2 / 2**4, exact_mcnemar(0, 4))
        self.assertAlmostEqual(1.0, exact_mcnemar(2, 2))
        self.assertTrue(math.isclose(exact_mcnemar(1, 5), exact_mcnemar(5, 1)))


if __name__ == "__main__":
    unittest.main()
