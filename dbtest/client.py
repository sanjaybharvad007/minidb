"""Start a minidb process and send it statements."""
from __future__ import annotations

import json
import os
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BINARY = ROOT / "engine" / "target" / "release" / "minidb"


class EngineDied(Exception):
    """The engine exited instead of answering (in crash tests: on purpose)."""


class SqlError(Exception):
    pass


class Engine:
    """One minidb process on one database file.

    `crash_at=n` makes the process die at its n-th write, sync or truncate, leaving the files as a power
    cut could have (see engine/src/vfs.rs); `defect` switches on one of the planted mistakes.
    """
