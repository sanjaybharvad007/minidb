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

    def number(self, table: TableSpec, alias: str | None, depth: int = 0) -> tuple[str, str]:
        """An arithmetic expression and its type."""
        r = self.rng
        choice = r.random()
        if choice < 0.45 or depth >= 2:
            kind = r.choice(["INTEGER", "INTEGER", "REAL"])
            column = self.column(table, kind, alias)
            if column:
                return column, kind
            return str(r.randint(0, 9)), "INTEGER"
        if choice < 0.6:
            return (str(r.randint(-3, 12)), "INTEGER") if r.random() < 0.7 else (repr(r.randint(-8, 20) / 4), "REAL")
        (left, lk), (right, rk) = self.number(table, alias, depth + 1), self.number(table, alias, depth + 1)
        kind = "REAL" if "REAL" in (lk, rk) else "INTEGER"
        # % only between integers: SQLite converts real operands of % to integers first.
        ops = ["+", "-", "*", "/"] + (["%"] if kind == "INTEGER" else [])
        op = r.choice(ops)
        if op == "*" and depth == 0:
            right, rk = str(r.randint(-3, 3)), "INTEGER"   # keep products small
            kind = lk
        if r.random() < 0.15:
            return f"ABS({left} {op} {right})", kind
        return f"({left} {op} {right})", kind

    def condition(self, table: TableSpec, alias: str | None = None, depth: int = 0) -> str:
        r = self.rng
        choice = r.random()
        if depth < 2 and choice < 0.25:
            joiner = r.choice(["AND", "AND", "OR"])
            return f"({self.condition(table, alias, depth + 1)} {joiner} {self.condition(table, alias, depth + 1)})"
        if depth < 2 and choice < 0.3:
            return f"NOT {self.condition(table, alias, depth + 1)}"
        name, kind = r.choice(table.columns)
        column = f"{alias}.{name}" if alias else name
        choice = r.random()
        if choice < 0.12:
            return f"{column} IS {'NOT ' if r.random() < 0.5 else ''}NULL"
        if choice < 0.24:
            low, high = sorted([self.value(kind, 0), self.value(kind, 0)], key=lambda v: (len(v), v) if kind != "TEXT" else (0, v))
            return f"{column} {'NOT ' if r.random() < 0.2 else ''}BETWEEN {low} AND {high}"
        if choice < 0.34:
            items = ", ".join(self.value(kind, 0.1) for _ in range(r.randint(1, 4)))
            return f"{column} {'NOT ' if r.random() < 0.3 else ''}IN ({items})"
        op = r.choice(["=", "=", "<", "<=", ">", ">=", "!="])
        if kind != "TEXT" and r.random() < 0.3:
            expression, _ = self.number(table, alias)
            return f"{expression} {op} {self.value(r.choice(['INTEGER', 'REAL']), 0.05)}"
        if kind == "INTEGER" and r.random() < 0.2:
            return f"{column} {op} {self.value('REAL', 0)}"   # an integer column against a real literal
        if r.random() < 0.15:
            return f"{self.value(kind, 0)} {op} {column}"
        return f"{column} {op} {self.value(kind, 0.03)}"

    # -- statements --------------------------------------------------------------------------------

    def create_table(self) -> str:
        r = self.rng
        name = f"t{len(self.tables)}"
        columns = [("id", "INTEGER")]
        for letter in "abcdefg"[: r.randint(2, 5)]:
            columns.append((letter, r.choice(["INTEGER", "INTEGER", "REAL", "TEXT"])))
        self.tables.append(TableSpec(name, columns))
        body = ", ".join(f"{n} {k}{' PRIMARY KEY' if i == 0 else ''}" for i, (n, k) in enumerate(columns))
        return f"CREATE TABLE {name} ({body})"

    def create_index(self) -> str | None:
        table = self.rng.choice(self.tables)
        free = [n for n, _ in table.columns[1:] if n not in table.indexed]
        if not free:
            return None
        column = self.rng.choice(free)
        table.indexed.add(column)
        self.index_count += 1
        return f"CREATE INDEX ix{self.index_count} ON {table.name}({column})"

    def insert(self) -> str:
        r = self.rng
        table = r.choice(self.tables)
        rows = []
        for _ in range(r.choice([1, 1, 3, 8, 20])):
            if r.random() < 0.04 and table.next_id > 1:
                row_id = r.randint(1, table.next_id - 1)        # usually a duplicate key: both must refuse
            else:
                row_id = table.next_id
                table.next_id += r.choice([1, 1, 1, 2, 5])
            rows.append("(" + ", ".join([str(row_id)] + [self.value(k) for _, k in table.columns[1:]]) + ")")
        return f"INSERT INTO {table.name} VALUES {', '.join(rows)}"

    def update(self) -> str:
        r = self.rng
        table = r.choice(self.tables)
        sets = []
        for name, kind in r.sample(table.columns[1:], r.randint(1, min(2, len(table.columns) - 1))):
            if kind == "TEXT":
                sets.append(f"{name} = {self.value(kind)}")
            elif kind == "INTEGER":
                other = self.column(table, "INTEGER")
                sets.append(f"{name} = {r.choice([f'{other} + 1', f'{name} * 2', self.value(kind), f'{other} / 2', f'ABS({name})'])}")
            else:
                sets.append(f"{name} = {r.choice([f'{name} + 0.5', self.value(kind), f'{name} * 2', f'{name} - id'])}")
        where = f" WHERE {self.condition(table)}" if r.random() < 0.85 else ""
        return f"UPDATE {table.name} SET {', '.join(sets)}{where}"

    def delete(self) -> str:
        table = self.rng.choice(self.tables)
        return f"DELETE FROM {table.name} WHERE {self.condition(table)}"

    def select(self) -> tuple[str, bool]:
        """A query, and whether its result order is fully determined."""
        r = self.rng
        kind = r.random()
        if kind < 0.3 and len(self.tables) >= 2:
            return self.join_select()
        table = r.choice(self.tables)
        where = f" WHERE {self.condition(table)}" if r.random() < 0.8 else ""
        if kind < 0.55:
            return self.aggregate_select(table, where)
        items = ["*"] if r.random() < 0.3 else [self.number(table, None)[0] if r.random() < 0.4 else self.column(table) for _ in range(r.randint(1, 4))]
        distinct = "DISTINCT " if r.random() < 0.1 else ""
        sql = f"SELECT {distinct}{', '.join(items)} FROM {table.name}{where}"
        if r.random() < 0.5 and not distinct:
            keys = [f"{self.column(table)}{r.choice(['', ' DESC', ' ASC'])}" for _ in range(r.randint(0, 2))] + [f"id{r.choice(['', ' DESC'])}"]
            sql += f" ORDER BY {', '.join(keys)}"
            if r.random() < 0.5:
                sql += f" LIMIT {r.randint(0, 12)}"
            return sql, True
        return sql, False

    def aggregate_select(self, table: TableSpec, where: str) -> tuple[str, bool]:
        r = self.rng
        aggregates = []
        for _ in range(r.randint(1, 3)):
            function = r.choice(["COUNT", "SUM", "AVG", "MIN", "MAX", "COUNT(*)"])
            if function == "COUNT(*)":
                aggregates.append(function)
            elif function in ("SUM", "AVG"):
                numeric = self.column(table, r.choice(["INTEGER", "REAL"])) or "id"
                aggregates.append(f"{function}({numeric})")
            else:
                aggregates.append(f"{function}({self.column(table)})")
        if r.random() < 0.3:
            aggregates[0] = f"{aggregates[0]} + 1" if "MIN" not in aggregates[0] and "MAX" not in aggregates[0] else aggregates[0]
        if r.random() < 0.6:
            groups = list(dict.fromkeys(self.column(table) for _ in range(r.randint(1, 2))))
            sql = f"SELECT {', '.join(groups + aggregates)} FROM {table.name}{where} GROUP BY {', '.join(groups)}"
            if r.random() < 0.4:
                # Group columns are unique per row of the result, so ordering by all of them is a total order.
                return sql + " ORDER BY " + ", ".join(f"{i + 1}{r.choice(['', ' DESC'])}" for i in range(len(groups))), True
            return sql, False
        return f"SELECT {', '.join(aggregates)} FROM {table.name}{where}", True

    def join_select(self) -> tuple[str, bool]:
        r = self.rng
        count = 3 if len(self.tables) >= 3 and r.random() < 0.3 else 2
        tables = r.sample(self.tables, count)
        aliases = ["x", "y", "z"][:count]
        parts = [f"{tables[0].name} {aliases[0]}"]
        for i in range(1, count):
            left = r.randrange(i)
            left_column = self.column(tables[left], "INTEGER", aliases[left])
            right_column = f"{aliases[i]}.id" if r.random() < 0.5 else self.column(tables[i], "INTEGER", aliases[i])
            on = f"{left_column} = {right_column}"
            if r.random() < 0.2:
                on = f"{right_column} = {left_column}"
            if r.random() < 0.25:
                on += f" AND {self.condition(tables[i], aliases[i], 1)}"
            if r.random() < 0.08:
                on = f"{left_column} < {right_column} AND {aliases[i]}.id < 6 AND {aliases[left]}.id < 6"   # no equality: nested loop
            parts.append(f"JOIN {tables[i].name} {aliases[i]} ON {on}")
        where = []
        for table, alias in zip(tables, aliases):
            if r.random() < 0.4:
                where.append(self.condition(table, alias, 1))
        where_sql = f" WHERE {' AND '.join(where)}" if where else ""
        if r.random() < 0.3:
            group = self.column(tables[0], None, aliases[0])
            numeric = self.column(tables[-1], "INTEGER", aliases[-1])
            return f"SELECT {group}, COUNT(*), SUM({numeric}) FROM {' '.join(parts)}{where_sql} GROUP BY {group}", False
        items = [self.column(t, None, a) for t, a in zip(tables, aliases) for _ in range(r.randint(1, 2))]
        sql = f"SELECT {', '.join(items)} FROM {' '.join(parts)}{where_sql}"
        if r.random() < 0.4:
            sql += " ORDER BY " + ", ".join(f"{a}.id" for a in aliases) + (f" LIMIT {r.randint(1, 15)}" if r.random() < 0.5 else "")
            return sql, True
        return sql, False


def same_value(a, b) -> bool:
    if isinstance(a, float) or isinstance(b, float):
        if not (isinstance(a, float) and isinstance(b, float)):
            return False      # 2 and 2.0 are different answers
        return math.isclose(a, b, rel_tol=1e-9, abs_tol=1e-9)
    return type(a) is type(b) and a == b


def same_rows(a: list, b: list, ordered: bool) -> bool:
    if len(a) != len(b):
        return False
    if not ordered:
        # Exact values, not rounded ones: with a rounded key two nearly equal numbers tie, and the two
        # lists can then put them in different orders although they hold the same rows.
        key = lambda row: [(0, 0, "") if v is None else (2, 0, v) if isinstance(v, str) else (1, v, "") for v in row]
        a, b = sorted(a, key=key), sorted(b, key=key)
    return all(len(x) == len(y) and all(same_value(p, q) for p, q in zip(x, y)) for x, y in zip(a, b))


@dataclass
class Report:
    statements: int = 0
    selects: int = 0
    rows_compared: int = 0
    both_refused: int = 0
    by_kind: dict = field(default_factory=dict)
    mismatches: list = field(default_factory=list)


def run(seed: int, path, statements: int = 300, defect: str | None = None, restart_every: int = 0) -> Report:
    """One random workload on both engines. Any difference is recorded in the report's `mismatches`.

    With `restart_every`, minidb is closed and reopened that often, so that what is compared has also
    been through the log, a checkpoint and recovery.
    """
    generator = Generator(seed)
    rng = random.Random(seed * 7919 + 1)
    reference = sqlite3.connect(":memory:", isolation_level=None)
    engine = Engine(path, cache_pages=rng.choice([24, 200, 2000]), defect=defect)
    report = Report()
    in_transaction = False

    def both(sql: str, kind: str, ordered: bool = False) -> None:
        report.statements += 1
        report.by_kind[kind] = report.by_kind.get(kind, 0) + 1
        try:
            expected = [list(row) for row in reference.execute(sql).fetchall()]
            failed = None
        except sqlite3.Error as error:
            expected, failed = None, str(error)
        try:
            got = engine.execute(sql)["rows"]
        except SqlError as error:
            if failed is None:
                report.mismatches.append({"sql": sql, "minidb": f"error: {error}", "sqlite": "ok"})
            else:
                report.both_refused += 1
            return
        if failed is not None:
            report.mismatches.append({"sql": sql, "minidb": "ok", "sqlite": f"error: {failed}"})
        elif kind == "select":
            report.selects += 1
            report.rows_compared += len(expected)
            if not same_rows(got, expected, ordered):
                report.mismatches.append({"sql": sql, "minidb": got[:6], "sqlite": expected[:6], "rows": (len(got), len(expected))})

    try:
        for _ in range(rng.randint(2, 3)):
            both(generator.create_table(), "create table")
        for _ in range(6):
            both(generator.insert(), "insert")
        for step in range(statements):
            choice = rng.random()
            if choice < 0.50:
                sql, ordered = generator.select()
                both(sql, "select", ordered)
            elif choice < 0.68:
                both(generator.insert(), "insert")
            elif choice < 0.78:
                both(generator.update(), "update")
            elif choice < 0.84:
                both(generator.delete(), "delete")
            elif choice < 0.87:
                index = generator.create_index()
                if index:
                    both(index, "create index")
            elif choice < 0.93:
                if in_transaction:
                    both(rng.choice(["COMMIT", "ROLLBACK"]), "transaction")
                else:
                    both("BEGIN", "transaction")
                in_transaction = not in_transaction
            elif choice < 0.96:
                engine.execute("ANALYZE")                # minidb only: must never change an answer
            else:
                # Planner settings must never change an answer either.
                engine.execute(rng.choice(["SET plan = auto", "SET plan = scan", "SET plan = index", "SET join = auto", "SET join = hash", "SET join = index"]))
            if restart_every and step % restart_every == restart_every - 1 and not in_transaction:
                if rng.random() < 0.5:
                    engine.execute("CHECKPOINT")
                engine.close()
                engine = Engine(path, cache_pages=rng.choice([24, 200, 2000]), defect=defect)
        if in_transaction:
            both("COMMIT", "transaction")
        # At the end the whole database must be the same, and every tree and index consistent.
        for table in generator.tables:
            both(f"SELECT * FROM {table.name} ORDER BY id", "select", True)
        if defect != "stale-index":      # that defect is what the comparison with SQLite has to find on its own
            engine.check()
    except SqlError as error:
        report.mismatches.append({"sql": ".check", "minidb": f"error: {error}", "sqlite": "-"})
    finally:
        engine.close()
        reference.close()
    return report
