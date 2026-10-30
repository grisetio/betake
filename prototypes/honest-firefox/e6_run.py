from __future__ import annotations

import argparse
import sys
from collections.abc import Sequence
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[1])]

import honest
from e6_patches import identity_from_reference

TOOLS = ("efficiency", "input")


def configure(reference: Path | None, apz: bool) -> None:
    if apz:
        honest.HEADLESS_INPUT_PREFS.clear()
    if reference is not None:
        identity = identity_from_reference(reference)
        honest.LAUNCH_ENV.update(identity.environment())
        honest.HEADLESS_INPUT_PREFS.update(identity.prefs())


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="e6_run")
    parser.add_argument("tool", choices=TOOLS)
    parser.add_argument(
        "--reference", type=Path, help="capture whose machine values form the identity"
    )
    parser.add_argument("--apz", choices=("on", "off"), default="on")
    arguments, rest = parser.parse_known_args(sys.argv[1:] if argv is None else argv)
    configure(arguments.reference, arguments.apz == "on")
    if arguments.tool == "efficiency":
        import e9_efficiency

        return e9_efficiency.main(rest)
    import e2b_input

    return e2b_input.main(rest)


if __name__ == "__main__":
    raise SystemExit(main())
