# The SQL subset

```
CREATE TABLE name (column TYPE [PRIMARY KEY], ...)      -- TYPE is INTEGER, REAL or TEXT
CREATE INDEX name ON table(column)
INSERT INTO table VALUES (expr, ...), ...
UPDATE table SET column = expr, ... [WHERE expr]
DELETE FROM table [WHERE expr]
SELECT [DISTINCT] item, ... [FROM table [alias] [JOIN table [alias] ON expr]...]
       [WHERE expr] [GROUP BY expr, ...] [ORDER BY expr [ASC|DESC], ...] [LIMIT n]
EXPLAIN SELECT ...
ANALYZE
BEGIN | COMMIT | ROLLBACK | CHECKPOINT
SET plan = auto|scan|index      SET join = auto|hash|index
SET lookup_cost = n             SET histograms = on|off      SET checkpoint_frames = n
```

Expressions: `+ - * / %`, comparisons, `AND OR NOT`, `IS [NOT] NULL`, `[NOT] BETWEEN`, `[NOT] IN (...)`,
`ABS LENGTH UPPER LOWER COALESCE`, and the aggregates `COUNT SUM AVG MIN MAX`.

## Rules that differ from a full SQL database

- Every table has exactly one `INTEGER PRIMARY KEY` column. It is the row's key in the table's tree,
  cannot be NULL and cannot be updated.
- Columns are typed and the types are enforced: an INTEGER column holds integers or NULL, a REAL column
  reals (integers are converted), a TEXT column text. SQLite would store anything anywhere.
- `INSERT` takes all columns in order.
- Joins are inner joins. There is no `HAVING`, no subquery, no `LEFT JOIN`, no `DROP`.
- An entry is limited to 1,008 bytes, so a row cannot be longer than that.

## Values

NULL, 64-bit integers, 64-bit reals, text. Ordering, used by `ORDER BY`, `MIN`, `MAX` and comparisons:
NULL first, then numbers by value (integers and reals compare numerically), then text by bytes.

Three-valued logic throughout: a comparison with NULL is NULL, `WHERE` keeps only rows whose condition
is true, `NULL AND false` is false, `NULL OR true` is true.

Arithmetic follows SQLite where the differential tests exercise it: integer division truncates,
division by zero is NULL, integer overflow is an error.

For grouping and `DISTINCT`, values that compare equal are one value: `2` and `2.0`, and `0.0` and
`-0.0`. The second pair was a bug the differential tests found (README, finding 1).
