//! Files, and the ways they fail (docs/storage.md, "The crash model").
//!
//! Every write, sync and truncate the engine performs goes through `DbFile`. With `DB_CRASH_AT=n` in the
//! environment the process dies at its n-th such operation, and before it does, the files are put into a
//! state a power cut could have left them in:
//!
//! * of the writes made to a file since its last sync, only a prefix survives (how long: random);
//! * the operation being performed, if it is a write, is applied only in part (torn), and the file
//!   may or may not already have its new length, the missing part reading as zeros.
//!
//! Synced data always survives. This is the "prefix" model of crash testing: it does not reorder
//! writes, which real disks can do.
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

struct Undo {
    offset: u64,
    old: Vec<u8>,
    old_len: u64,
}

#[derive(Default)]
struct State {
    crash_at: Option<u64>,
    ops: u64,
    rng: u64,
    unsynced: HashMap<PathBuf, Vec<Undo>>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with_state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    let mut guard = STATE.lock().unwrap();
    let state = guard.get_or_insert_with(|| {
        let number = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<u64>().ok());
        State { crash_at: number("DB_CRASH_AT"), rng: number("DB_CRASH_SEED").unwrap_or(1) | 1, ..State::default() }
    });
    f(state)
}

fn next_random(state: &mut State) -> u64 {
    // xorshift64*
    state.rng ^= state.rng >> 12;
    state.rng ^= state.rng << 25;
    state.rng ^= state.rng >> 27;
    state.rng.wrapping_mul(0x2545F4914F6CDD1D)
}

/// The number of write, sync and truncate operations performed so far by this process.
pub fn operations() -> u64 {
    with_state(|s| s.ops)
}

/// Undo a random suffix of every file's unsynced writes, then die.
fn crash(state: &mut State, torn: Option<(&File, u64, &[u8])>) -> ! {
    let paths: Vec<PathBuf> = state.unsynced.keys().cloned().collect();
    for path in paths {
        let undos = state.unsynced.remove(&path).unwrap();
        let lost = (next_random(state) % (undos.len() as u64 + 1)) as usize;
        if let Ok(file) = OpenOptions::new().write(true).open(&path) {
            for undo in undos.iter().rev().take(lost) {
                let _ = file.set_len(undo.old_len);
                let _ = file.write_all_at(&undo.old, undo.offset);
            }
            let _ = file.sync_all();
        }
    }
    if let Some((file, offset, data)) = torn {
        let keep = (next_random(state) % (data.len() as u64 + 1)) as usize;
        let _ = file.write_all_at(&data[..keep], offset);
        // Half the time the file's length is already updated although the rest of the data never arrived:
        // the tail then reads as zeros. File systems that journal metadata but not data can do this.
        // DB_TORN=short switches this off, to show what a weaker crash model cannot find.
        if next_random(state) % 2 == 0 && std::env::var("DB_TORN").as_deref() != Ok("short") {
            if let Ok(meta) = file.metadata() {
                let _ = file.set_len(meta.len().max(offset + data.len() as u64));
            }
        }
        let _ = file.sync_all();
    }
    std::process::exit(77);
}

pub struct DbFile {
    file: File,
    path: PathBuf,
    len: u64,
}

impl DbFile {
    pub fn open(path: &Path) -> io::Result<DbFile> {
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        let len = file.metadata()?.len();
        Ok(DbFile { file, path: path.to_path_buf(), len })
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    /// Fills `buf` from `offset`; bytes past the end of the file read as zero.
    pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let mut done = 0;
        while done < buf.len() {
            let n = self.file.read_at(&mut buf[done..], offset + done as u64)?;
            if n == 0 {
                buf[done..].fill(0);
                break;
            }
            done += n;
        }
        Ok(())
    }

    fn remember(&self, state: &mut State, offset: u64, len: u64) {
        // Only when a crash is scheduled: remembering old contents costs a read per write.
        if state.crash_at.is_none() {
            return;
        }
        let end = (offset + len).min(self.len);
        let mut old = vec![0u8; end.saturating_sub(offset) as usize];
        let _ = self.read_at(offset, &mut old);
        state.unsynced.entry(self.path.clone()).or_default().push(Undo { offset, old, old_len: self.len });
    }

    pub fn write_at(&mut self, offset: u64, data: &[u8]) -> io::Result<()> {
        with_state(|state| {
            state.ops += 1;
            if state.crash_at == Some(state.ops) {
                crash(state, Some((&self.file, offset, data)));
            }
            self.remember(state, offset, data.len() as u64);
        });
        self.file.write_all_at(data, offset)?;
        self.len = self.len.max(offset + data.len() as u64);
        Ok(())
    }

    pub fn sync(&mut self) -> io::Result<()> {
        with_state(|state| {
            state.ops += 1;
            if state.crash_at == Some(state.ops) {
                crash(state, None);
            }
            state.unsynced.remove(&self.path);
        });
        // With a crash scheduled the test is about ordering, not about the disk: skip the real fsync,
        // which would only make ten thousand runs slow.
        if with_state(|s| s.crash_at.is_some()) {
            return Ok(());
        }
        self.file.sync_data()
    }

    pub fn truncate(&mut self, len: u64) -> io::Result<()> {
        with_state(|state| {
            state.ops += 1;
            if state.crash_at == Some(state.ops) {
                crash(state, None);
            }
            if len < self.len {
                self.remember(state, len, self.len - len);
            }
        });
        self.file.set_len(len)?;
        self.len = len;
        Ok(())
    }
}
