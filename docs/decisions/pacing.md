# Pacing

## Fixed limits, never probing (2026-10-26)

Agents gain speed from parallel work across sites, never from pushing one site harder. Limits are fixed, and stricter for accounts, because the detection threshold is invisible and finding it live means crossing it from the user's own address. Limits loosen only when the detection report shows a site stays clean.

## Puzzle solvers per family, proven first (2026-10-31)

betake may carry solvers for puzzle challenges, preferring one per puzzle family, such as slide-into-gap, rotation or ordered clicks, over one per site or vendor. Agents with general visual commands still failed the families that need judgement rather than precision, at about half on rotation and ordered glyph clicks (#277). A family is attempted on live sites only after its solver passes reliably on the first try in local benchmarks, and only where per-site measurement shows it stays clean, because failed or unusual attempts escalate and put accounts at risk.

## Detection is measured per site from real use (2026-10-26)

No lab target predicts challenge and block rates, so they are measured per site from real use rather than assumed.
