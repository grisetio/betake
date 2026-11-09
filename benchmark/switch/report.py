from __future__ import annotations

from collections.abc import Mapping
from typing import cast

from benchmark.switch.analysis import Analysis
from benchmark.switch.arms import BASELINE, CANDIDATE
from benchmark.switch.decision import RULE, Explanations


def _rate(row: Mapping[str, object]) -> str:
    low, high = cast("tuple[float, float]", row["interval"])
    return f"{row['passed']}/{row['trials']} ({low:.2f}–{high:.2f})"


def render(
    analysis: Analysis, manifest: Mapping[str, object], explanations: Explanations
) -> str:
    lines = ["# Engine-switch benchmark", ""]
    arms = cast("Mapping[str, Mapping[str, object]]", manifest.get("arms", {}))
    for engine, record in arms.items():
        lines.append(
            f"- {engine}: {record.get('version')}"
            + (f" ({record.get('build_id')})" if record.get("build_id") else "")
        )
    for key in ("commit", "skill", "models"):
        if key in manifest:
            lines.append(f"- {key}: {manifest[key]}")
    lines += [
        "",
        "## Agentic trials",
        "",
        (
            f"| Harness | {BASELINE.value} | {CANDIDATE.value} | Tool failures | "
            "Tool faults | Difference | Non-inferior |"
        ),
        "| --- | --- | --- | --- | --- | --- | --- |",
    ]
    for harness, row in analysis.harness_rows.items():
        success = analysis.successes[harness]
        first = cast("Mapping[str, object]", row[BASELINE.value])
        second = cast("Mapping[str, object]", row[CANDIDATE.value])
        low, high = success.difference_interval
        lines.append(
            f"| {harness} | {_rate(first)} | {_rate(second)} | "
            f"{first['tool_failures']} / {second['tool_failures']} | "
            f"{first['tool_faults']} / {second['tool_faults']} | "
            f"{success.difference:+.3f} ({low:+.3f}–{high:+.3f}) | "
            f"{'yes' if success.noninferior else 'no'} |"
        )
    lines += [
        "",
        "## Efficiency, candidate over baseline, passed trials",
        "",
        "| Harness | Metric | Tasks | Ratio | Interval |",
        "| --- | --- | --- | --- | --- |",
    ]
    for harness, ratios in analysis.ratios.items():
        for ratio in ratios:
            lines.append(
                f"| {harness} | {ratio.metric} | {ratio.tasks} | {ratio.ratio:.3f} | "
                f"{ratio.interval[0]:.3f}–{ratio.interval[1]:.3f} |"
            )
    lines += ["", "## Gates", "", RULE[0].upper() + RULE[1:] + ".", ""]
    for gate in analysis.decision.gates:
        lines.append(f"{gate.number}. **{gate.name}**: {gate.state.value}")
        if gate.note:
            lines.append(f"   - {gate.note}")
        for finding in gate.findings:
            cause = explanations.causes.get(finding.key)
            lines.append(
                f"   - `{finding.key}` {finding.summary}: "
                + (cause if cause else "**unexplained**")
            )
    lines += ["", f"**Verdict:** {analysis.decision.verdict}", ""]
    return "\n".join(lines)
