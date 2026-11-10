from __future__ import annotations

from collections.abc import Mapping

from benchmark.synthetic_identity import SYNTHETIC_IDENTITY
from live_web.machine_identity import MachineIdentity


def is_synthetic(identity: MachineIdentity | None) -> bool:
    return identity is None or identity == SYNTHETIC_IDENTITY


def synthetic_traits(identity: MachineIdentity) -> list[str]:
    return [
        name
        for name, value, synthetic in (
            ("time zone", identity.time_zone, SYNTHETIC_IDENTITY.time_zone),
            ("languages", identity.languages, SYNTHETIC_IDENTITY.languages),
        )
        if value == synthetic
    ]


def identity_summary(identity: MachineIdentity) -> Mapping[str, object]:
    return {
        "screen": [identity.screen.width, identity.screen.height],
        "pixel_ratio": identity.pixel_ratio,
        "colour_depth": identity.colour_depth,
        "hdr": identity.hdr,
        "refresh_rate": identity.refresh_rate,
        "logical_cores": identity.logical_cores,
        "time_zone": identity.time_zone,
        "languages": list(identity.languages),
    }
