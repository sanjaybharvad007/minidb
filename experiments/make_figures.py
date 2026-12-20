"""Draw results/figures/*.png from results/*.json."""
import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt
from common import RESULTS, load

BLUE, ORANGE, AQUA, YELLOW = "#257de0", "#f47230", "#00b894", "#f2a600"
INK, MUTED, GRID = "#191919", "#666666", "#e6e6e6"
FIGURES = RESULTS / "figures"

plt.rcParams.update({"font.size": 10, "axes.edgecolor": MUTED, "axes.labelcolor": INK, "xtick.color": MUTED, "ytick.color": MUTED,
                     "axes.spines.top": False, "axes.spines.right": False, "axes.grid": True, "grid.color": GRID,
                     "axes.axisbelow": True, "figure.dpi": 140, "savefig.bbox": "tight", "legend.frameon": False})


def finish(fig, name):
    FIGURES.mkdir(parents=True, exist_ok=True)
    fig.savefig(FIGURES / name)
    plt.close(fig)
    print("wrote", name)


def title(ax, text):
    ax.set_title(text, loc="left", color=INK, fontsize=10.5)


def crash_defects():
    data = load("crash")
    rows = [("correct engine", 0, data["correct"][0]["runs"])] + [(d["defect"], d["violations"], d["runs"]) for d in data["defects"]]
    fig, ax = plt.subplots(figsize=(6.6, 3.4))
    names = [r[0] for r in rows][::-1]
    shares = [100 * r[1] / r[2] for r in rows][::-1]
    ax.barh(names, shares, color=[BLUE if n == "correct engine" else ORANGE for n in names], height=0.6)
    for y, (share, row) in enumerate(zip(shares, rows[::-1])):
        ax.text(share + 1.2, y, f"{row[1]} of {row[2]}", va="center", color=INK, fontsize=9)
    ax.set_xlim(0, 100)
    ax.grid(axis="y", visible=False)
    ax.set_xlabel("crash points at which recovery broke a property, %")
    title(ax, "Crash at every write, four seeds each: what each planted defect costs")
    finish(fig, "crash_defects.png")
