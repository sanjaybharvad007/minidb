//! Tables, indexes and their statistics, kept in a B+tree of their own at page 1.
use std::collections::BTreeMap;
use std::io;

use crate::btree;
use crate::pager::Pager;
use crate::value::{decode_row, encode_row, Value};

pub const CATALOG_ROOT: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Integer,
    Real,
    Text,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Integer => "INTEGER",
            Kind::Real => "REAL",
            Kind::Text => "TEXT",
        }
    }

    pub fn parse(name: &str) -> Kind {
        match name {
            "INTEGER" => Kind::Integer,
            "REAL" => Kind::Real,
            _ => Kind::Text,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Column {
    pub name: String,
    pub kind: Kind,
}

/// What ANALYZE learned about one column.
#[derive(Clone, Debug)]
pub struct ColumnStats {
    pub distinct: u64,
    pub nulls: u64,
    pub min: Value,
    pub max: Value,
    /// For numeric columns: the values at the quantiles 0/16, 1/16, ..., 16/16 (an equi-depth
    /// histogram). Empty for text columns and for tables analyzed without one.
    pub histogram: Vec<f64>,
}

pub const HISTOGRAM_BUCKETS: usize = 16;

impl ColumnStats {
    /// The fraction of non-NULL values below `x`, read off the histogram; None without one.
    pub fn fraction_below(&self, x: f64) -> Option<f64> {
        let b = &self.histogram;
        if b.len() < 2 {
            return None;
        }
        if x <= b[0] {
            return Some(0.0);
        }
        if x > b[b.len() - 1] {
            return Some(1.0);
        }
        // The last boundary that is below x; many equal boundaries mean many equal values, all below x.
        let i = b.partition_point(|&v| v < x) - 1;
        let within = if i + 1 < b.len() && b[i + 1] > b[i] { (x - b[i]) / (b[i + 1] - b[i]) } else { 0.0 };
        Some(((i as f64 + within) / (b.len() - 1) as f64).clamp(0.0, 1.0))
    }
}

#[derive(Clone, Debug)]
pub struct Table {
    pub name: String,
    pub root: u32,
    pub columns: Vec<Column>,
    pub primary_key: usize,
    /// Row count at the last ANALYZE; None if the table was never analyzed.
    pub rows: Option<u64>,
    pub stats: Vec<Option<ColumnStats>>,
}

impl Table {
    pub fn column(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|c| c.name == name)
    }
}

#[derive(Clone, Debug)]
pub struct Index {
    pub name: String,
    pub table: String,
    pub column: usize,
    pub root: u32,
}

#[derive(Default)]
pub struct Catalog {
    pub tables: BTreeMap<String, Table>,
    pub indexes: BTreeMap<String, Index>,
}

impl Catalog {
    pub fn load(pager: &mut Pager) -> io::Result<Catalog> {
        let mut catalog = Catalog::default();
        btree::scan(pager, CATALOG_ROOT, None, |key, value| {
            let row = decode_row(value);
            let text = |i: usize| match row.get(i) {
                Some(Value::Text(s)) => s.clone(),
                _ => String::new(),
            };
            let int = |i: usize| match row.get(i) {
                Some(Value::Int(n)) => *n,
                _ => 0,
            };
            if key.starts_with(b"t/") {
                let columns: Vec<Column> = text(4)
                    .split(',')
                    .filter(|part| !part.is_empty())
                    .map(|part| {
                        let (name, kind) = part.split_once(':').unwrap_or((part, "TEXT"));
                        Column { name: name.to_string(), kind: Kind::parse(kind) }
                    })
                    .collect();
                let stats = (0..columns.len())
                    .map(|c| {
                        let at = 5 + 5 * c;
                        (int(at) >= 0 && row.len() > at + 4).then(|| ColumnStats {
                            distinct: int(at) as u64,
                            nulls: int(at + 1) as u64,
                            min: row[at + 2].clone(),
                            max: row[at + 3].clone(),
                            histogram: text(at + 4).split(';').filter_map(|v| v.parse().ok()).collect(),
                        })
                    })
                    .collect();
                let table = Table { name: text(0), root: int(1) as u32, primary_key: int(2) as usize, rows: (int(3) >= 0).then(|| int(3) as u64), columns, stats };
                catalog.tables.insert(table.name.clone(), table);
            } else {
                let index = Index { name: text(0), table: text(1), column: int(2) as usize, root: int(3) as u32 };
                catalog.indexes.insert(index.name.clone(), index);
            }
            Ok(true)
        })?;
        Ok(catalog)
    }

    /// Saves a table's entry. If the histograms make it too large for one tree entry, they are left out.
    pub fn save_table(pager: &mut Pager, table: &Table) -> io::Result<()> {
        if Self::save_table_entry(pager, table, true).is_err() {
            return Self::save_table_entry(pager, table, false);
        }
        Ok(())
    }

    fn save_table_entry(pager: &mut Pager, table: &Table, histograms: bool) -> io::Result<()> {
        let columns: Vec<String> = table.columns.iter().map(|c| format!("{}:{}", c.name, c.kind.name())).collect();
        let mut row = vec![
            Value::Text(table.name.clone()),
            Value::Int(table.root as i64),
            Value::Int(table.primary_key as i64),
            Value::Int(table.rows.map_or(-1, |n| n as i64)),
            Value::Text(columns.join(",")),
        ];
        for stats in &table.stats {
            match stats {
                Some(s) => {
                    let histogram: Vec<String> = if histograms { s.histogram.iter().map(|v| format!("{v}")).collect() } else { Vec::new() };
                    row.extend([Value::Int(s.distinct as i64), Value::Int(s.nulls as i64), truncate(&s.min), truncate(&s.max), Value::Text(histogram.join(";"))])
                }
                None => row.extend([Value::Int(-1), Value::Int(0), Value::Null, Value::Null, Value::Text(String::new())]),
            }
        }
        btree::insert(pager, CATALOG_ROOT, format!("t/{}", table.name).as_bytes(), &encode_row(&row)).map(|_| ())
    }

    pub fn save_index(pager: &mut Pager, index: &Index) -> io::Result<()> {
        let row = [Value::Text(index.name.clone()), Value::Text(index.table.clone()), Value::Int(index.column as i64), Value::Int(index.root as i64)];
        btree::insert(pager, CATALOG_ROOT, format!("i/{}", index.name).as_bytes(), &encode_row(&row)).map(|_| ())
    }

    pub fn indexes_of<'a>(&'a self, table: &'a str) -> impl Iterator<Item = &'a Index> + 'a {
        self.indexes.values().filter(move |i| i.table == table)
    }
}

/// Long text is cut before it is stored as a column's minimum or maximum: the catalog entry must fit a page.
fn truncate(value: &Value) -> Value {
    match value {
        Value::Text(s) if s.len() > 24 => Value::Text(s.chars().take(24).collect()),
        other => other.clone(),
    }
}
