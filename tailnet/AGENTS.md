# tailnet

- Run Go through the Devenv shell, which sets `GOFLAGS`.
- `devenv shell -- gofmt -l tailnet` must print nothing.
- `devenv shell -- go -C tailnet vet -race ./...`
- `devenv shell -- go -C tailnet test -race ./...`
- The broker starts the helper from `crates/betake-broker/src/tailnet_view.rs`. `devenv shell -- cargo nextest run --locked -p betake-broker` covers that side.
