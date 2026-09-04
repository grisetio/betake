# Prototype: final validated engine-finalist run on the v1 workflow (ticket #4)

PROTOTYPE code, not production. This is the final one-shot artifact for
ticket #4: one coherent 30-attempt run of the two engine finalists
(Camoufox 0.5.5 / browser 152.0.4-beta.29 and Playwright's firefox-1522
build, Firefox 150.0.2) across five hard read-only workflows, with offline
classification of the captured evidence. The parent and user own the
verdict; nothing here selects a winner. See `observations.md` for the
per-target evidence and `results.json` (`audit`) for the classifier
correction record.

## run.sh is one-shot

`run.sh` executes the single coherent 30-attempt run (stage 1: browser
navigation and capture; stage 2: offline classification) and writes
`results.json`. Once `results.json` exists, the script refuses to run
again: the five targets were already navigated, and a rerun would touch
them a second time. Deleting `results.json` to allow a rerun is the
parent's decision, not an automatic behavior.

```sh
bash .work/wayfinder/1/4-test-engine-finalists-on-v1-workflow/prototype/final/run.sh
```

## Offline reclassification

Stage 2 never launches a browser and makes no network requests. If the
detector registry or render metric in `classify.py` changes, rerun only
classification against the already-captured evidence:

```sh
cd .work/wayfinder/1/4-test-engine-finalists-on-v1-workflow/prototype/final
uv run --no-project --python 3.12 --with pillow python classify.py \
  --runtime ../../runtime/validated-final \
  --manifest ../../runtime/validated-final/20260904T213602Z-70403/stage1-manifest.json \
  --out results.json
```

No target is revisited and no stage-1 observable changes; only the derived
statuses and verdicts in `results.json` are recomputed. The run ID and all
30 attempts are preserved.

The shipped `results.json` was produced with detector `v2-renderfix`,
which classifies screenshot rendering by a locally computed occupied-pixel
fraction, edge density, and bounding box instead of the superseded
entropy-only gate, and cross-checks against the parent's visual inspection
(recorded in `results.json` `audit.visual_cross_check`).

## Raw evidence stays under runtime/

Screenshots, bounded rendered text, aria snapshots, browser profiles, and
logs live only under
`runtime/validated-final/20260904T213602Z-70403/` and stay out of Git.
Nothing under that tree is copied into `prototype/final/`; `results.json`
holds sanitized observables only (detector names, booleans, counts, marker
classes, render-metric fractions). Raw evidence is disposable; deleting it
is safe once the verdict is recorded.

## File map

- `run.sh`: one-shot entry point (stage 1 harness + stage 2 classifier).
- `harness.py`: stage-1 browser capture, produces the stage-1 manifest
  under `runtime/validated-final/<run_id>/`.
- `classify.py`: stage-2 offline classification (v2-renderfix).
- `results.json`: sanitized final result set for run
  `20260904T213602Z-70403`.
- `observations.md`: per-target evidence and aggregate comparison.

## Limitation carried by the report

The run used a fixed engine order (all Camoufox blocks, then all Firefox
blocks), so the measured Camoufox advantage cannot be separated from
engine position, and the result cannot prove or rule out IP-reputation
effects in either direction. `observations.md` concludes only what the
measured rendering, DOM evidence, and visual review support.
