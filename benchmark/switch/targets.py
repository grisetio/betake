from __future__ import annotations

from collections.abc import Sequence
from dataclasses import dataclass
from enum import StrEnum
from typing import Final
from urllib.parse import urlsplit

from live_web.page_classifier import registrable_site


class Role(StrEnum):
    CONTROL = "control"
    CONSENT = "consent"
    PROTECTED = "protected"
    SEARCH = "search"


class MarkerKind(StrEnum):
    ROLE_COUNT = "role_count"
    EMBEDDED_TYPE = "embedded_type"


@dataclass(frozen=True)
class Marker:
    kind: MarkerKind
    value: str
    minimum: int = 1


@dataclass(frozen=True)
class Target:
    key: str
    site: str | None
    vendor: str
    role: Role
    sentinel: bool = False
    real_page_efficiency: bool = False
    url: str = ""
    marker: Marker | None = None
    needs_account: bool = False


PROPOSED_TARGETS: Final[tuple[Target, ...]] = (
    Target(
        "mdn-reference", "mozilla.org", "none", Role.CONTROL, real_page_efficiency=True
    ),
    Target(
        "wikipedia-fr", "wikipedia.org", "none", Role.CONTROL, real_page_efficiency=True
    ),
    Target("news-fr", None, "consent", Role.CONSENT, real_page_efficiency=True),
    Target(
        "vinted-catalogue",
        "vinted.fr",
        "cloudflare",
        Role.PROTECTED,
        real_page_efficiency=True,
    ),
    Target("stackoverflow-question", "stackoverflow.com", "cloudflare", Role.PROTECTED),
    Target("glassdoor-overview", "glassdoor.com", "cloudflare", Role.PROTECTED),
    Target("leboncoin-search", "leboncoin.fr", "datadome", Role.PROTECTED),
    Target(
        "lacentrale-listing", "lacentrale.fr", "datadome", Role.PROTECTED, sentinel=True
    ),
    Target("yelp-business", "yelp.com", "datadome", Role.PROTECTED),
    Target("bestbuy-product", "bestbuy.com", "akamai", Role.PROTECTED),
    Target("ikea-product", "ikea.com", "unattributed", Role.PROTECTED),
    Target("zillow-home", "zillow.com", "human", Role.PROTECTED),
    Target("indeed-fr-search", "indeed.com", "unattributed", Role.PROTECTED),
    Target("reddit-post", "reddit.com", "reddit", Role.PROTECTED),
    Target("google-search", "google.com", "google", Role.SEARCH),
    Target("duckduckgo-html", "duckduckgo.com", "datadome", Role.SEARCH),
)

EXCLUDED_SITES: Final[frozenset[str]] = frozenset({"amazon.com", "amazon.fr"})
ACCOUNT_VENDOR: Final = "account"

APPROVED_TARGETS: Final[tuple[Target, ...]] = ()


class TargetApprovalError(RuntimeError):
    pass


def check_approved_entry(target: Target) -> None:
    parts = urlsplit(target.url)
    if parts.scheme != "https" or target.site is None:
        raise TargetApprovalError(f"{target.key} needs an approved https page")
    if registrable_site(target.url) != target.site:
        raise TargetApprovalError(f"{target.key}'s page is not on {target.site}")
    if target.marker is None:
        raise TargetApprovalError(f"{target.key} needs a content marker")


def refuse_accounts(targets: Sequence[Target]) -> None:
    signed_in = [
        target.key
        for target in targets
        if target.needs_account or target.vendor == ACCOUNT_VENDOR
    ]
    if signed_in:
        raise TargetApprovalError(
            "nothing signs in, so these targets are refused: " + ", ".join(signed_in)
        )


def approved_targets(
    keys: Sequence[str], approved: Sequence[Target] = APPROVED_TARGETS
) -> tuple[Target, ...]:
    if not approved:
        raise TargetApprovalError(
            "no public target is approved; the user approves the target list "
            "before any public run"
        )
    if not any(target.role is Role.CONTROL for target in approved):
        raise TargetApprovalError(
            "the approved list needs a control target for round 0"
        )
    sentinels = [target.key for target in approved if target.sentinel]
    if len(sentinels) != 1:
        raise TargetApprovalError(
            f"the approved list needs exactly one sentinel, not {len(sentinels)}"
        )
    refuse_accounts(approved)
    by_key = {target.key: target for target in approved}
    unknown = [key for key in keys if key not in by_key]
    if unknown:
        raise TargetApprovalError("not approved: " + ", ".join(unknown))
    chosen = tuple(by_key[key] for key in keys) if keys else tuple(approved)
    for target in chosen:
        check_approved_entry(target)
    excluded = [target.key for target in chosen if target.site in EXCLUDED_SITES]
    if excluded:
        raise TargetApprovalError("excluded by policy: " + ", ".join(excluded))
    return chosen
