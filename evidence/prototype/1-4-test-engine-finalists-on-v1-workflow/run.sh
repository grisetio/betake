#!/usr/bin/env bash
# PROTOTYPE (ticket #4, final validated run): one-shot entry point.
# Stage 1: harness.py executes ALL Camoufox blocks then ALL Firefox blocks
#          (30 attempts) and saves raw evidence under runtime/validated-final/.
# Stage 2: classify.py classifies offline over the captured evidence and
#          writes the sanitized results.json. No browser involved in stage 2.
# Pinned runtime (already downloaded, never re-downloaded):
#   - Camoufox 0.5.5 / browser 152.0.4-beta.29 (runtime/fakehome cache)
#   - Playwright 1.60.0 / firefox-1522 build, Firefox 150.0.2
#     (runtime/pw-browsers)
# Anonymous: fresh isolated profiles, NO cookie import, no authentication,
# no forms, no downloads. Raw evidence stays under runtime/ and never
# enters Git.
#
# One-run guard: this design runs one coherent 30-attempt run. If results.json
# already exists, the script refuses; deleting it is the parent's decision.
# Stage 2 (classification) can be rerun offline at any time without touching
# the targets.
set -euo pipefail
cd "$(dirname "$0")"
PROTO="$(pwd)"
TICKET="$(cd ../.. && pwd)"
RUNTIME="$TICKET/runtime/validated-final"
mkdir -p "$RUNTIME/logs"

RESULTS="$PROTO/results.json"
if [ -f "$RESULTS" ]; then
  RUN_ID_PREV="$(python3 -c "import json;print(json.load(open('$RESULTS')).get('run_id','?'))" 2>/dev/null || echo '?')"
  echo "REFUSING: $RESULTS already exists (run_id=$RUN_ID_PREV)." >&2
  echo "This design is one coherent 30-attempt run; the five targets were" >&2
  echo "already navigated. A rerun needs the parent to remove results.json" >&2
  echo "first. Offline classification alone can be rerun with:" >&2
  echo "  uv run --no-project --python 3.12 --with pillow python classify.py \\" >&2
  echo "    --runtime \"$RUNTIME\" --manifest <stage1-manifest.json> \\" >&2
  echo "    --out \"$RESULTS\"" >&2
  exit 0
fi

RUN_ID="$(date -u +%Y%m%dT%H%M%SZ)-$$"
LOG="$RUNTIME/logs/harness-$RUN_ID.log"
MANIFEST="$RUNTIME/$RUN_ID/stage1-manifest.json"
echo "run_id=$RUN_ID" >&2
echo "log: $LOG" >&2

# Isolation pattern from the prior runs: fakehome HOME so Camoufox resolves
# its already-downloaded browser inside runtime/; PLAYWRIGHT_BROWSERS_PATH
# for the pinned Playwright Firefox.
export UV_CACHE_DIR="${UV_CACHE_DIR:-$HOME/.cache/uv}"
export HOME="$TICKET/runtime/fakehome"
export PLAYWRIGHT_BROWSERS_PATH="$TICKET/runtime/pw-browsers"
mkdir -p "$HOME" "$PLAYWRIGHT_BROWSERS_PATH"

set -o pipefail
uv run --no-project --python 3.12 \
  --with camoufox==0.5.5 --with playwright==1.60.0 --with pillow \
  python harness.py --runtime "$RUNTIME" --run-id "$RUN_ID" \
  --out "$MANIFEST" 2>&1 | tee "$LOG"

# Stage 2: offline classification over captured evidence (no browser, no
# network). Safe to rerun at any time.
uv run --no-project --python 3.12 --with pillow \
  python classify.py --runtime "$RUNTIME" --manifest "$MANIFEST" \
  --out "$RESULTS" 2>&1 | tee "$RUNTIME/logs/classify-$RUN_ID.log"

# Clean up any browser process this prototype launched.
python3 - "$RUNTIME" <<'EOF'
import os, signal, sys
runtime = sys.argv[1]
me = os.getpid()
out = os.popen("ps -axo pid=,command=").read()
for line in out.splitlines():
    pid, _, cmd = line.strip().partition(" ")
    if not pid.isdigit() or int(pid) == me:
        continue
    if runtime in cmd and ("Camoufox.app" in cmd or "pw-browsers" in cmd):
        try:
            os.kill(int(pid), signal.SIGKILL)
            print("killed leftover", pid)
        except ProcessLookupError:
            pass
EOF

echo "done: results.json (run_id=$RUN_ID)" >&2
