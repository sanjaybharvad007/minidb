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

    def __init__(self, path: str | Path, cache_pages: int = 2000, crash_at: int | None = None, crash_seed: int = 1,
                 defect: str | None = None, sync: bool = True, env: dict | None = None):
        env = {**os.environ, **(env or {})}
        for name in ("DB_CRASH_AT", "DB_CRASH_SEED", "DB_DEFECT", "DB_SYNC"):
            env.pop(name, None)
        if crash_at is not None:
            env["DB_CRASH_AT"] = str(crash_at)
            env["DB_CRASH_SEED"] = str(crash_seed)
        if defect:
            env["DB_DEFECT"] = defect
        if not sync:
            env["DB_SYNC"] = "off"
        self.path = Path(path)
        self.process = subprocess.Popen([str(BINARY), str(path), "--cache", str(cache_pages)], stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, env=env, text=True, bufsize=1)

    def send(self, line: str) -> dict:
        """One statement, one answer as a dict. Raises EngineDied if the process is gone."""
        try:
            self.process.stdin.write(line.replace("\n", " ") + "\n")
            self.process.stdin.flush()
            answer = self.process.stdout.readline()
        except (BrokenPipeError, OSError):
            answer = ""
        if not answer:
            self.process.wait()
            raise EngineDied(f"exit status {self.process.returncode}")
        return json.loads(answer)

    def execute(self, sql: str) -> dict:
        answer = self.send(sql)
        if not answer["ok"]:
            raise SqlError(answer["error"])
        return answer

    def rows(self, sql: str) -> list[list]:
        return self.execute(sql)["rows"]

    def explain(self, sql: str) -> list[str]:
        return [row[0] for row in self.rows("EXPLAIN " + sql)]

    def stats(self) -> dict:
        return self.send(".stats")

    def check(self) -> list[str]:
        answer = self.send(".check")
        if not answer["ok"]:
            raise SqlError(answer["error"])
        return answer["report"]

    def close(self) -> None:
        if self.process.poll() is None:
            self.process.stdin.close()
            self.process.wait()
        self.process.stdout.close()

    def kill(self) -> None:
        """kill -9: whatever was not written is gone."""
        self.process.kill()
        self.process.wait()
        self.process.stdout.close()

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()


def remove(path: str | Path) -> None:
    for name in (str(path), str(path) + "-wal"):
        if os.path.exists(name):
            os.remove(name)
