# boundary

- Cases here judge any betake binary from outside, so no module here imports `betake`; `boundary/test_isolation.py` fails if one does.
- `boundary/cli/` holds the CLI cases. The runner starts the binary `BETAKE_BIN` names, or the project's Python `betake` when it is unset, with `BETAKE_SOCKET_PATH` at a scripted fake broker, and compares stdout, stderr, the exit code and every message the binary sent.
- Each help topic is a case, and the binary's hello must carry the hash of `boundary/cli/skill.md`. `tests/test_boundary_expectations.py` fails when a help case or that skill differs from what the Python registry generates, and names the command that rewrites it.
