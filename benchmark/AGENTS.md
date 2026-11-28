# benchmark

- The harness is the module `python -m benchmark`, and `--help` lists its commands.
- `devenv shell -- ci/tier1 unit -p 'test_benchmark_*.py'` builds the binaries the suites need with cargo and runs this area's suites.
- The harness reaches betake only through the binaries `BETAKE_BIN` and `BETAKE_BROKER_BIN` name; neither has a default; `binaries` in `benchmark/binaries.py` resolves them. `tests/test_benchmark_boundary.py` fails when the harness cannot start without them.
- What the harness must know about betake it holds as data, and that suite pins the data against the broker's sources.
- Give a run its own data, runtime, and socket paths, never the managed install, and keep its results outside the tracked tree. Guard a new harness with `refuse_managed_paths` and `results_outside_tree`.
