"""Shared by the experiment scripts."""
import json
import shutil
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))
RESULTS = ROOT / "results"
SCRATCH = ROOT / "artifacts"


def scratch(name: str) -> Path:
    path = SCRATCH / name
    shutil.rmtree(path, ignore_errors=True)
    path.mkdir(parents=True)
    return path


def save(name: str, payload) -> None:
    RESULTS.mkdir(exist_ok=True)
    (RESULTS / f"{name}.json").write_text(json.dumps(payload, indent=1) + "\n")
    print(f"wrote results/{name}.json", flush=True)


def load(name: str):
    return json.loads((RESULTS / f"{name}.json").read_text())
