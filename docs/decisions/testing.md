# Testing

## A live case that fails under load is quarantined, not retried (2026-11-18, user)

Retrying a failed live case, or skipping it while the machine is busy, turns the gate green without saying what failed, and hides an intermittent product defect as readily as a slow machine. A case that fails under load is instead quarantined against an open issue on the platforms it fails on, so its result stays in every gate's output and the quarantine ends when the issue closes. The gate reads issue state through gh only where gh can answer, so a run without gh or its credentials still finishes and names the issues it could not check.

## A change is done when ci/done passes, the live gate has passed where the change reaches browser code, and the required tier1 check is green (2026-11-19, user)

An agent learns whether its change is done from checks, not from a list of steps in prose that drifts from what the checks run. `ci/done` checks only what a worktree decides without the network or GitHub state; the required `tier1` check, which branch protection enforces, covers what needs the network or the pinned build. Neither runs the live gate. `ci/done` names the live gate where a change reaches browser code but does not run it, since the gate needs a built browser per engine, and it says it cannot tell whether the gate ran rather than reporting the change done.
