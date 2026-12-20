//! minidb <database file> [--cache pages]
//!
//! Reads one statement per line from standard input and answers each with one line of JSON:
//! {"ok":true,"columns":[...],"rows":[[...]],"changed":n} or {"ok":false,"error":"..."}.
//! The answer to a statement that changes data is written only after it is durable, so a client that
//! has read "ok" for a COMMIT may rely on it.
//!
//! Lines starting with a dot are commands for tests and measurements:
//!   .check   verify every tree and index       .stats   counters as JSON
//!   .ops     number of write/sync operations so far
use std::io::{self, BufRead, Write};
use std::path::Path;

use minidb::exec::Database;
use minidb::value::json_string;
use minidb::vfs;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("usage: minidb <database file> [--cache pages]");
        std::process::exit(2);
    }
    let cache = args.iter().position(|a| a == "--cache").and_then(|i| args.get(i + 1)).and_then(|n| n.parse().ok()).unwrap_or(2000);
    let mut db = match Database::open(Path::new(&args[1]), cache) {
        Ok(db) => db,
        Err(error) => {
            println!("{{\"ok\":false,\"error\":{}}}", json_string(&error));
            std::process::exit(1);
        }
    };
    let stdout = io::stdout();
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() || line.starts_with("--") {
            continue;
        }
        let answer = match line {
            ".check" => match db.check() {
                Ok(report) => format!("{{\"ok\":true,\"report\":[{}]}}", report.iter().map(|l| json_string(l)).collect::<Vec<_>>().join(",")),
                Err(error) => format!("{{\"ok\":false,\"error\":{}}}", json_string(&error)),
            },
            ".ops" => format!("{{\"ok\":true,\"ops\":{}}}", vfs::operations()),
            ".stats" => {
                let (p, c) = (db.pager.stats, db.counters);
                format!(
                    "{{\"ok\":true,\"pages\":{},\"wal_frames\":{},\"cache_hits\":{},\"cache_misses\":{},\"db_reads\":{},\"wal_reads\":{},\"commits\":{},\"frames_written\":{},\"checkpoints\":{},\"recovered_frames\":{},\"discarded_bytes\":{},\"rows_scanned\":{},\"index_entries\":{},\"row_lookups\":{},\"ops\":{}}}",
                    db.pager.page_count(), db.pager.wal_frames(), p.cache_hits, p.cache_misses, p.db_reads, p.wal_reads, p.commits, p.frames_written,
                    p.checkpoints, p.recovered_frames, p.discarded_bytes, c.rows_scanned, c.index_entries, c.row_lookups, vfs::operations()
                )
            }
            sql => match db.execute(sql) {
                Ok(output) => {
                    let columns: Vec<String> = output.columns.iter().map(|c| json_string(c)).collect();
                    let rows: Vec<String> = output.rows.iter().map(|row| format!("[{}]", row.iter().map(|v| v.to_json()).collect::<Vec<_>>().join(","))).collect();
                    format!("{{\"ok\":true,\"columns\":[{}],\"rows\":[{}],\"changed\":{}}}", columns.join(","), rows.join(","), output.changed)
                }
                Err(error) => format!("{{\"ok\":false,\"error\":{}}}", json_string(&error)),
            },
        };
        let mut out = stdout.lock();
        if writeln!(out, "{answer}").and_then(|_| out.flush()).is_err() {
            break;
        }
    }
}
