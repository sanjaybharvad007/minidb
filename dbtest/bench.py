"""Helpers for the timing experiments."""
from __future__ import annotations

import statistics
import time

from .client import Engine


def timed(engine: Engine, sql: str, repeats: int = 5) -> tuple[float, list]:
    """Median wall time of a statement in milliseconds (measured at the client), and its rows."""
    samples, rows = [], None
    for _ in range(repeats):
        begin = time.perf_counter()
        rows = engine.rows(sql)
        samples.append((time.perf_counter() - begin) * 1000)
    return statistics.median(samples), rows
