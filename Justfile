default:
  @just --list

fmt:
  cargo fmt
  gofmt -w tailnet

fmt-check:
  cargo fmt --check
  ci/tier1 go-fmt

comments:
  ci/tier1 comments

scripts:
  ci/tier1 scripts

lint: comments scripts
  ci/tier1 rust-lint
  ci/tier1 go-lint

[positional-arguments]
@test *args:
  ci/tier1 test "$@"

advisories:
  ci/tier1 advisories

check:
  ci/done
