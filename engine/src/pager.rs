//! Pages, the write-ahead log and recovery (docs/storage.md).
//!
//! A transaction changes pages in memory only. Commit appends the changed pages to the log, the last
//! one marked as a commit, and syncs the log: from that moment the transaction is durable. The database
//! file itself is only written by a checkpoint, which copies the newest committed version of every
//! logged page into place, syncs, and then empties the log. A reader looks in memory, then in the log,
//! then in the database file.
//!
//! Recovery reads the log from the start and keeps everything up to the last commit frame whose
//! checksum chain is intact. Nothing is ever undone, because nothing uncommitted is ever written to the
//! database file.
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::vfs::DbFile;

pub const PAGE: usize = 4096;
const DB_MAGIC: &[u8; 8] = b"MINIDB01";
const WAL_MAGIC: &[u8; 8] = b"MINIWAL1";
const WAL_HEADER: u64 = 16;
const FRAME_HEADER: usize = 24;
const FRAME: u64 = (FRAME_HEADER + PAGE) as u64;

/// Deliberate mistakes, switched on by DB_DEFECT, that the crash tests must be able to find.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Defect {
    None,
    /// Commit returns without syncing the log.
    NoWalSync,
    /// Recovery accepts frames without verifying their checksums.
    NoChecksum,
    /// A checkpoint empties the log before the database file has been synced.
    NoDbSync,
    /// A checkpoint empties the log first and copies the pages afterwards.
    TruncateFirst,
    /// A commit frame is written first, the transaction's other pages after it.
    CommitFirst,
}

/// Mistakes in the SQL layer, for the differential tests to find. Also switched on by DB_DEFECT:
/// `join-first` (a hash join keeps one match per key), `stale-index` (UPDATE leaves indexes alone),
/// `and-null` (NULL AND false is NULL), `between-exclusive` (index ranges drop their end points).
pub fn sql_defect(name: &str) -> bool {
    static CHOSEN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    CHOSEN.get_or_init(|| std::env::var("DB_DEFECT").unwrap_or_default()) == name
}

impl Defect {
    pub fn from_env() -> Defect {
        match std::env::var("DB_DEFECT").as_deref() {
            Ok("no-wal-sync") => Defect::NoWalSync,
            Ok("no-checksum") => Defect::NoChecksum,
            Ok("no-db-sync") => Defect::NoDbSync,
            Ok("truncate-first") => Defect::TruncateFirst,
            Ok("commit-first") => Defect::CommitFirst,
            _ => Defect::None,
        }
    }
}

fn checksum(previous: u64, header: &[u8], data: &[u8]) -> u64 {
    // FNV-1a over the frame, seeded with the previous frame's checksum so that frames only verify in sequence.
    let mut h = previous ^ 0xcbf29ce484222325;
    for &b in header.iter().chain(data.iter()) {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3);
    }
    h
}

struct Cached {
    data: Vec<u8>,
    dirty: bool,
    tick: u64,
}

#[derive(Default, Clone, Copy, Debug)]
pub struct Stats {
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub wal_reads: u64,
    pub db_reads: u64,
    pub commits: u64,
    pub frames_written: u64,
    pub checkpoints: u64,
    pub recovered_frames: u64,
    pub discarded_bytes: u64,
}

pub struct Pager {
    db: DbFile,
    wal: DbFile,
    cache: HashMap<u32, Cached>,
    capacity: usize,
    tick: u64,
    wal_index: HashMap<u32, u64>,
    wal_end: u64,
    wal_salt: u64,
    wal_checksum: u64,
    page_count: u32,
    committed_page_count: u32,
    pub sync: bool,
    pub checkpoint_frames: u64,
    defect: Defect,
    pub stats: Stats,
}

pub fn wal_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push("-wal");
    PathBuf::from(name)
}

impl Pager {
    pub fn open(path: &Path, capacity: usize) -> io::Result<Pager> {
        let db = DbFile::open(path)?;
        let wal = DbFile::open(&wal_path(path))?;
        let mut pager = Pager {
            db,
            wal,
            cache: HashMap::new(),
            capacity: capacity.max(16),
            tick: 0,
            wal_index: HashMap::new(),
            wal_end: WAL_HEADER,
            wal_salt: 0,
            wal_checksum: 0,
            page_count: 0,
            committed_page_count: 0,
            sync: std::env::var("DB_SYNC").as_deref() != Ok("off"),
            checkpoint_frames: 1000,
            defect: Defect::from_env(),
            stats: Stats::default(),
        };
        if pager.db.len() >= PAGE as u64 {
            let mut header = vec![0u8; PAGE];
            pager.db.read_at(0, &mut header)?;
            if &header[..8] == DB_MAGIC {
                pager.page_count = u32::from_le_bytes(header[8..12].try_into().unwrap());
            }
        }
        pager.recover()?;
        pager.committed_page_count = pager.page_count;
        if pager.page_count == 0 {
            // A new database: page 0 is the header. It becomes durable with the first commit.
            let mut header = vec![0u8; PAGE];
            header[..8].copy_from_slice(DB_MAGIC);
            pager.page_count = 1;
            pager.write(0, header);
        }
        Ok(pager)
    }

    fn start_wal(&mut self, salt: u64) -> io::Result<()> {
        let mut header = [0u8; WAL_HEADER as usize];
        header[..8].copy_from_slice(WAL_MAGIC);
        header[8..].copy_from_slice(&salt.to_le_bytes());
        self.wal.truncate(0)?;
        self.wal.write_at(0, &header)?;
        if self.sync {
            self.wal.sync()?;
        }
        self.wal_salt = salt;
        self.wal_checksum = salt;
        self.wal_end = WAL_HEADER;
        self.wal_index.clear();
        Ok(())
    }

    fn recover(&mut self) -> io::Result<()> {
        let mut header = [0u8; WAL_HEADER as usize];
        self.wal.read_at(0, &mut header)?;
        if self.wal.len() < WAL_HEADER || &header[..8] != WAL_MAGIC {
            // No log, or a log whose first bytes never reached the disk: nothing was committed into it.
            self.stats.discarded_bytes = self.wal.len();
            return self.start_wal(0x9E3779B97F4A7C15 ^ self.db.len());
        }
        self.wal_salt = u64::from_le_bytes(header[8..].try_into().unwrap());
        let (mut previous, mut offset) = (self.wal_salt, WAL_HEADER);
        let (mut valid_end, mut valid_checksum) = (WAL_HEADER, self.wal_salt);
        let mut pending: Vec<(u32, u64)> = Vec::new();
        let mut frame = vec![0u8; FRAME as usize];
        while offset + FRAME <= self.wal.len() {
            self.wal.read_at(offset, &mut frame)?;
            let page = u32::from_le_bytes(frame[0..4].try_into().unwrap());
            let commit = u32::from_le_bytes(frame[4..8].try_into().unwrap());
            let salt = u64::from_le_bytes(frame[8..16].try_into().unwrap());
            let stored = u64::from_le_bytes(frame[16..24].try_into().unwrap());
            let computed = checksum(previous, &frame[..16], &frame[FRAME_HEADER..]);
            if salt != self.wal_salt || (stored != computed && self.defect != Defect::NoChecksum) {
                break;
            }
            previous = computed;
            pending.push((page, offset));
            offset += FRAME;
            if commit != 0 {
                for (page, at) in pending.drain(..) {
                    self.wal_index.insert(page, at);
                    self.stats.recovered_frames += 1;
                }
                self.page_count = commit;
                valid_end = offset;
                valid_checksum = computed;
            }
        }
        // Whatever follows the last commit is an unfinished transaction or garbage: cut it off, so that it
        // cannot be mistaken for something later.
        self.stats.discarded_bytes = self.wal.len() - valid_end;
        if self.wal.len() > valid_end {
            self.wal.truncate(valid_end)?;
        }
        self.wal_end = valid_end;
        self.wal_checksum = valid_checksum;
        Ok(())
    }

    pub fn page_count(&self) -> u32 {
        self.page_count
    }

    pub fn wal_frames(&self) -> u64 {
        (self.wal_end - WAL_HEADER) / FRAME
    }

    fn touch(&mut self) -> u64 {
        self.tick += 1;
        self.tick
    }

    fn evict(&mut self) {
        if self.cache.len() <= self.capacity + self.capacity / 8 {
            return;
        }
        // Drop the least recently used clean pages. Dirty pages must stay: their only copy is here.
        let mut clean: Vec<(u64, u32)> = self.cache.iter().filter(|(_, c)| !c.dirty).map(|(p, c)| (c.tick, *p)).collect();
        clean.sort_unstable();
        let excess = self.cache.len().saturating_sub(self.capacity);
        for (_, page) in clean.into_iter().take(excess) {
            self.cache.remove(&page);
        }
    }

    pub fn read(&mut self, page: u32) -> io::Result<Vec<u8>> {
        if page >= self.page_count {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("page {page} is past the end of the database ({} pages)", self.page_count)));
        }
        let tick = self.touch();
        if let Some(cached) = self.cache.get_mut(&page) {
            cached.tick = tick;
            self.stats.cache_hits += 1;
            return Ok(cached.data.clone());
        }
        self.stats.cache_misses += 1;
        let mut data = vec![0u8; PAGE];
        if let Some(&offset) = self.wal_index.get(&page) {
            self.wal.read_at(offset + FRAME_HEADER as u64, &mut data)?;
            self.stats.wal_reads += 1;
        } else {
            self.db.read_at(page as u64 * PAGE as u64, &mut data)?;
            self.stats.db_reads += 1;
        }
        self.cache.insert(page, Cached { data: data.clone(), dirty: false, tick });
        self.evict();
        Ok(data)
    }

    pub fn write(&mut self, page: u32, data: Vec<u8>) {
        debug_assert_eq!(data.len(), PAGE);
        let tick = self.touch();
        self.cache.insert(page, Cached { data, dirty: true, tick });
    }

    pub fn allocate(&mut self) -> u32 {
        self.page_count += 1;
        let page = self.page_count - 1;
        self.write(page, vec![0u8; PAGE]);
        page
    }

    pub fn has_changes(&self) -> bool {
        self.cache.values().any(|c| c.dirty)
    }

    fn append_frame(&mut self, page: u32, commit: u32, data: &[u8]) -> io::Result<()> {
        let mut frame = Vec::with_capacity(FRAME as usize);
        frame.extend_from_slice(&page.to_le_bytes());
        frame.extend_from_slice(&commit.to_le_bytes());
        frame.extend_from_slice(&self.wal_salt.to_le_bytes());
        let sum = checksum(self.wal_checksum, &frame, data);
        frame.extend_from_slice(&sum.to_le_bytes());
        frame.extend_from_slice(data);
        self.wal.write_at(self.wal_end, &frame)?;
        self.wal_checksum = sum;
        self.wal_end += FRAME;
        self.stats.frames_written += 1;
        Ok(())
    }

    /// Makes every change since the last commit durable. Returns when the log has been synced.
    pub fn commit(&mut self) -> io::Result<()> {
        let mut dirty: Vec<u32> = self.cache.iter().filter(|(_, c)| c.dirty).map(|(p, _)| *p).collect();
        if dirty.is_empty() {
            return Ok(());
        }
        dirty.sort_unstable();
        if self.defect == Defect::CommitFirst {
            dirty.reverse();
        }
        let mut written = Vec::with_capacity(dirty.len());
        for (i, &page) in dirty.iter().enumerate() {
            let last = i + 1 == dirty.len();
            // The defect marks the first frame as the commit instead of the last.
            let marks_commit = if self.defect == Defect::CommitFirst { i == 0 } else { last };
            let data = self.cache[&page].data.clone();
            let at = self.wal_end;
            self.append_frame(page, if marks_commit { self.page_count } else { 0 }, &data)?;
            written.push((page, at));
        }
        if self.sync && self.defect != Defect::NoWalSync {
            self.wal.sync()?;
        }
        for (page, at) in written {
            self.wal_index.insert(page, at);
            self.cache.get_mut(&page).unwrap().dirty = false;
        }
        self.committed_page_count = self.page_count;
        self.stats.commits += 1;
        self.evict();
        if self.wal_frames() >= self.checkpoint_frames {
            self.checkpoint()?;
        }
        Ok(())
    }

    /// Forgets every change since the last commit.
    pub fn rollback(&mut self) {
        self.cache.retain(|_, c| !c.dirty);
        self.page_count = self.committed_page_count;
    }

    fn copy_log_to_database(&mut self) -> io::Result<()> {
        let mut pages: Vec<(u32, u64)> = self.wal_index.iter().map(|(p, o)| (*p, *o)).collect();
        pages.sort_unstable();
        let mut data = vec![0u8; PAGE];
        for (page, offset) in pages {
            self.wal.read_at(offset + FRAME_HEADER as u64, &mut data)?;
            if page == 0 {
                data[8..12].copy_from_slice(&self.committed_page_count.to_le_bytes());
            }
            self.db.write_at(page as u64 * PAGE as u64, &data)?;
        }
        // The page count lives in the header page, which may not be in the log.
        let mut header = vec![0u8; PAGE];
        self.db.read_at(0, &mut header)?;
        header[..8].copy_from_slice(DB_MAGIC);
        header[8..12].copy_from_slice(&self.committed_page_count.to_le_bytes());
        self.db.write_at(0, &header)
    }

    /// Copies the log into the database file and empties the log. Only between transactions.
    pub fn checkpoint(&mut self) -> io::Result<()> {
        if self.wal_index.is_empty() || self.has_changes() {
            return Ok(());
        }
        let next_salt = self.wal_salt.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        if self.defect == Defect::TruncateFirst {
            let saved = self.wal_index.clone();
            // Wrong: the only durable copy of these pages is thrown away before they are in the database file.
            let mut images = Vec::new();
            for (&page, &offset) in &saved {
                let mut data = vec![0u8; PAGE];
                self.wal.read_at(offset + FRAME_HEADER as u64, &mut data)?;
                images.push((page, data));
            }
            self.start_wal(next_salt)?;
            for (page, mut data) in images {
                if page == 0 {
                    data[8..12].copy_from_slice(&self.committed_page_count.to_le_bytes());
                }
                self.db.write_at(page as u64 * PAGE as u64, &data)?;
            }
            let mut header = vec![0u8; PAGE];
            self.db.read_at(0, &mut header)?;
            header[..8].copy_from_slice(DB_MAGIC);
            header[8..12].copy_from_slice(&self.committed_page_count.to_le_bytes());
            self.db.write_at(0, &header)?;
            self.db.sync()?;
        } else {
            self.copy_log_to_database()?;
            if self.sync && self.defect != Defect::NoDbSync {
                self.db.sync()?;
            }
            self.start_wal(next_salt)?;
        }
        self.stats.checkpoints += 1;
        Ok(())
    }
}
