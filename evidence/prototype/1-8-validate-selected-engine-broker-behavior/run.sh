#!/usr/bin/env bash
# PROTOTYPE (ticket #8, parent #1): one-shot wrapper for broker_prototype.py.
# Validates the selected Camoufox stack (official camoufox 0.5.5, playwright
# 1.60.0, browser 152.0.4-beta.29) on Apple Silicon macOS against local
# deterministic fixture pages only. No external sites.
#
# Runtime data (headed browser profile, fingerprint identity config, journal,
# full reads, logs) lives outside the artifact tree under
# ../8-validate-selected-engine-broker-behavior-runtime/<run_id>/ and is
# disposable. The headed browser WILL open and take focus once per launch;
# that focus change is a ticket deliverable (camoufox#739), not a defect.
#
# Human evaluation: in a real interactive terminal the prototype pauses at
# Enter gates around each headed launch so you can watch one-time focus
# behavior and, before the clean-restart checks resume, interact with the
# page manually. Escape hatch for repeatable automated checks:
#   LIVE_WEB_PROTOTYPE_NONINTERACTIVE=1 ./run.sh
# Gates also turn off automatically when stdin is not a TTY (CI, tool
# execution), so automated runs can never hang on a prompt.
#
# Browser reuse: symlinks the Camoufox 152.0.4-beta.29 browser already
# downloaded by ticket #4's prototype runtime when present; otherwise the
# first launch fetches it (~300 MB) into this run's fakehome.
# No persistent installs are made and no lockfiles are created.
set -euo pipefail
cd "$(dirname "$0")"
ARTIFACT="$(pwd)"
TICKET_DIR="$(cd .. && pwd)"   # .work/wayfinder/1
REAL_HOME="${HOME}"
RUN_ROOT="${TICKET_DIR}/8-validate-selected-engine-broker-behavior-runtime"
RUN_ID="$(date -u +%Y%m%dT%H%M%SZ)-$$"
RUN_DIR="${RUN_ROOT}/${RUN_ID}"
export UV_CACHE_DIR="${UV_CACHE_DIR:-${REAL_HOME}/.cache/uv}"
export HOME="${RUN_DIR}/fakehome"
mkdir -p "${RUN_DIR}/fakehome/Library/Caches/camoufox/browsers/official" \
         "${RUN_DIR}/fakehome/Library/Caches/camoufox/addons"

CAMOUFOX_CACHE="${RUN_DIR}/fakehome/Library/Caches/camoufox"
TICKET4_CACHE="${TICKET_DIR}/4-test-engine-finalists-on-v1-workflow/runtime/fakehome/Library/Caches/camoufox"

link_cache() { # link_cache <source> <dest-symlink-path>
  local src="$1" dst="$2"
  if [ -e "$src" ] && [ ! -L "$src" ]; then
    rm -rf "$dst"
    ln -s "$src" "$dst"
    echo "reusing cached browser component: $dst -> $src" >&2
  elif [ -L "$dst" ]; then
    rm -f "$dst"   # stale symlink from a previous run whose source is gone
  fi
}

link_cache "${TICKET4_CACHE}/browsers/official/152.0.4-beta.29-620d3328" \
           "${CAMOUFOX_CACHE}/browsers/official/152.0.4-beta.29-620d3328"
link_cache "${TICKET4_CACHE}/addons/UBO" "${CAMOUFOX_CACHE}/addons/UBO"

# The multiversion layout needs the 0.5 compat flag and an active-version
# config; without them camoufox wipes the cache root ("Cleaning old data")
# and downloads the latest channel release instead.
if [ -f "${TICKET4_CACHE}/.0.5_FLAG" ] && [ -f "${TICKET4_CACHE}/config.json" ]; then
  touch "${CAMOUFOX_CACHE}/.0.5_FLAG"
  [ -f "${CAMOUFOX_CACHE}/config.json" ] || cp "${TICKET4_CACHE}/config.json" "${CAMOUFOX_CACHE}/config.json"
  [ -f "${CAMOUFOX_CACHE}/repo_cache.json" ] || cp "${TICKET4_CACHE}/repo_cache.json" "${CAMOUFOX_CACHE}/repo_cache.json" 2>/dev/null || true
fi

if [ ! -f "${CAMOUFOX_CACHE}/browsers/official/152.0.4-beta.29-620d3328/version.json" ]; then
  echo "NOTE: cached beta.29 browser not found; camoufox will download it (~300 MB) into the run's fakehome." >&2
fi

echo "run_id=${RUN_ID}" >&2
echo "runtime dir: ${RUN_DIR}" >&2
if [ -t 0 ] && [ "${LIVE_WEB_PROTOTYPE_NONINTERACTIVE:-0}" != "1" ]; then
  echo "mode: interactive human evaluation (Enter gates enabled; prototype waits for you at each launch)" >&2
else
  echo "mode: noninteractive (no human gates; in a TTY, unset LIVE_WEB_PROTOTYPE_NONINTERACTIVE to enable them)" >&2
fi

RUN_OK=0
uv run --no-project --python 3.12 \
  --with camoufox==0.5.5 --with playwright==1.60.0 \
  python broker_prototype.py \
  --runtime "${RUN_DIR}" --results "${ARTIFACT}/results.json" \
  --run-id "${RUN_ID}" \
  2>&1 | tee "${RUN_DIR}/prototype.log" || RUN_OK=$?

# Kill only browser processes this run launched: match the run's profile path
# plus the Camoufox binary in the command line.
python3 - "$RUN_DIR" <<'EOF'
import os, signal, sys
run_dir, me = sys.argv[1], os.getpid()
out = os.popen("ps -axo pid=,command=").read()
for line in out.splitlines():
    pid, _, cmd = line.strip().partition(" ")
    if not pid.isdigit() or int(pid) == me:
        continue
    if run_dir in cmd and "amoufox" in cmd:
        try:
            os.kill(int(pid), signal.SIGKILL)
            print("killed leftover prototype browser", pid)
        except ProcessLookupError:
            pass
EOF

if [ "$RUN_OK" -eq 0 ]; then
  echo "done: results.json updated (run_id=${RUN_ID})" >&2
else
  echo "run FAILED (exit ${RUN_OK}); see ${RUN_DIR}/prototype.log and results.json" >&2
fi
exit "$RUN_OK"
