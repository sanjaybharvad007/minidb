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


def load(engine: Engine, table: str, rows, batch: int = 500) -> float:
    """Inserts rows (an iterable of SQL value tuples as strings) in one transaction; returns seconds."""
    begin = time.perf_counter()
    engine.execute("BEGIN")
    chunk = []
    for row in rows:
        chunk.append(row)
        if len(chunk) == batch:
            engine.execute(f"INSERT INTO {table} VALUES {', '.join(chunk)}")
            chunk = []
    if chunk:
        engine.execute(f"INSERT INTO {table} VALUES {', '.join(chunk)}")
    engine.execute("COMMIT")
    return time.perf_counter() - begin
