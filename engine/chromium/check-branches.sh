#!/bin/sh
set -u

here=$(cd "$(dirname "$0")" && pwd)
work=${E13_WORK:?set E13_WORK to a directory outside the tracked tree}
patch_tool=${PATCH:-patch}
series=$(cat "$here/patches/series")
files=$(cd "$here/patches" && sed -n 's|^+++ b/\([^[:space:]]*\).*|\1|p' $series | sort -u)

subsets() {
  set -- $series
  count=$#
  mask=1
  while [ "$mask" -lt $((1 << count)) ]; do
    subset=
    bit=0
    for name in "$@"; do
      if [ $((mask >> bit & 1)) -eq 1 ]; then
        subset="$subset $name"
      fi
      bit=$((bit + 1))
    done
    printf '%s\n' "${subset# }"
    mask=$((mask + 1))
  done
}

printf 'ref\tsubset\tresult\tdetail\n'
for ref in "$@"; do
  pristine="$work/branches/$ref/pristine"
  if [ ! -d "$pristine" ]; then
    for file in $files; do
      mkdir -p "$pristine/$(dirname "$file")"
      curl -fsS "https://chromium.googlesource.com/chromium/src/+/refs/tags/$ref/$file?format=TEXT" | base64 -d > "$pristine/$file"
    done
  fi
  subsets | while read -r subset; do
    tree="$work/branches/$ref/tree"
    rm -rf "$tree"
    cp -R "$pristine" "$tree"
    result=applies
    detail=
    for name in $subset; do
      if ! output=$(cd "$tree" && "$patch_tool" -p1 --fuzz=0 --batch --forward < "$here/patches/$name" 2>&1); then
        result=fails
      fi
      failed=$(printf '%s\n' "$output" | grep -c 'FAILED')
      offsets=$(printf '%s\n' "$output" | sed -n 's/.*(offset \(-\{0,1\}[0-9]*\) lines\{0,1\}).*/\1/p' | sort -n -u | tr '\n' ' ')
      [ "$failed" -gt 0 ] && offsets="$offsets${failed} failed"
      [ -n "$offsets" ] && offsets="${name%%-*} offsets ${offsets% }"
      [ -n "$offsets" ] && detail="$detail; $offsets"
    done
    printf '%s\t%s\t%s\t%s\n' "$ref" "$(printf '%s\n' $subset | sed 's/-.*//' | tr '\n' '+' | sed 's/+$//')" "$result" "${detail#; }"
  done
done
