"""Experiment 3: does the planner choose well?  (README, findings 4, 5 and 6)

4. Index or scan: one range query at ten selectivities, forced each way and left to the planner.
5. The same on skewed data, where the planner's assumption of evenly spread values is wrong.
6. Hash join or index join, as the outer side grows.
"""
import random

from common import save, scratch

from dbtest import bench
from dbtest.client import Engine

ROWS = 200_000
