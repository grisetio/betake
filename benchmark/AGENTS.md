# benchmark

- Each harness is a module: `python -m benchmark`, `python -m benchmark.switch`, `python -m benchmark.engine`, `python -m benchmark.efficiency`, and `python -m benchmark.viewbench`. Each lists its commands with `--help`.
- `devenv shell -- uv run python -m unittest discover -s tests -p 'test_benchmark_*.py'` runs this area's suites.
- Give a run its own data, runtime, and socket paths, never the managed install, and keep its results outside the tracked tree. Guard a new harness with `refuse_managed_paths` and `results_outside_tree`.
