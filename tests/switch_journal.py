from __future__ import annotations

from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path
from typing import Final
from uuid import UUID

from benchmark.switch.trace import JOURNAL_FILE
from live_web.journal import EventContext, EventScope, PageLoadEvent, SQLiteJournal
from live_web.page_classifier import ChallengeOutcome, PageClass
from live_web.site_pacing import SiteBreaker

CONTEXT: Final = EventContext(
    UUID("11111111-1111-4111-8111-111111111111"),
    EventScope.workspace("switch-benchmark"),
    browser_generation=1,
)
RULES: Final = {
    ("cloudflare", PageClass.CHALLENGE): "cloudflare_challenge_title",
    ("cloudflare", PageClass.BLOCKED): "cloudflare_blocked_text",
    ("datadome", PageClass.CHALLENGE): "datadome_captcha_delivery",
    ("datadome", PageClass.BLOCKED): "datadome_blocked_text",
    ("akamai", PageClass.BLOCKED): "akamai_access_denied_title",
    ("consent", PageClass.CONSENT): "consent_wall_title",
    ("account", PageClass.VERIFICATION): "account_verification_url",
}


@dataclass(frozen=True)
class JournalLoad:
    at: datetime
    site: str
    page_class: PageClass = PageClass.OK
    vendor: str | None = None
    challenge_outcome: ChallengeOutcome | None = None


class _Clock:
    def __init__(self, now: datetime) -> None:
        self.now = now

    def __call__(self) -> datetime:
        return self.now


def write_journal(
    data_dir: Path,
    loads: Sequence[JournalLoad],
    breakers: Mapping[str, SiteBreaker] | None = None,
    now: datetime | None = None,
) -> Path:
    data_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
    clock = _Clock(now or (loads[0].at if loads else datetime.now().astimezone()))
    journal = SQLiteJournal.open(data_dir / JOURNAL_FILE.parent, clock=clock)
    try:
        for load in loads:
            clock.now = load.at
            journal.append(
                PageLoadEvent(
                    CONTEXT,
                    load.site,
                    load.page_class,
                    load.vendor,
                    None
                    if load.vendor is None
                    else RULES[(load.vendor, load.page_class)],
                    200,
                    challenge_outcome=load.challenge_outcome,
                )
            )
        for site, breaker in (breakers or {}).items():
            journal.save_breaker(site, breaker)
    finally:
        journal.close()
    return data_dir / JOURNAL_FILE
