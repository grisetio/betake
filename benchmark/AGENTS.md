# benchmark

- Each harness is a module: `python -m benchmark`, `python -m benchmark.engine`, and `python -m benchmark.viewbench`. Each lists its commands with `--help`.
- `devenv shell -- uv run python -m unittest discover -s tests -p 'test_benchmark_*.py'` runs this area's suites.
- A harness reaches betake only through the binaries `BETAKE_BIN` and `BETAKE_BROKER_BIN` name; `BETAKE_BIN` has no default, and `BETAKE_BROKER_BIN` defaults to the project's `betake-broker`; `binaries` in `benchmark/binaries.py` resolves them. `tests/test_benchmark_boundary.py` fails when a module here imports `betake` or a harness cannot start without it.
- What a harness must know about betake it holds as data, and that suite pins the data against the broker and driver. Run it with `BETAKE_WRITE_ENGINE_LAUNCH` set to 1 to record `fixtures/engine/launch-identity.json` again.
- Give a run its own data, runtime, and socket paths, never the managed install, and keep its results outside the tracked tree. Guard a new harness with `refuse_managed_paths` and `results_outside_tree`.
