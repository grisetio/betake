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


FRICTION_COLUMNS = (
    "Task",
    "Success",
    "betake calls",
    "browser_state_changed (seen/broker)",
    "stale_ref (seen/broker)",
    "stderr discarded",
    "output cut",
    "sleeps between",
    "download listings between",
    "point clicks",
    "snapshots",
    "betake wait",
    "betake logs",
    "Time (s)",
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


def _broker_count(result: Mapping[str, object], code: str) -> int:
    trace = result.get("trace")
    codes = trace.get("error_codes") if isinstance(trace, dict) else None
    count = codes.get(code, 0) if isinstance(codes, dict) else 0
    return count if type(count) is int else 0


def friction_rows(results: Sequence[Mapping[str, object]]) -> list[list[str]]:
    rows = []
    for result in results:
        friction = result.get("friction")
        if not isinstance(friction, dict):
            continue
        rows.append(
            [
                str(result["task"]),
                "yes" if result["success"] else "no",
                str(friction["betake_calls"]),
                f"{friction['refused_browser_state_changed']}/"
                f"{_broker_count(result, 'browser_state_changed')}",
                f"{friction['refused_stale_ref']}/{_broker_count(result, 'stale_ref')}",
                str(friction["stderr_discarded"]),
                str(friction["output_cut"]),
                str(friction["sleeps_between"]),
                str(friction["download_listings_between"]),
                str(friction["point_clicks"]),
                str(friction["snapshots"]),
                str(friction["waits"]),
                str(friction["log_reads"]),
                f"{float(str(result['wall_seconds'])):.1f}",
            ]
        )
    return rows


def friction_table(results: Sequence[Mapping[str, object]]) -> str:
    rows = friction_rows(results)
    if not rows:
        return ""
    lines = [
        "| " + " | ".join(FRICTION_COLUMNS) + " |",
        "| " + " | ".join("---" for _ in FRICTION_COLUMNS) + " |",
    ]
    lines.extend("| " + " | ".join(row) + " |" for row in rows)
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
    friction = friction_table(results)
    return (
        header
        + "\n"
        + markdown_table(results)
        + ("\n\n" + friction if friction else "")
    )
