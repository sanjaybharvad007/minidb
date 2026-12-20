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
