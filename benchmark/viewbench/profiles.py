from __future__ import annotations

from dataclasses import asdict, dataclass
from typing import Final

DEFAULT_SEED: Final = 20261112
CSS_PX_MM: Final = 0.159


@dataclass(frozen=True)
class Link:
    delay_ms: float
    jitter_ms: float
    loss: float
    rate_kbps: float
    queue_ms: float


@dataclass(frozen=True)
class NetworkProfile:
    name: str
    down: Link
    up: Link

    def helper_json(self, seed: int = DEFAULT_SEED) -> dict[str, object]:
        return {
            "name": self.name,
            "seed": seed,
            "down": asdict(self.down),
            "up": asdict(self.up),
        }


def _symmetric(
    name: str,
    delay_ms: float,
    jitter_ms: float,
    loss: float,
    down_kbps: float,
    up_kbps: float,
    queue_ms: float,
) -> NetworkProfile:
    return NetworkProfile(
        name,
        Link(delay_ms, jitter_ms, loss, down_kbps, queue_ms),
        Link(delay_ms, jitter_ms, loss, up_kbps, queue_ms),
    )


NETWORKS: Final[dict[str, NetworkProfile]] = {
    profile.name: profile
    for profile in (
        _symmetric("wifi", 2, 1, 0.0, 50_000, 50_000, 100),
        _symmetric("mobile", 35, 10, 0.005, 6_000, 2_000, 200),
        _symmetric("relayed", 150, 20, 0.005, 6_000, 2_000, 200),
        _symmetric("horrible", 200, 60, 0.05, 400, 150, 500),
    )
}

ANDROID_UA: Final = (
    "Mozilla/5.0 (Linux; Android 14; SM-F946B) AppleWebKit/537.36 "
    "(KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36"
)


@dataclass(frozen=True)
class DeviceProfile:
    name: str
    width: int
    height: int
    scale: float
    touch: bool
    mobile: bool
    user_agent: str | None
    playwright_device: str | None = None

    @property
    def phone(self) -> bool:
        return self.touch


DEVICES: Final[dict[str, DeviceProfile]] = {
    device.name: device
    for device in (
        DeviceProfile("fold-cover", 475, 605, 2.625, True, True, ANDROID_UA),
        DeviceProfile("pixel7", 412, 839, 2.625, True, True, None, "Pixel 7"),
        DeviceProfile("desktop", 1440, 900, 2.0, False, False, None),
        DeviceProfile("fold-open", 840, 700, 2.625, True, True, ANDROID_UA),
        DeviceProfile(
            "tablet", 820, 1180, 2.0, True, True, ANDROID_UA.replace(" Mobile", "")
        ),
    )
}
