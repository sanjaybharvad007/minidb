"""Run every experiment and draw the figures. About 12 minutes on two cores."""
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
for script in ("exp_fuzz.py", "exp_crash.py", "exp_planner.py", "exp_storage.py", "make_figures.py"):
    print(f"== {script}", flush=True)
    subprocess.run([sys.executable, str(HERE / script)], check=True, cwd=HERE)
