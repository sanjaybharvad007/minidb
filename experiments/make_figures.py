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


def access_path():
    rows = load("planner")["uniform"]
    fig, ax = plt.subplots(figsize=(6.4, 3.8))
    xs = [100 * r["fraction"] for r in rows]
    ax.plot(xs, [r["scan_ms"] for r in rows], color=BLUE, lw=2, marker="o", ms=6)
    ax.plot(xs, [r["index_ms"] for r in rows], color=ORANGE, lw=2, marker="o", ms=6)
    ax.text(xs[0], rows[0]["scan_ms"] * 1.5, "full scan", color=BLUE, ha="left")
    ax.text(0.2, 1.7, "through the index", color=ORANGE, ha="left")
    for x, label, y in ((25, "first guess\nswitches at 25%", 1.0), (3.33, "measured cost\nswitches at 3.3%", 0.42)):
        ax.axvline(x, color=MUTED, lw=1, ls="--")
        ax.text(x * 0.93, y, label, color=MUTED, fontsize=8.5, ha="right", va="bottom")
    ax.set_xscale("log")
    ax.set_yscale("log")
    ax.set_ylim(0.3, 6000)
    ax.set_xlabel("rows matched by the range condition, % of 200,000")
    ax.set_ylabel("query time, ms")
    title(ax, "One query, two plans: where the index stops paying")
    finish(fig, "access_path.png")


def skew():
    rows = load("planner")["skewed"]
    fig, ax = plt.subplots(figsize=(6.6, 3.7))
    xs = [100 * r["fraction"] for r in rows]
    for name, color, label in (("first guess", ORANGE, "first guess"), ("measured lookup cost", YELLOW, "measured lookup cost"),
                               ("measured lookup cost and histograms", BLUE, "measured cost and histograms")):
        ax.plot(xs, [r["planner"][name]["regret"] for r in rows], color=color, lw=2, marker="o", ms=6, label=label)
    ax.set_yscale("log")
    ax.set_ylim(0.7, 60)
    ax.set_yticks([1, 3, 10, 30], ["1", "3", "10", "30"])
    ax.set_xlabel("rows actually matched, % of 200,000 (skewed column)")
    ax.set_ylabel("time of the chosen plan / time of the better plan")
    ax.legend(loc="upper center", bbox_to_anchor=(0.5, -0.2), ncol=3, fontsize=9, columnspacing=1.2)
    title(ax, "Skewed data: how much slower than the better plan")
    finish(fig, "skew.png")


def joins():
    rows = load("planner")["joins"]
    fig, ax = plt.subplots(figsize=(6.2, 3.7))
    xs = [r["outer_rows"] for r in rows]
    ax.plot(xs, [r["hash_ms"] for r in rows], color=BLUE, lw=2, marker="o", ms=6)
    ax.plot(xs, [r["index_ms"] for r in rows], color=ORANGE, lw=2, marker="o", ms=6)
    ax.text(xs[0], rows[0]["hash_ms"] * 1.6, "hash join", color=BLUE, ha="left")
    ax.text(25, 0.2, "index join", color=ORANGE, ha="left")
    ax.set_xscale("log")
    ax.set_yscale("log")
    ax.set_ylim(0.1, 20000)
    ax.set_xlabel("rows on the outer side of the join")
    ax.set_ylabel("query time, ms")
    title(ax, "Joining orders to 20,000 customers")
    finish(fig, "joins.png")


def fill():
    rows = load("storage")["fill"]
    fig, ax = plt.subplots(figsize=(5.8, 3.4))
    for offset, split, color, label in ((-0.2, "always in half", ORANGE, "always split in half"), (0.2, "uneven at the right edge", BLUE, "uneven split at the right edge")):
        values = [next(r for r in rows if r["order"] == order and r["split"] == split) for order in ("ascending", "random")]
        xs = [i + offset for i in range(2)]
        ax.bar(xs, [v["fill_percent"] for v in values], width=0.36, color=color, label=label)
        for x, v in zip(xs, values):
            ax.text(x, v["fill_percent"] + 2, f"{v['fill_percent']}%\n{v['megabytes']:.1f} MB", ha="center", color=INK, fontsize=8.5)
    ax.set_xticks(range(2), ["keys inserted in ascending order", "keys inserted in random order"])
    ax.set_ylim(0, 135)
    ax.set_yticks([0, 25, 50, 75, 100])
    ax.set_ylabel("how full the table's pages are, %")
    ax.grid(axis="x", visible=False)
    ax.legend(loc="upper right")
    title(ax, "100,000 rows: page fill and file size")
    finish(fig, "fill.png")


def commits():
    rows = load("storage")["commits"]
    fig, ax = plt.subplots(figsize=(6.0, 3.5))
    for sync, color, label in ((True, BLUE, "fsync at every commit"), (False, ORANGE, "no fsync")):
        series = [r for r in rows if r["fsync"] == sync]
        ax.plot([r["rows_per_transaction"] for r in series], [r["rows_per_second"] / 1000 for r in series], color=color, lw=2, marker="o", ms=6, label=label)
    ax.set_xscale("log")
    ax.set_ylim(0, 165)
    ax.set_xlabel("rows per transaction")
    ax.set_ylabel("thousand rows inserted per second")
    ax.legend(loc="lower right")
    title(ax, "What a commit costs")
    finish(fig, "commits.png")


def recovery():
    rows = load("storage")["recovery"]
    fig, ax = plt.subplots(figsize=(6.0, 3.5))
    xs = [r["log_megabytes"] for r in rows]
    ax.plot(xs, [r["open_ms"] for r in rows], color=ORANGE, lw=2, marker="o", ms=6)
    ax.plot(xs, [r["open_after_checkpoint_ms"] for r in rows], color=BLUE, lw=2, marker="o", ms=6)
    ax.text(45, 78, "with the log to replay", color=ORANGE, ha="right")
    ax.text(xs[-1], rows[-1]["open_after_checkpoint_ms"] + 5, "after a checkpoint", color=BLUE, ha="right")
    ax.set_ylim(0, 120)
    ax.set_xlabel("size of the log when the database is opened, MB")
    ax.set_ylabel("time to open and answer one query, ms")
    title(ax, "Recovery time grows with the log")
    finish(fig, "recovery.png")


if __name__ == "__main__":
    for draw in (crash_defects, access_path, skew, joins, fill, commits, recovery):
        draw()
