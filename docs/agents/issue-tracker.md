# Issue tracker: GitHub

Issues and specs for this repo live as GitHub issues. Use the `gh` CLI for all operations.

## Authority

The issue body is the current contract. Comments record evidence, review findings, and implementation receipts; they do not change requirements. Fold an accepted requirement change into the body. Remove `ready-for-agent` while the body and comments disagree, then restore it only after reconciliation. Close superseded issues with a pointer to the replacement instead of deleting history.

## Conventions

- **Create an issue**: `gh issue create --title "..." --body-file <path>`.
- **Read an issue**: `gh issue view <number> --comments`, filtering comments by `jq` and also fetching labels.
- **List issues**: `gh issue list --state open --json number,title,body,labels,comments --jq '[.[] | {number, title, body, labels: [.labels[].name], comments: [.comments[].body]}]'` with appropriate `--label` and `--state` filters.
- **Comment on an issue**: `gh issue comment <number> --body-file <path>`.
- **Apply or remove labels**: `gh issue edit <number> --add-label "..."` or `--remove-label "..."`.
- **Close**: `gh issue close <number> --comment "..."`.

Infer the repo from `git remote -v`; `gh` does this automatically when run inside a clone.

## Pull requests as a triage surface

**PRs as a request surface: no.** Set this to `yes` if this repo treats external PRs as feature requests.

When set to `yes`, PRs run through the same labels and states as issues, using the `gh pr` equivalents:

- **Read a PR**: `gh pr view <number> --comments` and `gh pr diff <number>`.
- **List external PRs for triage**: `gh pr list --state open --json number,title,body,labels,author,authorAssociation,comments`, then keep only `authorAssociation` values of `CONTRIBUTOR`, `FIRST_TIME_CONTRIBUTOR`, or `NONE`.
- **Comment, label, or close**: use `gh pr comment`, `gh pr edit --add-label` or `--remove-label`, and `gh pr close`.

## When a skill says "publish to the issue tracker"

Create a GitHub issue.

## When a skill says "fetch the relevant ticket"

Run `gh issue view <number> --comments`.

## Wayfinding operations

Used by `/wayfinder`. The map is a single issue with child issues as tickets.

The `wayfinder:map` label and the `wayfinder:<type>` ticket labels are provisioned by `setup-matt-pocock-skills`. Create missing labels with `gh label create` only if setup never ran in this repo.

- **Map**: a single issue labelled `wayfinder:map`, holding the Notes, Decisions-so-far, and Fog body. Create it with `gh issue create --label wayfinder:map`.
- **Child ticket**: an issue linked to the map as a GitHub sub-issue. Where sub-issues are unavailable, add the child to a task list in the map body and put `Part of #<map>` at the top of the child body. Use a `wayfinder:<type>` label: `research`, `prototype`, `grilling`, or `task`. Once claimed, assign the ticket to the driving developer.
- **Blocking**: use GitHub's native issue dependencies. Add an edge with `gh api --method POST repos/<owner>/<repo>/issues/<child>/dependencies/blocked_by -F issue_id=<blocker-db-id>`. Obtain the blocker's numeric database ID with `gh api repos/<owner>/<repo>/issues/<n> --jq .id`. Where dependencies are unavailable, put `Blocked by: #<n>, #<n>` at the top of the child body.
- **Frontier query**: run the canonical read-only query below. Its open, unblocked, unassigned results form the frontier. Where native relationships are unavailable, apply the same filters to the map task list and `Blocked by:` lines.

  ```bash
  map=<map-number>
  gh issue view "$map" --json subIssues --jq '.subIssues.nodes[] | select(.state == "OPEN") | .number' |
    while read -r number; do
      gh issue view "$number" --json number,title,assignees,parent,subIssues,blockedBy,blocking
    done |
    jq -s --argjson map "$map" '[
      .[]
      | select((.parent?.number // null) == $map)
      | select((.assignees | length) == 0)
      | select(.blockedBy.nodes | all(.state == "CLOSED"))
      | {number, title, subIssues: [.subIssues.nodes[].number], blocking: [.blocking.nodes[].number]}
    ]'
  ```

- **Claim**: `gh issue edit <n> --add-assignee @me`. This is the session's first write.
- **Resolve**: comment with the answer, close the ticket, then apply Wayfinder's current-decision map update.
