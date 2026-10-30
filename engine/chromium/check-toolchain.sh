#!/bin/sh
set -u

here=$(cd "$(dirname "$0")" && pwd)
work=${E13_WORK:?set E13_WORK to a directory outside the tracked tree}
revision=$(cat "$here/REVISION")
source_url=https://chromium.googlesource.com/chromium/src/+/$revision
scripts="$work/toolchain-check/$revision"

fetch() {
  mkdir -p "$scripts/$(dirname "$1")"
  curl -fsS "$source_url/$1?format=TEXT" | base64 -d > "$scripts/$1"
}

rm -rf "$scripts"
fetch build/config/apple/sdk_info.py
fetch build/mac/find_sdk.py
fetch build/config/mac/mac_sdk_overrides.gni
mac_sdk_min=$(sed -n 's/^ *mac_sdk_min = "\(.*\)"$/\1/p' "$scripts/build/config/mac/mac_sdk_overrides.gni")

failures=0
check() {
  name=$1
  shift
  if output=$("$@" 2>&1); then
    printf 'pass %s\n' "$name"
  else
    failures=$((failures + 1))
    printf 'fail %s: %s\n' "$name" "$(printf '%s\n' "$output" | grep -v '^ ' | tail -n 1)"
  fi
}

printf 'developer dir %s\n' "$(xcode-select -p)"
printf 'revision %s, mac_sdk_min %s\n' "$revision" "$mac_sdk_min"
check sdk_info python3 -I -W ignore "$scripts/build/config/apple/sdk_info.py" --get_sdk_info macosx
check find_sdk python3 -I -W ignore "$scripts/build/mac/find_sdk.py" --print_sdk_path --print_bin_path --print_sdk_build "$mac_sdk_min"
exit "$failures"
