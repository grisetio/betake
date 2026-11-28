#!/bin/sh
set -eu

here=$(cd "$(dirname "$0")" && pwd)
work=${FIREFOX_WORK:?set FIREFOX_WORK to a directory outside the tracked tree}
mkdir -p "$work"
work=$(cd "$work" && pwd -P)
repo=$(git -C "$here" rev-parse --show-toplevel)
case $work/ in
  "$repo"/*)
    if ! git -C "$repo" check-ignore -q "$work"; then
      echo "FIREFOX_WORK $work lies inside the tracked tree" >&2
      exit 2
    fi
    ;;
esac
outer_path=$PATH
outer_cargo_home=${CARGO_HOME-}
outer_rustup_home=${RUSTUP_HOME-}
outer_toolchain=${RUSTUP_TOOLCHAIN-}
read -r tag revision < "$here/REVISION"
rust_version=$(cat "$here/RUST_VERSION")
jobs=${FIREFOX_JOBS:-10}
config=${FIREFOX_BUILD:-add-on-devel}
read -r pgo_task pgo_sha256 < "$here/PGO_PROFILE"
read -r mozilla_task mozilla_sha256 < "$here/MOZILLA_BUILD"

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
build_date="$work/build-date"
mozilla_app_dir="$work/mozilla-add-on-devel"

fetch() {
  if [ ! -d "$work/src/.git" ]; then
    git init -q "$work/src"
    git -C "$work/src" remote add origin "$MOZ_SOURCE_REPO.git"
  fi
  git -C "$work/src" fetch --depth 1 -q origin "refs/tags/$tag"
  fetched=$(git -C "$work/src" rev-parse "FETCH_HEAD^{commit}")
  if [ "$fetched" != "$revision" ]; then
    echo "$tag is $fetched but REVISION pins $revision" >&2
    exit 1
  fi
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

mozilla() {
  if ! command -v 7zz >/dev/null; then
    echo "mozilla needs 7zz to unpack Mozilla's disk image without mounting it" >&2
    exit 2
  fi
  unpack="$work/dl/mozilla"
  rm -rf "$unpack" "$mozilla_app_dir"
  mkdir -p "$unpack"
  curl -sSfL "https://firefox-ci-tc.services.mozilla.com/api/queue/v1/task/$mozilla_task/artifacts/public/build/target.dmg" -o "$unpack/target.dmg"
  if ! echo "$mozilla_sha256  $unpack/target.dmg" | shasum -a 256 -c - >/dev/null; then
    rm -rf "$unpack"
    echo "Mozilla's build from task $mozilla_task does not match MOZILLA_BUILD" >&2
    exit 1
  fi
  7zz x -y -bso0 -bsp0 -o"$unpack/volume" "$unpack/target.dmg" '*/*.app'
  mkdir -p "$mozilla_app_dir"
  mv "$unpack"/volume/*/*.app "$mozilla_app_dir/"
  rm -rf "$unpack"
}

engine() {
  if [ -n "${BETAKE_ENGINE_BIN-}" ]; then
    "$BETAKE_ENGINE_BIN" "$@"
    return
  fi
  (
    PATH=$outer_path
    unset CARGO_HOME RUSTUP_HOME RUSTUP_TOOLCHAIN
    if [ -n "$outer_cargo_home" ]; then export CARGO_HOME="$outer_cargo_home"; fi
    if [ -n "$outer_rustup_home" ]; then export RUSTUP_HOME="$outer_rustup_home"; fi
    if [ -n "$outer_toolchain" ]; then export RUSTUP_TOOLCHAIN="$outer_toolchain"; fi
    cargo run --quiet --locked --manifest-path "$repo/Cargo.toml" --bin betake-engine -- "$@"
  )
}

patch() {
  unpatch
  engine firefox series --engine-dir "$here" |
    while read -r path; do
      git -C "$work/src" -c user.name=live-web -c user.email=live-web@invalid am -q "$path"
    done
}

unpatch() {
  git -C "$work/src" am --abort 2>/dev/null || true
  git -C "$work/src" checkout -q --detach "$revision"
}

pin_build_date() {
  if [ ! -s "$build_date" ]; then
    date -u +%Y%m%d%H%M%S > "$build_date"
  fi
  MOZ_BUILD_DATE=$(cat "$build_date")
  export MOZ_BUILD_DATE
}

configure() {
  rm -f "$build_date"
  pin_build_date
  cd "$work/src" && ./mach --no-interactive configure
}

build() {
  pin_build_date
  cd "$work/src" && ./mach --no-interactive build -j"$jobs"
}

package() {
  pin_build_date
  cd "$work/src" && ./mach --no-interactive package
}

manifest() {
  engine firefox manifest --engine-dir "$here" \
    --source "$work/src" --tag "$tag" --revision "$revision" \
    --app-dir "$FIREFOX_OBJDIR/dist/firefox"
}

for step in "$@"; do
  "$step"
done
