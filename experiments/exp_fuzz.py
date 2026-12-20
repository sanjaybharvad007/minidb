"""Experiment 1: random SQL on minidb and SQLite.  (README, finding 1)

2,000 workloads of about 300 statements each; half of them restart the engine every 60 statements so
that the data also passes through the log, checkpoints and recovery. Then the same test against four
planted defects, to show that an all-clear means something.
"""
import time

from common import save, scratch

from dbtest import fuzz

SEEDS = 2000
DEFECTS = {
    "join-first": "a hash join returns one match per key instead of all",
    "stale-index": "UPDATE does not maintain secondary indexes",
    "and-null": "NULL AND false evaluates to NULL instead of false",
    "between-exclusive": "an index range scan drops the rows at its two end points",
}
