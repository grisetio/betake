#!/bin/sh
set -u

interval=${1:-30}
floor_kb=$((50 * 1024 * 1024))
printf 'time\tavail_kb\tload1\tcompilers\tswap_used_mb\tpageouts\n'
while :; do
  avail_kb=$(df -k / | awk 'NR == 2 { print $4 }')
  load1=$(sysctl -n vm.loadavg | awk '{ print $2 }')
  compilers=$(ps -Ao comm | grep -Ec '(^|/)(clang|clang\+\+|clang-[0-9]+|rustc|ld64\.lld|ld|lld|siso|ninja)$')
  swap_used=$(sysctl -n vm.swapusage | sed -n 's/.*used = \([0-9.]*\)M.*/\1/p')
  pageouts=$(vm_stat | awk '/^Pageouts/ { gsub("\\.", "", $2); print $2 }')
  printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$(date -u +%FT%TZ)" "$avail_kb" "$load1" "$compilers" "$swap_used" "$pageouts"
  if [ "$avail_kb" -lt "$floor_kb" ]; then
    printf 'free disk below 50 GB\n' >&2
    exit 3
  fi
  sleep "$interval"
done
