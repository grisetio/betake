#!/bin/sh
set -eu

here=$(cd "$(dirname "$0")" && pwd)
work=${E13_WORK:?set E13_WORK to a directory outside the tracked tree}
export DEVELOPER_DIR=${DEVELOPER_DIR:?set DEVELOPER_DIR to an Xcode developer directory}
revision=$(cat "$here/REVISION")
jobs=${E13_JOBS:-8}
out="$work/chromium/src/out/Release"

export PATH="$work/depot_tools:$PATH"
export DEPOT_TOOLS_UPDATE=0
export DEPOT_TOOLS_METRICS=0
export DEPOT_TOOLS_BUILD_TELEMETRY=0
export VPYTHON_VIRTUALENV_ROOT="$work/vpython"

depot_tools() {
  if [ ! -d "$work/depot_tools/.git" ]; then
    git clone -q --depth 1 https://chromium.googlesource.com/chromium/tools/depot_tools.git "$work/depot_tools"
  fi
  "$work/depot_tools/ensure_bootstrap"
}

fetch() {
  depot_tools
  mkdir -p "$work/chromium"
  cat > "$work/chromium/.gclient" <<GCLIENT
solutions = [{
  "name": "src",
  "url": "https://chromium.googlesource.com/chromium/src.git",
  "managed": False,
  "custom_deps": {},
  "custom_vars": {"checkout_pgo_profiles": True},
}]
target_os = ["mac"]
GCLIENT
  cd "$work/chromium"
  gclient sync --no-history --revision "src@$revision" -j "$jobs"
  test "$(git -C src rev-parse HEAD)" = "$revision"
}

patch() {
  while read -r name; do
    git -C "$work/chromium/src" apply --index "$here/patches/$name"
  done < "$here/patches/series"
}

unpatch() {
  git -C "$work/chromium/src" reset -q --hard "$revision"
}

toolchain() {
  for file in "$here"/build-patches/*.patch; do
    git -C "$work/chromium/src" apply --reverse --check "$file" 2>/dev/null || git -C "$work/chromium/src" apply "$file"
  done
}

configure() {
  toolchain
  depot_tools
  mkdir -p "$out"
  cp "$here/args.gn" "$out/args.gn"
  cd "$work/chromium/src" && gn gen "$out"
}

build() {
  cd "$work/chromium/src" && nice -n "${E13_NICE:-15}" autoninja -C "$out" -j "$jobs" chrome
}

for step in "$@"; do
  "$step"
done
