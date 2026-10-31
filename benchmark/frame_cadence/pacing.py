from __future__ import annotations

import ctypes
import threading
import time
from collections.abc import Callable, Sequence
from dataclasses import dataclass

THREAD_TIME_CONSTRAINT_POLICY = 2
THREAD_TIME_CONSTRAINT_POLICY_COUNT = 4


class TimeConstraintPolicy(ctypes.Structure):
    _fields_ = [
        ("period", ctypes.c_uint32),
        ("computation", ctypes.c_uint32),
        ("constraint", ctypes.c_uint32),
        ("preemptible", ctypes.c_int),
    ]


class MachTimebase(ctypes.Structure):
    _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]


_system = ctypes.CDLL("/usr/lib/libSystem.dylib")
_system.mach_thread_self.restype = ctypes.c_uint32
_system.mach_absolute_time.restype = ctypes.c_uint64
_system.mach_wait_until.argtypes = [ctypes.c_uint64]
_system.thread_policy_set.argtypes = [
    ctypes.c_uint32,
    ctypes.c_int,
    ctypes.c_void_p,
    ctypes.c_uint32,
]
_timebase = MachTimebase()
_system.mach_timebase_info(ctypes.byref(_timebase))


def ticks_from_ms(milliseconds: float) -> int:
    return round(milliseconds * 1e6 * _timebase.denom / _timebase.numer)


def ms_from_ticks(ticks: int) -> float:
    return ticks * _timebase.numer / _timebase.denom / 1e6


def deadlines_ms(delays_ms: Sequence[float]) -> list[float]:
    offsets, total = [], 0.0
    for delay in delays_ms:
        offsets.append(total)
        total += delay
    return offsets


def make_current_thread_realtime(period_ms: float = 8.0) -> int:
    policy = TimeConstraintPolicy(
        ticks_from_ms(period_ms), ticks_from_ms(1.0), ticks_from_ms(2.0), 1
    )
    return _system.thread_policy_set(
        _system.mach_thread_self(),
        THREAD_TIME_CONSTRAINT_POLICY,
        ctypes.byref(policy),
        THREAD_TIME_CONSTRAINT_POLICY_COUNT,
    )


@dataclass
class Paced:
    policy_result: int | None
    lateness_ms: list[float]


def pace(
    actions: Sequence[Callable[[], object]],
    delays_ms: Sequence[float],
    realtime: bool,
) -> Paced:
    result = Paced(None, [])

    def body() -> None:
        if realtime:
            result.policy_result = make_current_thread_realtime()
        start = _system.mach_absolute_time()
        for action, offset in zip(actions, deadlines_ms(delays_ms), strict=True):
            target = start + ticks_from_ms(offset)
            if realtime:
                _system.mach_wait_until(target)
            else:
                remaining = ms_from_ticks(target - _system.mach_absolute_time())
                if remaining > 0:
                    time.sleep(remaining / 1000)
            result.lateness_ms.append(
                ms_from_ticks(_system.mach_absolute_time() - target)
            )
            action()

    thread = threading.Thread(target=body, name="e16-pacer")
    thread.start()
    thread.join()
    return result
