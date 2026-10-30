#!/bin/sh
set -eu

here=$(cd "$(dirname "$0")" && pwd)
work=${FIREFOX_WORK:?set FIREFOX_WORK to a directory outside the tracked tree}
revision=$(cat "$here/REVISION")
rust_version=$(cat "$here/RUST_VERSION")
jobs=${FIREFOX_JOBS:-10}
config=${FIREFOX_BUILD:-add-on-devel}
read -r pgo_task pgo_sha256 < "$here/PGO_PROFILE"

export MOZBUILD_STATE_PATH="$work/mozbuild"
export RUSTUP_HOME="$work/rust/rustup"
export CARGO_HOME="$work/rust/cargo"
export RUSTUP_TOOLCHAIN="$rust_version"
export FIREFOX_ENGINE="$here"
export FIREFOX_JOBS="$jobs"
export FIREFOX_PGO="$work/pgo"
export FIREFOX_OBJDIR="$work/obj-$config"
case $config in
  add-on-devel) export MOZCONFIG="$here/mozconfig" ;;
  shippable) export MOZCONFIG="$here/mozconfig.shippable" ;;
  *) echo "FIREFOX_BUILD must be add-on-devel or shippable" >&2; exit 2 ;;
esac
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
  if [ ! -x "$CARGO_HOME/bin/rustup" ]; then
    mkdir -p "$work/dl"
    curl -sSf https://sh.rustup.rs -o "$work/dl/rustup-init.sh"
    sh "$work/dl/rustup-init.sh" -y --no-modify-path --profile minimal --default-toolchain none
  fi
  rustup toolchain install --profile minimal "$rust_version"
}

profile() {
  mkdir -p "$FIREFOX_PGO"
  curl -sSfL "https://firefox-ci-tc.services.mozilla.com/api/queue/v1/task/$pgo_task/artifacts/public/build/profdata.tar.xz" -o "$FIREFOX_PGO/profdata.tar.xz"
  echo "$pgo_sha256  $FIREFOX_PGO/profdata.tar.xz" | shasum -a 256 -c -
  tar -xJf "$FIREFOX_PGO/profdata.tar.xz" -C "$FIREFOX_PGO" merged.profdata en-US.log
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
