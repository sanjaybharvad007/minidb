"""Crash testing: kill the engine at a chosen write and check what recovery brings back (docs/testing.md).

The workload is a bank. Every transfer is one transaction that takes money from one account, gives it
to another and writes a ledger row. After a crash the database is reopened and four things must hold:

  consistent   every tree and every index passes the engine's own structural check
  atomic       the balances sum to what they did at the start
  durable      every transfer whose COMMIT was answered "ok" is in the ledger
  exact        the ledger is a prefix of the transfers attempted, and the balances are exactly what
               replaying that prefix gives
"""
from __future__ import annotations

import random
from dataclasses import dataclass

from .client import Engine, EngineDied, SqlError, remove

ACCOUNTS = 40
START_BALANCE = 1000


@dataclass
class Transfer:
    number: int
    source: int
    target: int
    amount: int


def transfers(count: int, seed: int) -> list[Transfer]:
    rng = random.Random(seed)
    out = []
    for number in range(1, count + 1):
        source, target = rng.sample(range(1, ACCOUNTS + 1), 2)
        out.append(Transfer(number, source, target, rng.randint(1, 50)))
    return out


SETUP = [
    "BEGIN",
    "CREATE TABLE accounts (id INTEGER PRIMARY KEY, balance INTEGER, owner TEXT)",
    "CREATE TABLE ledger (id INTEGER PRIMARY KEY, source INTEGER, target INTEGER, amount INTEGER, note TEXT)",
    "INSERT INTO accounts VALUES " + ", ".join(f"({i}, {START_BALANCE}, 'owner {i}')" for i in range(1, ACCOUNTS + 1)),
    "CREATE INDEX ledger_source ON ledger(source)",
    "CREATE INDEX accounts_balance ON accounts(balance)",
    "COMMIT",
]


class Violation(Exception):
    """A property was already broken when the client came back after a crash."""


class Progress:
    """What the client knows: how far it got, and which commits were acknowledged."""

    def __init__(self):
        self.setup_acknowledged = False
        self.acknowledged = 0       # transfers whose COMMIT returned ok
        self.attempted = 0          # transfers whose COMMIT was sent


def workload(engine: Engine, plan: list[Transfer], progress: Progress, checkpoint_every: int = 0) -> None:
    """Runs setup (if needed) and the transfers not yet attempted. Raises EngineDied when the engine dies."""
    if not progress.setup_acknowledged:
        tables = engine.send("SELECT COUNT(*) FROM accounts")
        if not tables["ok"]:
            for statement in SETUP:
                engine.execute(statement)
        progress.setup_acknowledged = True
    # A client that comes back after a crash does not know whether its last COMMIT took effect:
    # it asks the database how far the ledger got and continues from there.
    done = engine.rows("SELECT COUNT(*) FROM ledger")[0][0]
    if done < progress.acknowledged:
        raise Violation(f"durable: {progress.acknowledged} transfers were acknowledged but the ledger has {done}")
    if done > progress.attempted:
        raise Violation("exact: the ledger holds transfers that were never attempted")
    progress.acknowledged = progress.attempted = done
    for transfer in plan[done:]:
        engine.execute("BEGIN")
        engine.execute(f"UPDATE accounts SET balance = balance - {transfer.amount} WHERE id = {transfer.source}")
        engine.execute(f"UPDATE accounts SET balance = balance + {transfer.amount} WHERE id = {transfer.target}")
        # A long note makes ledger rows large, so that the ledger's tree splits within a short test.
        note = f"transfer {transfer.number} " + "x" * 300
        engine.execute(f"INSERT INTO ledger VALUES ({transfer.number}, {transfer.source}, {transfer.target}, {transfer.amount}, '{note}')")
        progress.attempted = transfer.number
        engine.execute("COMMIT")
        progress.acknowledged = transfer.number
        if checkpoint_every and transfer.number % checkpoint_every == 0:
            engine.execute("CHECKPOINT")


def verify(path, plan: list[Transfer], progress: Progress, defect: str | None = None) -> str | None:
    """Reopens the database without faults and returns the first violated property, or None."""
    try:
        engine = Engine(path, defect=defect)
    except Exception as error:      # the engine could not even start
        return f"consistent: cannot open ({error})"
    try:
        try:
            engine.check()
        except SqlError as error:
            return f"consistent: {error}"
        except EngineDied as error:
            return f"consistent: the engine died while checking ({error})"
        try:
            ledger = engine.rows("SELECT id, source, target, amount FROM ledger ORDER BY id")
            balances = dict(engine.rows("SELECT id, balance FROM accounts ORDER BY id"))
        except SqlError as error:
            if "no such table" in str(error) and not progress.setup_acknowledged:
                return None         # the crash came before setup was committed: an empty database is right
            return f"durable: {error}" if "no such table" in str(error) else f"consistent: {error}"
        except EngineDied as error:
            return f"consistent: the engine died while reading ({error})"
        if sum(balances.values()) != ACCOUNTS * START_BALANCE or len(balances) != ACCOUNTS:
            return f"atomic: balances sum to {sum(balances.values())}, not {ACCOUNTS * START_BALANCE}"
        if len(ledger) < progress.acknowledged:
            return f"durable: {progress.acknowledged} transfers were acknowledged but the ledger has {len(ledger)}"
        expected = [[t.number, t.source, t.target, t.amount] for t in plan[:len(ledger)]]
        if ledger != expected or len(ledger) > progress.attempted:
            return "exact: the ledger is not a prefix of the transfers attempted"
        model = {i: START_BALANCE for i in range(1, ACCOUNTS + 1)}
        for t in plan[:len(ledger)]:
            model[t.source] -= t.amount
            model[t.target] += t.amount
        if balances != model:
            return "exact: balances differ from replaying the ledger"
        # The index must find the same rows as a scan.
        by_index = engine.rows("SELECT COUNT(*) FROM ledger WHERE source = 1")
        engine.execute("SET plan = scan")
        if by_index != engine.rows("SELECT COUNT(*) FROM ledger WHERE source = 1"):
            return "consistent: an index and a scan disagree"
        return None
    finally:
        engine.close()


def count_operations(path, plan: list[Transfer], checkpoint_every: int = 0, auto_checkpoint: int = 0) -> int:
    """The number of write, sync and truncate operations the whole workload performs when nothing fails."""
    remove(path)
    with Engine(path) as engine:
        if auto_checkpoint:
            engine.execute(f"SET checkpoint_frames = {auto_checkpoint}")
        workload(engine, plan, Progress(), checkpoint_every)
        return engine.send(".ops")["ops"]


def crash_run(path, plan: list[Transfer], crash_at: int, seed: int = 1, defect: str | None = None, checkpoint_every: int = 0,
              auto_checkpoint: int = 0, second_crash_at: int | None = None, env: dict | None = None) -> dict:
    """One experiment: start from nothing, crash at operation `crash_at`, optionally restart and crash again,
    then verify. Returns {"died": bool, "violation": str or None, "acknowledged": n}."""
    remove(path)
    progress = Progress()
    died = False
    for attempt, point in enumerate([crash_at, second_crash_at]):
        if point is None:
            break
        engine = None
        try:
            engine = Engine(path, crash_at=point, crash_seed=seed + 1000 * attempt, defect=defect, env=env)
            if auto_checkpoint:
                engine.execute(f"SET checkpoint_frames = {auto_checkpoint}")
            workload(engine, plan, progress, checkpoint_every)
            engine.close()
            break                   # the workload finished before the crash point
        except EngineDied:
            died = True
        except Violation as violation:
            engine.close()
            return {"died": died, "violation": str(violation), "acknowledged": progress.acknowledged}
        except SqlError as error:
            # After a first crash a defective engine can come back with a broken database.
            engine.close()
            return {"died": died, "violation": f"consistent: {error}", "acknowledged": progress.acknowledged}
    return {"died": died, "violation": verify(path, plan, progress, defect), "acknowledged": progress.acknowledged}
