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
