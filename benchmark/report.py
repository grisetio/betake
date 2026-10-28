from __future__ import annotations

from collections.abc import Mapping, Sequence

COLUMNS = (
    "Task",
    "Success",
    "Tool calls",
    "Model calls",
    "Prompt tokens",
    "Cache reads",
    "Output tokens",
    "Time (s)",
    "Bypasses",
    "Wrong picks",
)


def _pi(result: Mapping[str, object]) -> Mapping[str, int]:
    value = result["pi"]
    assert isinstance(value, dict)
    return value


def _picks(value: object) -> str:
    return "-" if value is None else str(value)


def _total_picks(results: Sequence[Mapping[str, object]]) -> int | None:
    counted = [
        value for result in results if type(value := result.get("wrong_picks")) is int
    ]
    return sum(counted) if counted else None


def summary_rows(results: Sequence[Mapping[str, object]]) -> list[list[str]]:
    rows = [
        [
            str(result["task"]),
            "yes" if result["success"] else "no",
            str(_pi(result)["tool_calls"]),
            str(_pi(result)["model_calls"]),
            str(_pi(result)["prompt_tokens"]),
            str(_pi(result)["cache_read_tokens"]),
            str(_pi(result)["output_tokens"]),
            f"{float(str(result['wall_seconds'])):.1f}",
            str(_pi(result)["bypass_count"]),
            _picks(result.get("wrong_picks")),
        ]
        for result in results
    ]
    passed = sum(1 for result in results if result["success"])
    rows.append(
        [
            f"total ({passed}/{len(results)} succeeded)",
            f"{passed}/{len(results)}",
            str(sum(_pi(result)["tool_calls"] for result in results)),
            str(sum(_pi(result)["model_calls"] for result in results)),
            str(sum(_pi(result)["prompt_tokens"] for result in results)),
            str(sum(_pi(result)["cache_read_tokens"] for result in results)),
            str(sum(_pi(result)["output_tokens"] for result in results)),
            f"{sum(float(str(result['wall_seconds'])) for result in results):.1f}",
            str(sum(_pi(result)["bypass_count"] for result in results)),
            _picks(_total_picks(results)),
        ]
    )
    return rows


def markdown_table(results: Sequence[Mapping[str, object]]) -> str:
    lines = [
        "| " + " | ".join(COLUMNS) + " |",
        "| " + " | ".join("---" for _ in COLUMNS) + " |",
    ]
    lines.extend("| " + " | ".join(row) + " |" for row in summary_rows(results))
    return "\n".join(lines)


def render_summary(document: Mapping[str, object]) -> str:
    skill = document["skill"]
    assert isinstance(skill, dict)
    results = document["results"]
    assert isinstance(results, list)
    header = (
        f"Model: {document['model']}\n"
        f"Skill: {skill['path']} ({skill['revision']})\n"
        f"Started: {document['started_at']}\n"
    )
    return header + "\n" + markdown_table(results)
