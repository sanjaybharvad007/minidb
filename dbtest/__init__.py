"""Testing and measuring minidb from the outside.

client   start the engine and talk to it
fuzz     random SQL workloads run on minidb and on SQLite, results compared
crash    kill the engine at every write and check what recovery brings back
bench    timing helpers used by the experiments
"""
