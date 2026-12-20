//! Running statements: binding names, reading tables, joining, grouping, sorting, and changing data.
use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::btree;
use crate::catalog::{Catalog, Column, ColumnStats, Index, Kind, Table, CATALOG_ROOT, HISTOGRAM_BUCKETS};
use crate::expr::{accepts, eval, AggregateSpec, AggregateState, AGGREGATES};
use crate::pager::{sql_defect, Pager};
use crate::plan::{choose_access, Access, AccessPlan, Bounds, JoinMode, Mode, Settings};
use crate::sql::{parse, Expr, Select, Statement};
use crate::value::{compare, decode_row, encode_key, encode_row, rowid_from_key, rowid_key, Value};

type Row = Vec<Value>;

#[derive(Default, Debug)]
pub struct Output {
    pub columns: Vec<String>,
    pub rows: Vec<Row>,
    pub changed: u64,
}

/// Work done by the statements run so far; the experiments read these.
#[derive(Default, Debug, Clone, Copy)]
pub struct Counters {
    pub rows_scanned: u64,
    pub index_entries: u64,
    pub row_lookups: u64,
}

pub struct Database {
    pub pager: Pager,
    pub catalog: Catalog,
    pub settings: Settings,
    pub counters: Counters,
    in_transaction: bool,
}

fn io(error: std::io::Error) -> String {
    format!("storage error: {error}")
}

struct Source {
    alias: String,
    table: Table,
    offset: usize,
}

/// Replaces column names by positions in the joined row.
fn bind(expr: &Expr, sources: &[Source]) -> Result<Expr, String> {
    let boxed = |e: &Expr| bind(e, sources).map(Box::new);
    Ok(match expr {
        Expr::Column { table, name } => {
            let mut found = None;
            for source in sources {
                if table.as_ref().map_or(true, |t| *t == source.alias) {
                    if let Some(i) = source.table.column(name) {
                        if found.is_some() {
                            return Err(format!("ambiguous column name: {name}"));
                        }
                        found = Some(source.offset + i);
                    }
                }
            }
            Expr::Slot(found.ok_or_else(|| match table {
                Some(t) => format!("no such column: {t}.{name}"),
                None => format!("no such column: {name}"),
            })?)
        }
        Expr::Unary(op, inner) => Expr::Unary(op, boxed(inner)?),
        Expr::Binary(op, left, right) => Expr::Binary(op, boxed(left)?, boxed(right)?),
        Expr::IsNull(inner, negated) => Expr::IsNull(boxed(inner)?, *negated),
        Expr::Between(value, low, high, negated) => Expr::Between(boxed(value)?, boxed(low)?, boxed(high)?, *negated),
        Expr::InList(value, list, negated) => Expr::InList(boxed(value)?, list.iter().map(|e| bind(e, sources)).collect::<Result<_, _>>()?, *negated),
        Expr::Call { name, args, star } => Expr::Call { name: name.clone(), args: args.iter().map(|e| bind(e, sources)).collect::<Result<_, _>>()?, star: *star },
        other => other.clone(),
    })
}

fn slots(expr: &Expr, out: &mut Vec<usize>) {
    match expr {
        Expr::Slot(i) => out.push(*i),
        Expr::Unary(_, inner) | Expr::IsNull(inner, _) => slots(inner, out),
        Expr::Binary(_, left, right) => {
            slots(left, out);
            slots(right, out);
        }
        Expr::Between(a, b, c, _) => {
            slots(a, out);
            slots(b, out);
            slots(c, out);
        }
        Expr::InList(value, list, _) => {
            slots(value, out);
            list.iter().for_each(|e| slots(e, out));
        }
        Expr::Call { args, .. } => args.iter().for_each(|e| slots(e, out)),
        _ => {}
    }
}

fn has_aggregate(expr: &Expr) -> bool {
    match expr {
        Expr::Call { name, args, .. } => AGGREGATES.contains(&name.as_str()) || args.iter().any(has_aggregate),
        Expr::Unary(_, inner) | Expr::IsNull(inner, _) => has_aggregate(inner),
        Expr::Binary(_, left, right) => has_aggregate(left) || has_aggregate(right),
        Expr::Between(a, b, c, _) => has_aggregate(a) || has_aggregate(b) || has_aggregate(c),
        Expr::InList(value, list, _) => has_aggregate(value) || list.iter().any(has_aggregate),
        _ => false,
    }
}

/// Replaces every aggregate call by a reference to its result, collecting the calls in `specs`.
fn extract_aggregates(expr: &Expr, specs: &mut Vec<AggregateSpec>) -> Result<Expr, String> {
    let boxed = |e: &Expr, specs: &mut Vec<AggregateSpec>| extract_aggregates(e, specs).map(Box::new);
    Ok(match expr {
        Expr::Call { name, args, star } if AGGREGATES.contains(&name.as_str()) => {
            if args.iter().any(has_aggregate) {
                return Err(format!("misuse of aggregate function {name}()"));
            }
            let argument = match (star, args.as_slice()) {
                (true, _) if name == "COUNT" => None,
                (false, [one]) => Some(one.clone()),
                _ => return Err(format!("wrong number of arguments to function {name}()")),
            };
            specs.push(AggregateSpec { name: name.clone(), argument });
            Expr::Aggregate(specs.len() - 1)
        }
        Expr::Unary(op, inner) => Expr::Unary(op, boxed(inner, specs)?),
        Expr::Binary(op, left, right) => Expr::Binary(op, boxed(left, specs)?, boxed(right, specs)?),
        Expr::IsNull(inner, negated) => Expr::IsNull(boxed(inner, specs)?, *negated),
        Expr::Between(a, b, c, negated) => Expr::Between(boxed(a, specs)?, boxed(b, specs)?, boxed(c, specs)?, *negated),
        Expr::InList(value, list, negated) => {
            Expr::InList(boxed(value, specs)?, list.iter().map(|e| extract_aggregates(e, specs)).collect::<Result<_, _>>()?, *negated)
        }
        Expr::Call { name, args, star } => Expr::Call { name: name.clone(), args: args.iter().map(|e| extract_aggregates(e, specs)).collect::<Result<_, _>>()?, star: *star },
        other => other.clone(),
    })
}

/// A value as a key for grouping and DISTINCT: values that compare equal must give equal keys, so
/// 2 and 2.0 share a key, and so do 0.0 and -0.0. NULLs form one group.
fn group_key(value: &Value, key: &mut Vec<u8>) {
    match value {
        Value::Real(r) if r.fract() == 0.0 && r.abs() < 9.0e15 => encode_key(&Value::Int(*r as i64), key),
        other => encode_key(other, key),
    }
}

/// A value as a hash-join key; None for NULL, which equals nothing.
fn join_key(value: &Value) -> Option<Vec<u8>> {
    let mut key = Vec::new();
    if *value == Value::Null {
        return None;
    }
    group_key(value, &mut key);
    Some(key)
}

fn coerce(column: &Column, value: Value) -> Result<Value, String> {
    match (column.kind, value) {
        (_, Value::Null) => Ok(Value::Null),
        (Kind::Integer, v @ Value::Int(_)) | (Kind::Real, v @ Value::Real(_)) | (Kind::Text, v @ Value::Text(_)) => Ok(v),
        (Kind::Real, Value::Int(i)) => Ok(Value::Real(i as f64)),
        (kind, v) => Err(format!("datatype mismatch: column {} is {} and cannot hold {}", column.name, kind.name(), v.to_json())),
    }
}

fn index_key(value: &Value, rowid: i64) -> Vec<u8> {
    let mut key = Vec::with_capacity(24);
    encode_key(value, &mut key);
    key.extend_from_slice(&rowid_key(rowid));
    key
}

fn rowid_of(table: &Table, row: &Row) -> i64 {
    match row[table.primary_key] {
        Value::Int(i) => i,
        _ => unreachable!("a primary key is always an integer"),
    }
}

struct Join {
    /// The equality between a column of earlier tables and a column of this one, if any.
    equal: Option<(usize, usize)>, // (slot on the left, column of this table)
    use_index: Option<Option<(String, u32)>>, // Some(None): primary key; Some(Some): secondary index
    description: String,
}

struct Planned {
    sources: Vec<Source>,
    local: Vec<Vec<Expr>>, // conditions that mention only table i, bound to the full row
    local_own: Vec<Vec<Expr>>, // the same, bound to table i's own row
    access: Vec<AccessPlan>,
    joins: Vec<Join>, // joins[i] brings in table i + 1
    after: Vec<Vec<Expr>>, // remaining conditions, checked once table i has been joined
    description: Vec<String>,
}

impl Database {
    pub fn open(path: &Path, cache_pages: usize) -> Result<Database, String> {
        let mut pager = Pager::open(path, cache_pages).map_err(io)?;
        if pager.page_count() == 1 {
            let root = btree::create(&mut pager);
            debug_assert_eq!(root, CATALOG_ROOT);
            pager.commit().map_err(io)?;
        }
        let catalog = Catalog::load(&mut pager).map_err(io)?;
        Ok(Database { pager, catalog, settings: Settings::default(), counters: Counters::default(), in_transaction: false })
    }

    fn table(&self, name: &str) -> Result<Table, String> {
        self.catalog.tables.get(name).cloned().ok_or_else(|| format!("no such table: {name}"))
    }

    /// Runs one statement. Outside BEGIN ... COMMIT every statement is its own transaction.
    pub fn execute(&mut self, sql: &str) -> Result<Output, String> {
        let statement = parse(sql)?;
        match statement {
            Statement::Begin if self.in_transaction => return Err("cannot start a transaction within a transaction".to_string()),
            Statement::Begin => {
                self.in_transaction = true;
                return Ok(Output::default());
            }
            Statement::Commit | Statement::Rollback if !self.in_transaction => return Err("no transaction is active".to_string()),
            Statement::Commit => {
                self.in_transaction = false;
                self.pager.commit().map_err(io)?;
                return Ok(Output::default());
            }
            Statement::Rollback => {
                self.in_transaction = false;
                self.pager.rollback();
                self.catalog = Catalog::load(&mut self.pager).map_err(io)?;
                return Ok(Output::default());
            }
            _ => {}
        }
        let result = self.run(statement);
        if !self.in_transaction {
            match &result {
                Ok(_) => self.pager.commit().map_err(io)?,
                Err(_) => {
                    self.pager.rollback();
                    self.catalog = Catalog::load(&mut self.pager).map_err(io)?;
                }
            }
        }
        result
    }

    fn run(&mut self, statement: Statement) -> Result<Output, String> {
        match statement {
            Statement::Select(select) => {
                let planned = self.plan(&select)?;
                self.select(&select, planned)
            }
            Statement::Explain(select) => {
                let planned = self.plan(&select)?;
                Ok(Output { columns: vec!["plan".to_string()], rows: planned.description.into_iter().map(|line| vec![Value::Text(line)]).collect(), changed: 0 })
            }
            Statement::CreateTable { name, columns } => {
                if self.catalog.tables.contains_key(&name) {
                    return Err(format!("table {name} already exists"));
                }
                let keys: Vec<usize> = columns.iter().enumerate().filter(|(_, c)| c.primary_key).map(|(i, _)| i).collect();
                if keys.len() != 1 || columns[keys[0]].kind != "INTEGER" {
                    return Err("a table needs exactly one INTEGER PRIMARY KEY column".to_string());
                }
                let mut seen = HashSet::new();
                if let Some(duplicate) = columns.iter().find(|c| !seen.insert(c.name.clone())) {
                    return Err(format!("duplicate column name: {}", duplicate.name));
                }
                let table = Table {
                    name: name.clone(),
                    root: btree::create(&mut self.pager),
                    stats: vec![None; columns.len()],
                    columns: columns.into_iter().map(|c| Column { name: c.name, kind: Kind::parse(&c.kind) }).collect(),
                    primary_key: keys[0],
                    rows: None,
                };
                Catalog::save_table(&mut self.pager, &table).map_err(io)?;
                self.catalog.tables.insert(name, table);
                Ok(Output::default())
            }
            Statement::CreateIndex { name, table, column } => {
                if self.catalog.indexes.contains_key(&name) {
                    return Err(format!("index {name} already exists"));
                }
                let table = self.table(&table)?;
                let column = table.column(&column).ok_or_else(|| format!("no such column: {column}"))?;
                let root = btree::create(&mut self.pager);
                let mut entries = Vec::new();
                btree::scan(&mut self.pager, table.root, None, |key, value| {
                    entries.push(index_key(&decode_row(value)[column], rowid_from_key(key)));
                    Ok(true)
                })
                .map_err(io)?;
                for entry in &entries {
                    btree::insert(&mut self.pager, root, entry, &[]).map_err(io)?;
                }
                let index = Index { name: name.clone(), table: table.name.clone(), column, root };
                Catalog::save_index(&mut self.pager, &index).map_err(io)?;
                self.catalog.indexes.insert(name, index);
                Ok(Output { changed: entries.len() as u64, ..Output::default() })
            }
            Statement::Insert { table, rows } => self.insert(&table, rows),
            Statement::Update { table, sets, condition } => self.update(&table, sets, condition),
            Statement::Delete { table, condition } => self.delete(&table, condition),
            Statement::Analyze => self.analyze(),
            Statement::Checkpoint => {
                if self.in_transaction {
                    return Err("cannot checkpoint inside a transaction".to_string());
                }
                self.pager.commit().map_err(io)?;
                self.pager.checkpoint().map_err(io)?;
                Ok(Output::default())
            }
            Statement::Set { name, value } => {
                match (name.as_str(), value.as_str()) {
                    ("plan", "auto") => self.settings.mode = Mode::Auto,
                    ("plan", "scan") => self.settings.mode = Mode::Scan,
                    ("plan", "index") => self.settings.mode = Mode::Index,
                    ("join", "auto") => self.settings.join = JoinMode::Auto,
                    ("join", "hash") => self.settings.join = JoinMode::Hash,
                    ("join", "index") => self.settings.join = JoinMode::Index,
                    ("histograms", "on") => self.settings.histograms = true,
                    ("histograms", "off") => self.settings.histograms = false,
                    ("lookup_cost", number) => self.settings.lookup_cost = number.parse().map_err(|_| format!("bad number {number}"))?,
                    ("checkpoint_frames", number) => self.pager.checkpoint_frames = number.parse().map_err(|_| format!("bad number {number}"))?,
                    _ => return Err(format!("unknown setting {name} = {value}")),
                }
                Ok(Output::default())
            }
            Statement::Begin | Statement::Commit | Statement::Rollback => unreachable!(),
        }
    }

    // ---- reading ---------------------------------------------------------------------------------

    /// Reads the rows of one table through the chosen access path, keeping those that pass `conditions`
    /// (which are bound to the table's own row).
    fn read_table(&mut self, table: &Table, access: &Access, conditions: &[Expr]) -> Result<Vec<Row>, String> {
        let mut rows = Vec::new();
        let mut failure = None;
        let mut keep = |row: Row, rows: &mut Vec<Row>| -> bool {
            for condition in conditions {
                match accepts(condition, &row) {
                    Ok(true) => {}
                    Ok(false) => return true,
                    Err(e) => {
                        failure = Some(e);
                        return false;
                    }
                }
            }
            rows.push(row);
            true
        };
        match access {
            Access::Scan => {
                let mut scanned = 0;
                btree::scan(&mut self.pager, table.root, None, |_, value| {
                    scanned += 1;
                    Ok(keep(decode_row(value), &mut rows))
                })
                .map_err(io)?;
                self.counters.rows_scanned += scanned;
            }
            Access::PrimaryKey(bounds) => {
                let int = |v: &Value| if let Value::Int(i) = v { *i } else { 0 };
                if let Some(v) = &bounds.equal {
                    self.counters.row_lookups += 1;
                    if let Some(value) = btree::get(&mut self.pager, table.root, &rowid_key(int(v))).map_err(io)? {
                        keep(decode_row(&value), &mut rows);
                    }
                } else {
                    let start = bounds.low.as_ref().map(|(v, _)| rowid_key(int(v)));
                    let stop = bounds.high.as_ref().map(|(v, _)| rowid_key(int(v)));
                    let mut scanned = 0;
                    btree::scan(&mut self.pager, table.root, start.as_ref().map(|k| k.as_slice()), |key, value| {
                        if stop.as_ref().map_or(false, |stop| key > stop.as_slice()) {
                            return Ok(false);
                        }
                        scanned += 1;
                        Ok(keep(decode_row(value), &mut rows))
                    })
                    .map_err(io)?;
                    self.counters.rows_scanned += scanned;
                }
            }
            Access::Index { root, bounds, .. } => {
                for rowid in self.index_rowids(*root, bounds)? {
                    self.counters.row_lookups += 1;
                    if let Some(value) = btree::get(&mut self.pager, table.root, &rowid_key(rowid)).map_err(io)? {
                        if !keep(decode_row(&value), &mut rows) {
                            break;
                        }
                    }
                }
            }
        }
        match failure {
            Some(e) => Err(e),
            None => Ok(rows),
        }
    }

    /// The row ids an index holds for values within `bounds`. The bounds are used inclusively: the
    /// caller's filter removes rows that only touch an exclusive bound.
    fn index_rowids(&mut self, root: u32, bounds: &Bounds) -> Result<Vec<i64>, String> {
        let prefix = |v: &Value| {
            let mut key = Vec::new();
            encode_key(v, &mut key);
            key
        };
        let (start, stop) = match &bounds.equal {
            Some(v) => (Some(prefix(v)), Some(prefix(v))),
            None => (bounds.low.as_ref().map(|(v, _)| prefix(v)), bounds.high.as_ref().map(|(v, _)| prefix(v))),
        };
        // Without a lower bound, start after the NULL entries: no comparison is true of NULL.
        let start = start.unwrap_or_else(|| vec![0x01]);
        let mut rowids = Vec::new();
        btree::scan(&mut self.pager, root, Some(&start), |key, _| {
            let value_part = &key[..key.len() - 8];
            if stop.as_ref().map_or(false, |stop| value_part > stop.as_slice()) {
                return Ok(false);
            }
            if sql_defect("between-exclusive") && bounds.equal.is_none() && (Some(value_part) == stop.as_deref() || value_part == start.as_slice()) {
                return Ok(true);
            }
            rowids.push(rowid_from_key(key));
            Ok(true)
        })
        .map_err(io)?;
        self.counters.index_entries += rowids.len() as u64;
        Ok(rowids)
    }

    fn plan(&mut self, select: &Select) -> Result<Planned, String> {
        let mut sources = Vec::new();
        let mut offset = 0;
        for reference in &select.from {
            if sources.iter().any(|s: &Source| s.alias == reference.alias) {
                return Err(format!("the name {} is used for two tables", reference.alias));
            }
            let table = self.table(&reference.table)?;
            let width = table.columns.len();
            sources.push(Source { alias: reference.alias.clone(), table, offset });
            offset += width;
        }
        let table_of = |slot: usize| sources.iter().rposition(|s| s.offset <= slot).unwrap();
        let n = sources.len();
        let mut local: Vec<Vec<Expr>> = vec![Vec::new(); n];
        let mut after: Vec<Vec<Expr>> = vec![Vec::new(); n.max(1)];
        let mut equalities = Vec::new();
        for condition in &select.conditions {
            if has_aggregate(condition) {
                return Err("misuse of aggregate function in WHERE or ON".to_string());
            }
            let bound = bind(condition, &sources)?;
            let mut used = Vec::new();
            slots(&bound, &mut used);
            let mut tables: Vec<usize> = used.iter().map(|&s| table_of(s)).collect();
            tables.sort_unstable();
            tables.dedup();
            match tables.as_slice() {
                [] => after[0].push(bound),
                [one] => local[*one].push(bound),
                many => {
                    if let (Expr::Binary("=", left, right), [a, b]) = (&bound, many) {
                        if let (Expr::Slot(x), Expr::Slot(y)) = (&**left, &**right) {
                            let (low, high) = if table_of(*x) == *a { (*x, *y) } else { (*y, *x) };
                            equalities.push((*b, low, high - sources[*b].offset));
                        }
                    }
                    after[*many.last().unwrap()].push(bound);
                }
            }
        }
        // The same conditions bound to each table's own row, for use while reading that table alone.
        let mut local_own = Vec::new();
        for (i, conditions) in local.iter().enumerate() {
            let shift = sources[i].offset;
            local_own.push(conditions.iter().map(|c| shift_slots(c, shift)).collect::<Vec<_>>());
        }
        let settings = self.settings;
        let access: Vec<AccessPlan> = (0..n).map(|i| choose_access(&self.catalog, &sources[i].table, &local_own[i], 0, &settings)).collect();
        let mut description = Vec::new();
        let mut joins = Vec::new();
        let mut left_rows = access.first().map_or(1.0, |a| a.rows);
        if let Some(first) = access.first() {
            description.push(first.description.clone());
        }
        for j in 1..n {
            let table = &sources[j].table;
            let total = table.rows.map_or(settings.default_rows, |r| r as f64).max(1.0);
            let equal = equalities.iter().find(|(t, _, _)| *t == j).map(|&(_, left, column)| (left, column));
            let mut join = Join { equal, use_index: None, description: String::new() };
            match equal {
                None => {
                    join.description = format!("NESTED LOOP: {}", access[j].description);
                    left_rows *= access[j].rows;
                }
                Some((_, column)) => {
                    let name = &table.columns[column].name;
                    let distinct = table.stats[column].as_ref().map_or(if column == table.primary_key { total } else { 10.0 }, |s| s.distinct.max(1) as f64);
                    let matches = total / distinct; // rows of this table per value of the join column
                    let lookup: Option<(Option<(String, u32)>, f64)> = if column == table.primary_key {
                        Some((None, left_rows * settings.lookup_cost))
                    } else {
                        self.catalog.indexes_of(&table.name).find(|i| i.column == column).map(|i| (Some((i.name.clone(), i.root)), left_rows * (2.0 + matches * settings.lookup_cost)))
                    };
                    let hash_cost = access[j].cost + access[j].rows + 0.5 * left_rows;
                    let by_index = match (settings.join, &lookup) {
                        (_, None) | (JoinMode::Hash, _) => false,
                        (JoinMode::Index, Some(_)) => true,
                        (JoinMode::Auto, Some((_, cost))) => *cost < hash_cost,
                    };
                    if by_index {
                        let (which, cost) = lookup.unwrap();
                        let through = which.as_ref().map_or("PRIMARY KEY".to_string(), |(index, _)| format!("INDEX {index}"));
                        join.description = format!("INDEX JOIN: for each row, SEARCH {} BY {through} ({name} = ?) (cost {cost:.0}, hash join {hash_cost:.0})", table.name);
                        join.use_index = Some(which);
                    } else {
                        let other = lookup.map_or(String::new(), |(_, cost)| format!(", index join {cost:.0}"));
                        join.description = format!("HASH JOIN on {name}: {} (cost {hash_cost:.0}{other})", access[j].description);
                    }
                    left_rows = (left_rows * access[j].rows / distinct).max(1.0);
                }
            }
            description.push(join.description.clone());
            joins.push(join);
        }
        Ok(Planned { sources, local, local_own, access, joins, after, description })
    }

    fn joined_rows(&mut self, planned: &Planned) -> Result<Vec<Row>, String> {
        let Planned { sources, local, local_own, access, joins, after, .. } = planned;
        if sources.is_empty() {
            return Ok(vec![Vec::new()]);
        }
        let mut rows = self.read_table(&sources[0].table, &access[0].access, &local_own[0])?;
        let filter = |rows: Vec<Row>, conditions: &[Expr]| -> Result<Vec<Row>, String> {
            if conditions.is_empty() {
                return Ok(rows);
            }
            let mut kept = Vec::with_capacity(rows.len());
            'rows: for row in rows {
                for condition in conditions {
                    if !accepts(condition, &row)? {
                        continue 'rows;
                    }
                }
                kept.push(row);
            }
            Ok(kept)
        };
        rows = filter(rows, &after[0])?;
        for (j, join) in joins.iter().enumerate().map(|(i, join)| (i + 1, join)) {
            let table = &sources[j].table;
            let mut joined = Vec::new();
            match (&join.equal, &join.use_index) {
                (Some((left_slot, column)), Some(which)) => {
                    for left in &rows {
                        let value = coerce_for_lookup(table.columns[*column].kind, &left[*left_slot]);
                        let Some(value) = value else { continue };
                        let rowids = match which {
                            None => vec![if let Value::Int(i) = value { i } else { continue }],
                            Some((_, root)) => self.index_rowids(*root, &Bounds { equal: Some(value), ..Bounds::default() })?,
                        };
                        for rowid in rowids {
                            self.counters.row_lookups += 1;
                            if let Some(data) = btree::get(&mut self.pager, table.root, &rowid_key(rowid)).map_err(io)? {
                                let mut row = left.clone();
                                row.extend(decode_row(&data));
                                if local[j].iter().try_fold(true, |ok, c| accepts(c, &row).map(|a| ok && a))? {
                                    joined.push(row);
                                }
                            }
                        }
                    }
                }
                (Some((left_slot, column)), None) => {
                    let right = self.read_table(table, &access[j].access, &local_own[j])?;
                    let mut buckets: HashMap<Vec<u8>, Vec<usize>> = HashMap::new();
                    for (i, row) in right.iter().enumerate() {
                        if let Some(key) = join_key(&row[*column]) {
                            buckets.entry(key).or_default().push(i);
                        }
                    }
                    for left in &rows {
                        if let Some(matches) = join_key(&left[*left_slot]).and_then(|key| buckets.get(&key)) {
                            for &i in matches.iter().take(if sql_defect("join-first") { 1 } else { usize::MAX }) {
                                let mut row = left.clone();
                                row.extend(right[i].iter().cloned());
                                joined.push(row);
                            }
                        }
                    }
                }
                (None, _) => {
                    let right = self.read_table(table, &access[j].access, &local_own[j])?;
                    for left in &rows {
                        for other in &right {
                            let mut row = left.clone();
                            row.extend(other.iter().cloned());
                            joined.push(row);
                        }
                    }
                }
            }
            rows = filter(joined, &after[j])?;
        }
        Ok(rows)
    }

    fn select(&mut self, select: &Select, planned: Planned) -> Result<Output, String> {
        let rows = self.joined_rows(&planned)?;
        let sources = &planned.sources;
        // Expand `*` and name the output columns.
        let mut items: Vec<Expr> = Vec::new();
        let mut columns = Vec::new();
        for item in &select.items {
            match &item.expr {
                None => {
                    if sources.is_empty() {
                        return Err("no tables specified".to_string());
                    }
                    for source in sources {
                        for (i, column) in source.table.columns.iter().enumerate() {
                            items.push(Expr::Slot(source.offset + i));
                            columns.push(column.name.clone());
                        }
                    }
                }
                Some(expr) => {
                    columns.push(item.alias.clone().unwrap_or_else(|| match expr {
                        Expr::Column { name, .. } => name.clone(),
                        _ => format!("column{}", columns.len() + 1),
                    }));
                    items.push(bind(expr, sources)?);
                }
            }
        }
        // ORDER BY may name an output column by position or alias, or be any expression over the row.
        enum Order {
            Output(usize),
            Expression(Expr),
        }
        let mut order = Vec::new();
        for (expr, descending) in &select.order_by {
            let key = match expr {
                Expr::Literal(Value::Int(k)) if *k >= 1 && (*k as usize) <= items.len() => Order::Output(*k as usize - 1),
                Expr::Literal(Value::Int(k)) => return Err(format!("ORDER BY position {k} is out of range")),
                Expr::Column { table: None, name } if select.items.iter().any(|i| i.alias.as_deref() == Some(name)) => {
                    Order::Output(select.items.iter().position(|i| i.alias.as_deref() == Some(name)).unwrap())
                }
                other => Order::Expression(bind(other, sources)?),
            };
            order.push((key, *descending));
        }
        let grouped = !select.group_by.is_empty() || items.iter().any(has_aggregate) || order.iter().any(|(o, _)| matches!(o, Order::Expression(e) if has_aggregate(e)));
        let mut produced: Vec<(Row, Row)> = Vec::new(); // (output row, sort key)
        if grouped {
            let group_by: Vec<Expr> = select.group_by.iter().map(|e| bind(e, sources)).collect::<Result<_, _>>()?;
            let mut specs = Vec::new();
            let items: Vec<Expr> = items.iter().map(|e| extract_aggregates(e, &mut specs)).collect::<Result<_, _>>()?;
            let mut order_exprs = Vec::new();
            for (key, _) in &order {
                order_exprs.push(match key {
                    Order::Output(i) => items[*i].clone(),
                    Order::Expression(e) => extract_aggregates(e, &mut specs)?,
                });
            }
            let width = sources.iter().map(|s| s.table.columns.len()).sum();
            let mut groups: Vec<(Row, Vec<AggregateState>)> = Vec::new();
            let mut lookup: HashMap<Vec<u8>, usize> = HashMap::new();
            for row in rows {
                let mut key = Vec::new();
                for expr in &group_by {
                    group_key(&eval(expr, &row, &[])?, &mut key);
                }
                let at = *lookup.entry(key).or_insert_with(|| {
                    groups.push((row.clone(), vec![AggregateState::new(); specs.len()]));
                    groups.len() - 1
                });
                for (state, spec) in groups[at].1.iter_mut().zip(&specs) {
                    state.add(spec, &row)?;
                }
            }
            if groups.is_empty() && group_by.is_empty() {
                // Aggregates over no rows still give one row: COUNT is 0, the others NULL.
                groups.push((vec![Value::Null; width], vec![AggregateState::new(); specs.len()]));
            }
            for (first, states) in groups {
                let finished: Vec<Value> = states.iter().zip(&specs).map(|(state, spec)| state.finish(spec)).collect::<Result<_, _>>()?;
                let output = items.iter().map(|e| eval(e, &first, &finished)).collect::<Result<Row, _>>()?;
                let key = order_exprs.iter().map(|e| eval(e, &first, &finished)).collect::<Result<Row, _>>()?;
                produced.push((output, key));
            }
        } else {
            for row in rows {
                let output = items.iter().map(|e| eval(e, &row, &[])).collect::<Result<Row, _>>()?;
                let mut key = Vec::with_capacity(order.len());
                for (o, _) in &order {
                    key.push(match o {
                        Order::Output(i) => output[*i].clone(),
                        Order::Expression(e) => eval(e, &row, &[])?,
                    });
                }
                produced.push((output, key));
            }
        }
        if select.distinct {
            let mut seen = HashSet::new();
            produced.retain(|(output, _)| {
                let mut key = Vec::new();
                output.iter().for_each(|v| group_key(v, &mut key));
                seen.insert(key)
            });
        }
        if !order.is_empty() {
            produced.sort_by(|a, b| {
                for (i, (_, descending)) in order.iter().enumerate() {
                    let ordering = compare(&a.1[i], &b.1[i]);
                    if ordering != std::cmp::Ordering::Equal {
                        return if *descending { ordering.reverse() } else { ordering };
                    }
                }
                std::cmp::Ordering::Equal
            });
        }
        if let Some(limit) = select.limit {
            produced.truncate(limit as usize);
        }
        Ok(Output { columns, rows: produced.into_iter().map(|(output, _)| output).collect(), changed: 0 })
    }

    // ---- writing ---------------------------------------------------------------------------------

    fn insert(&mut self, name: &str, rows: Vec<Vec<Expr>>) -> Result<Output, String> {
        let table = self.table(name)?;
        let indexes: Vec<Index> = self.catalog.indexes_of(name).cloned().collect();
        // Everything is checked before anything is written, so a failed statement changes nothing.
        let mut ready = Vec::with_capacity(rows.len());
        let mut ids = HashSet::new();
        for exprs in rows {
            if exprs.len() != table.columns.len() {
                return Err(format!("table {name} has {} columns but {} values were supplied", table.columns.len(), exprs.len()));
            }
            let mut row = Vec::with_capacity(exprs.len());
            for (expr, column) in exprs.iter().zip(&table.columns) {
                row.push(coerce(column, eval(&bind(expr, &[])?, &[], &[])?)?);
            }
            let Value::Int(id) = row[table.primary_key] else { return Err(format!("NOT NULL constraint failed: {name}.{}", table.columns[table.primary_key].name)) };
            if !ids.insert(id) || btree::get(&mut self.pager, table.root, &rowid_key(id)).map_err(io)?.is_some() {
                return Err(format!("UNIQUE constraint failed: {name}.{}", table.columns[table.primary_key].name));
            }
            ready.push((id, row));
        }
        for (id, row) in &ready {
            btree::insert(&mut self.pager, table.root, &rowid_key(*id), &encode_row(row)).map_err(io)?;
            for index in &indexes {
                btree::insert(&mut self.pager, index.root, &index_key(&row[index.column], *id), &[]).map_err(io)?;
            }
        }
        Ok(Output { changed: ready.len() as u64, ..Output::default() })
    }

    /// The rows of one table that satisfy a condition, read through the cheapest access path.
    fn matching(&mut self, table: &Table, condition: Option<Expr>) -> Result<Vec<Row>, String> {
        let source = [Source { alias: table.name.clone(), table: table.clone(), offset: 0 }];
        let mut conditions = Vec::new();
        if let Some(condition) = condition {
            let mut parts = Vec::new();
            crate::sql::split_conjuncts(condition, &mut parts);
            for part in parts {
                conditions.push(bind(&part, &source)?);
            }
        }
        let plan = choose_access(&self.catalog, table, &conditions, 0, &self.settings);
        self.read_table(table, &plan.access, &conditions)
    }

    fn update(&mut self, name: &str, sets: Vec<(String, Expr)>, condition: Option<Expr>) -> Result<Output, String> {
        let table = self.table(name)?;
        let source = [Source { alias: table.name.clone(), table: table.clone(), offset: 0 }];
        let mut assignments = Vec::new();
        for (column, expr) in &sets {
            let i = table.column(column).ok_or_else(|| format!("no such column: {column}"))?;
            if i == table.primary_key {
                return Err("the primary key cannot be updated".to_string());
            }
            assignments.push((i, bind(expr, &source)?));
        }
        let old_rows = self.matching(&table, condition)?;
        let mut changes = Vec::with_capacity(old_rows.len());
        for old in old_rows {
            let mut new = old.clone();
            for (i, expr) in &assignments {
                new[*i] = coerce(&table.columns[*i], eval(expr, &old, &[])?)?;
            }
            changes.push((old, new));
        }
        let indexes: Vec<Index> = self.catalog.indexes_of(name).cloned().collect();
        for (old, new) in &changes {
            let id = rowid_of(&table, old);
            btree::insert(&mut self.pager, table.root, &rowid_key(id), &encode_row(new)).map_err(io)?;
            for index in &indexes {
                if old[index.column] != new[index.column] && !sql_defect("stale-index") {
                    btree::delete(&mut self.pager, index.root, &index_key(&old[index.column], id)).map_err(io)?;
                    btree::insert(&mut self.pager, index.root, &index_key(&new[index.column], id), &[]).map_err(io)?;
                }
            }
        }
        Ok(Output { changed: changes.len() as u64, ..Output::default() })
    }

    fn delete(&mut self, name: &str, condition: Option<Expr>) -> Result<Output, String> {
        let table = self.table(name)?;
        let rows = self.matching(&table, condition)?;
        let indexes: Vec<Index> = self.catalog.indexes_of(name).cloned().collect();
        for row in &rows {
            let id = rowid_of(&table, row);
            btree::delete(&mut self.pager, table.root, &rowid_key(id)).map_err(io)?;
            for index in &indexes {
                btree::delete(&mut self.pager, index.root, &index_key(&row[index.column], id)).map_err(io)?;
            }
        }
        Ok(Output { changed: rows.len() as u64, ..Output::default() })
    }

    fn analyze(&mut self) -> Result<Output, String> {
        let names: Vec<String> = self.catalog.tables.keys().cloned().collect();
        for name in &names {
            let mut table = self.table(name)?;
            let width = table.columns.len();
            let mut distinct: Vec<HashSet<Vec<u8>>> = vec![HashSet::new(); width];
            let mut stats: Vec<ColumnStats> = vec![ColumnStats { distinct: 0, nulls: 0, min: Value::Null, max: Value::Null, histogram: Vec::new() }; width];
            let mut numbers: Vec<Vec<f64>> = vec![Vec::new(); width];
            let mut rows = 0u64;
            btree::scan(&mut self.pager, table.root, None, |_, value| {
                rows += 1;
                for (i, v) in decode_row(value).into_iter().enumerate().take(width) {
                    if v == Value::Null {
                        stats[i].nulls += 1;
                        continue;
                    }
                    let mut key = Vec::new();
                    encode_key(&v, &mut key);
                    distinct[i].insert(key);
                    if let Some(x) = v.as_f64() {
                        numbers[i].push(x);
                    }
                    if stats[i].min == Value::Null || compare(&v, &stats[i].min).is_lt() {
                        stats[i].min = v.clone();
                    }
                    if stats[i].max == Value::Null || compare(&v, &stats[i].max).is_gt() {
                        stats[i].max = v;
                    }
                }
                Ok(true)
            })
            .map_err(io)?;
            for (s, d) in stats.iter_mut().zip(&distinct) {
                s.distinct = d.len() as u64;
            }
            for (s, values) in stats.iter_mut().zip(numbers.iter_mut()) {
                if values.len() >= 2 * HISTOGRAM_BUCKETS {
                    values.sort_by(|a, b| a.total_cmp(b));
                    s.histogram = (0..=HISTOGRAM_BUCKETS).map(|i| values[(i * (values.len() - 1)) / HISTOGRAM_BUCKETS]).collect();
                }
            }
            table.rows = Some(rows);
            table.stats = stats.into_iter().map(Some).collect();
            Catalog::save_table(&mut self.pager, &table).map_err(io)?;
            self.catalog.tables.insert(name.clone(), table);
        }
        Ok(Output { changed: names.len() as u64, ..Output::default() })
    }

    // ---- verification ----------------------------------------------------------------------------

    /// Checks every tree's invariants and that every index agrees with its table. Returns one line per
    /// structure; an error names the first thing that is wrong.
    pub fn check(&mut self) -> Result<Vec<String>, String> {
        let mut report = Vec::new();
        let shape = btree::check(&mut self.pager, CATALOG_ROOT).map_err(|e| format!("catalog: {e}"))?;
        report.push(format!("catalog: {} entries", shape.entries));
        let tables: Vec<Table> = self.catalog.tables.values().cloned().collect();
        for table in tables {
            let shape = btree::check(&mut self.pager, table.root).map_err(|e| format!("table {}: {e}", table.name))?;
            let mut rows: HashMap<i64, Row> = HashMap::new();
            let mut problem = None;
            btree::scan(&mut self.pager, table.root, None, |key, value| {
                let row = decode_row(value);
                if row.len() != table.columns.len() || row[table.primary_key] != Value::Int(rowid_from_key(key)) {
                    problem = Some(format!("table {}: the row stored under key {} does not match it", table.name, rowid_from_key(key)));
                    return Ok(false);
                }
                rows.insert(rowid_from_key(key), row);
                Ok(true)
            })
            .map_err(io)?;
            if let Some(problem) = problem {
                return Err(problem);
            }
            let fill = 100.0 * shape.bytes_used as f64 / ((shape.leaves + shape.interior) as f64 * crate::pager::PAGE as f64);
            report.push(format!("table {}: {} rows, depth {}, {} leaves, {:.0}% full", table.name, shape.entries, shape.depth, shape.leaves, fill));
            let indexes: Vec<Index> = self.catalog.indexes_of(&table.name).cloned().collect();
            for index in indexes {
                let shape = btree::check(&mut self.pager, index.root).map_err(|e| format!("index {}: {e}", index.name))?;
                if shape.entries != rows.len() as u64 {
                    return Err(format!("index {} has {} entries but table {} has {} rows", index.name, shape.entries, table.name, rows.len()));
                }
                let mut problem = None;
                btree::scan(&mut self.pager, index.root, None, |key, _| {
                    let id = rowid_from_key(key);
                    let expected = rows.get(&id).map(|row| index_key(&row[index.column], id));
                    if expected.as_deref() != Some(key) {
                        problem = Some(format!("index {}: an entry for row {id} does not match the table", index.name));
                        return Ok(false);
                    }
                    Ok(true)
                })
                .map_err(io)?;
                if let Some(problem) = problem {
                    return Err(problem);
                }
                report.push(format!("index {}: {} entries, depth {}", index.name, shape.entries, shape.depth));
            }
        }
        Ok(report)
    }
}

/// A condition bound to the joined row, rebound to the row of the table that starts at `shift`.
fn shift_slots(expr: &Expr, shift: usize) -> Expr {
    let boxed = |e: &Expr| Box::new(shift_slots(e, shift));
    match expr {
        Expr::Slot(i) => Expr::Slot(i - shift),
        Expr::Unary(op, inner) => Expr::Unary(op, boxed(inner)),
        Expr::Binary(op, left, right) => Expr::Binary(op, boxed(left), boxed(right)),
        Expr::IsNull(inner, negated) => Expr::IsNull(boxed(inner), *negated),
        Expr::Between(a, b, c, negated) => Expr::Between(boxed(a), boxed(b), boxed(c), *negated),
        Expr::InList(value, list, negated) => Expr::InList(boxed(value), list.iter().map(|e| shift_slots(e, shift)).collect(), *negated),
        Expr::Call { name, args, star } => Expr::Call { name: name.clone(), args: args.iter().map(|e| shift_slots(e, shift)).collect(), star: *star },
        other => other.clone(),
    }
}

/// The value to look up in a column of `kind` to find rows equal to `value`; None if no row can be equal.
fn coerce_for_lookup(kind: Kind, value: &Value) -> Option<Value> {
    match (kind, value) {
        (Kind::Integer, Value::Int(_)) | (Kind::Real, Value::Real(_)) | (Kind::Text, Value::Text(_)) => Some(value.clone()),
        (Kind::Real, Value::Int(i)) => Some(Value::Real(*i as f64)),
        (Kind::Integer, Value::Real(r)) if r.fract() == 0.0 && r.abs() < 9.0e15 => Some(Value::Int(*r as i64)),
        _ => None,
    }
}
