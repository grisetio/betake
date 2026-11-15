# tailnet

- Run Go through the Devenv shell, which sets `GOFLAGS`.
- `devenv shell -- gofmt -l tailnet` must print nothing.
- `devenv shell -- go -C tailnet vet ./...`
- `devenv shell -- go -C tailnet test -race ./...`
- The broker starts the helper from `src/betake/tailnet_node.py`. `devenv shell -- uv run python -m unittest tests.test_tailnet_node tests.test_tailnet_view` covers that side.
