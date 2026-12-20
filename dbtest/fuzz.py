"""Differential testing: the same random statements on minidb and on SQLite (docs/testing.md).

SQLite is the reference. The generator stays inside the part of SQL where the two are meant to agree:
typed columns, integer arithmetic that cannot overflow, reals that are multiples of 1/4 (so that sums
are exact whatever order they are added in), and ORDER BY clauses that end in the primary key whenever
the order of the result is compared.
"""
from __future__ import annotations

import math
import random
import sqlite3
from dataclasses import dataclass, field

from .client import Engine, SqlError

WORDS = ["ant", "bee", "cat", "dog", "eel", "fox", "gnu", "hen", "Ibis", "jay", "", "kiwi kiwi", "it's"]


@dataclass
class TableSpec:
    name: str
    columns: list[tuple[str, str]]          # (name, kind), the first is the primary key
    next_id: int = 1
    indexed: set = field(default_factory=set)


class Generator:
    """Produces statements; remembers the schema it has created."""

    def __init__(self, seed: int):
        self.rng = random.Random(seed)
        self.tables: list[TableSpec] = []
        self.index_count = 0

    # -- values and expressions -----------------------------------------------------------------

    def value(self, kind: str, null: float = 0.1) -> str:
        r = self.rng
        if r.random() < null:
            return "NULL"
        if kind == "INTEGER":
            return str(r.randint(-5, 30))
        if kind == "REAL":
            return repr(r.randint(-20, 80) / 4)
        return "'" + r.choice(WORDS).replace("'", "''") + "'"

    def column(self, table: TableSpec, kind: str | None = None, alias: str | None = None) -> str | None:
        names = [n for n, k in table.columns if kind is None or k == kind]
        if not names:
            return None
        name = self.rng.choice(names)
        return f"{alias}.{name}" if alias else name
