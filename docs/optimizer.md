# The planner

Two decisions are made by cost: how to read each table, and how to join. The join *order* is not
optimised: tables are joined in the order they are written.

## Reading a table

From the conditions that mention only one table, the planner collects, per column, what an ordered
structure can use: `col = v`, or a lower and an upper bound. Then it prices three kinds of plan:

| Plan | Cost |
|---|---|
| scan the table | rows in the table |
| primary key, with bounds on it | 2 + rows matched |
| index on a column, with bounds on it | 2 + rows matched × `lookup_cost` |

The unit is one row read during a scan. An index entry leads to a row only through a separate descent
of the table's tree, which is why a matched row costs `lookup_cost` units and not one.

**`lookup_cost` is 30.** The first version said 4, which was a guess. Measured on 200,000 rows it is
about 32 (README, finding 4), and with the guess the planner used the index for ranges matching up to
a quarter of the table, where a scan was ten times faster.

## Estimating rows

`ANALYZE` scans every table and stores, per column: the number of distinct values, the number of
NULLs, the minimum and maximum, and for numeric columns an equi-depth histogram of 16 buckets (the
values at the quantiles 0/16 to 16/16).

- `col = v` matches `rows / distinct`.
- A range matches the fraction the histogram gives, interpolating inside a bucket. Without a histogram
  (`SET histograms = off`) values are assumed to be spread evenly between minimum and maximum.
- A condition the planner cannot describe by bounds is guessed at one third.

Without `ANALYZE` a table is assumed to have 1,000 rows and `EXPLAIN` says "no statistics".

## Joining

For `a JOIN b ON a.x = b.y`, with `left` the estimated rows arriving from the tables already joined:

| Algorithm | Cost |
|---|---|
| hash join: read `b` once, build a table on `y`, probe | cost of reading `b` + rows of `b` + 0.5 × left |
| index join through `b`'s primary key | left × `lookup_cost` |
| index join through an index on `y` | left × (2 + matches per value × `lookup_cost`) |

Without an equality the join is a nested loop.

## What EXPLAIN shows

```
> EXPLAIN SELECT * FROM orders o JOIN customers c ON o.customer = c.id WHERE o.id < 5
SEARCH orders BY PRIMARY KEY (id < 5) (~4 rows)
INDEX JOIN: for each row, SEARCH customers BY PRIMARY KEY (id = ?) (cost 120, hash join 402)
```

## Known weaknesses

- Join order is whatever the query says.
- Conditions on two columns of one table are assumed independent.
- A histogram of 16 buckets cannot see a spike narrower than a sixteenth of the rows unless the spike
  is wide enough to repeat a boundary.
- One wrong choice remains in the measurements even after calibration: a range matching 3% of the
  table goes through the index and takes twice as long as a scan.
