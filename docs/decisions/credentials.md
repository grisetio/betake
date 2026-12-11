# Credentials

How betake signs in with the user's vault without the agent seeing a secret. latch owns the vault, its approvals and its policy; betake asks it for one fill at a time over its broker socket.

## The agent asks for a sign-in, never for a value (2026-12-11, orchestrator for the user)

An agent that reads a password can leak it into any later output, so login and fill return only a status, and a vault item appears only as a short id when the agent must choose one. The broker checks the origins the browser reports before it asks latch, and latch checks them again, so a page that lies to one still meets the other.

Rejected: a command that prints a secret for the agent to type, and letting the agent name the origin, because a prompt-injected page could then ask for any site's login.

## Filled values are hidden by both the filled field and the value itself (2026-12-11, orchestrator for the user)

The broker remembers which fields it filled until their document goes away, and masks them in reads, inspections and looks. It also remembers every value latch gave it, in the encodings a page commonly echoes, and replaces them in every result, warning and diagnostics capture. A page can copy a value into places no field tracking sees, such as its title or a URL, and the value list catches those.

Accepted risk: the broker holds those values in memory until it stops, since it cannot scrub what it has forgotten. An encoding outside the list, such as a hash or a value split across two strings, passes through.

## A form that keeps its fields after submitting is cleared (2026-12-11, orchestrator for the user)

When the page still shows the fields betake filled after the wait, betake empties them and reports autosubmit_failed, so a failed sign-in never leaves a password in a page the agent goes on to read or hand to the person. A page that leaves the sign-in origin after the submit counts as signed in, because a redirect to the site's app is the usual success. A redirect to an error page on another origin is reported as signed in too, an accepted risk the agent sees in its next look.

## latch reads cookies through a connection role, not a command (2026-12-11, orchestrator for the user)

latch renews its cookie sessions from the signed-in browser, so the broker answers a cookie read on a vault connection role that only a broker launched with a cookie domain list admits, and only for listed domains and named cookies. The role is not in the registry, so no agent command or skill text can reach it.

Rejected: a second socket for latch, because the broker socket already admits only the user's own processes, and a second listener would need its own lifecycle and permission checks.

Accepted risk: any process of the user can read the listed cookies through the role. It could read the browser profile directly anyway.
