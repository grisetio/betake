# Domain docs

How engineering skills should consume this repo's domain documentation before exploring the codebase.

## Before exploring, read these

- `CONTEXT.md` at the repo root.
- `docs/adr/` entries that touch the area being changed.

If these paths do not exist, proceed silently. The `/domain-modeling` skill creates them when the project resolves domain terms or decisions.

## File structure

This repo uses a single-context layout:

```text
/
├── CONTEXT.md
├── docs/adr/
│   ├── 0001-event-sourced-orders.md
│   └── 0002-postgres-for-write-model.md
└── src/
```

## Use the glossary's vocabulary

When output names a domain concept in an issue title, refactor proposal, hypothesis, or test name, use the term defined in `CONTEXT.md`. Do not replace it with a synonym the glossary rejects.

If the concept is absent, reconsider whether the project uses it. Record a genuine vocabulary gap for `/domain-modeling`.

## Flag ADR conflicts

If output contradicts an ADR, state the conflict instead of silently overriding it:

> Contradicts ADR-0007, "Event-sourced orders," but worth reopening because...
