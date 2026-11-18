# Testing

## A live case that fails under load is quarantined, not retried (2026-11-18, user)

Retrying a failed live case, or skipping it while the machine is busy, turns the gate green without saying what failed, and hides an intermittent product defect as readily as a slow machine. A case that fails under load is instead quarantined against an open issue on the platforms it fails on, so its result stays in every gate's output and the quarantine ends when the issue closes. The gate reads issue state through gh only where gh can answer, so a run without gh or its credentials still finishes and names the issues it could not check.
