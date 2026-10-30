#!/bin/sh
set -eu

here=$(cd "$(dirname "$0")" && pwd)
work=${FIREFOX_WORK:?set FIREFOX_WORK to a directory outside the tracked tree}
revision=$(cat "$here/REVISION")
rust_version=$(cat "$here/RUST_VERSION")
jobs=${FIREFOX_JOBS:-10}

export MOZBUILD_STATE_PATH="$work/mozbuild"
export RUSTUP_HOME="$work/rust/rustup"
export CARGO_HOME="$work/rust/cargo"
export MOZCONFIG="$here/mozconfig"
export FIREFOX_OBJDIR="$work/obj"
export MOZ_NOSPAM=1
export MOZ_SOURCE_REPO=https://github.com/mozilla-firefox/firefox
export MOZ_SOURCE_CHANGESET="$revision"
export PATH="$CARGO_HOME/bin:$PATH"

fetch() {
  mkdir -p "$work"
  if [ ! -d "$work/src/.git" ]; then
    git init -q "$work/src"
    git -C "$work/src" remote add origin https://github.com/mozilla-firefox/firefox.git
  fi
  git -C "$work/src" fetch --depth 1 -q origin "$revision"
  git -C "$work/src" checkout -q --detach "$revision"
}

toolchain() {
  if [ ! -x "$CARGO_HOME/bin/rustc" ]; then
    mkdir -p "$work/dl"
    curl -sSf https://sh.rustup.rs -o "$work/dl/rustup-init.sh"
    sh "$work/dl/rustup-init.sh" -y --no-modify-path --profile minimal --default-toolchain "$rust_version"
  fi
}

patch() {
  git -C "$work/src" -c user.name=live-web -c user.email=live-web@invalid am -q "$here"/patches/*.patch
}

unpatch() {
  git -C "$work/src" checkout -q --detach "$revision"
}

configure() {
  cd "$work/src" && ./mach --no-interactive configure
}

build() {
  cd "$work/src" && ./mach --no-interactive build -j"$jobs"
}

package() {
  cd "$work/src" && ./mach --no-interactive package
}

for step in "$@"; do
  "$step"
done
