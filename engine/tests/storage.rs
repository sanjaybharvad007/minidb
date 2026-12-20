//! The pager and the B+tree against simple models.
use std::collections::BTreeMap;
use std::path::PathBuf;

use minidb::btree;
use minidb::pager::{wal_path, Pager, PAGE};

fn scratch(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("minidb-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(wal_path(&path));
    path
}

/// A small deterministic generator, so that the tests need no dependency.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn bytes(&mut self, max: u64) -> Vec<u8> {
        (0..self.below(max) + 1).map(|_| (self.below(26) as u8) + b'a').collect()
    }
}

fn contents(pager: &mut Pager, root: u32) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut all = Vec::new();
    btree::scan(pager, root, None, |k, v| {
        all.push((k.to_vec(), v.to_vec()));
        Ok(true)
    })
    .unwrap();
    all
}

#[test]
fn tree_matches_a_sorted_map_through_inserts_replacements_and_deletes() {
    let path = scratch("model");
    let mut pager = Pager::open(&path, 64).unwrap();
    let root = btree::create(&mut pager);
    let mut model: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
    let mut random = Random(42);
    for step in 0..30000 {
        let key = random.bytes(12);
        if random.below(4) == 0 {
            assert_eq!(btree::delete(&mut pager, root, &key).unwrap(), model.remove(&key).is_some());
        } else {
            let value = random.bytes(60);
            assert_eq!(btree::insert(&mut pager, root, &key, &value).unwrap(), model.insert(key, value).is_some());
        }
        if step % 5000 == 4999 {
            pager.commit().unwrap();
            let shape = btree::check(&mut pager, root).unwrap();
            assert_eq!(shape.entries as usize, model.len());
        }
    }
    let expected: Vec<_> = model.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    assert_eq!(contents(&mut pager, root), expected);
    for (key, value) in model.iter().take(500) {
        assert_eq!(btree::get(&mut pager, root, key).unwrap().as_ref(), Some(value));
    }
    assert_eq!(btree::get(&mut pager, root, b"not a key!").unwrap(), None);
    assert!(btree::check(&mut pager, root).unwrap().depth >= 2);
}

#[test]
fn scan_starts_at_the_first_key_not_below_the_start() {
    let path = scratch("scan");
    let mut pager = Pager::open(&path, 64).unwrap();
    let root = btree::create(&mut pager);
    for i in (0..2000u32).step_by(2) {
        btree::insert(&mut pager, root, &i.to_be_bytes(), b"v").unwrap();
    }
    for start in [0u32, 1, 777, 1998, 1999, 5000] {
        let mut seen = Vec::new();
        btree::scan(&mut pager, root, Some(&start.to_be_bytes()), |k, _| {
            seen.push(u32::from_be_bytes(k.try_into().unwrap()));
            Ok(seen.len() < 3)
        })
        .unwrap();
        let expected: Vec<u32> = (start..2000).filter(|i| i % 2 == 0).take(3).collect();
        assert_eq!(seen, expected, "start {start}");
    }
}

#[test]
fn large_entries_split_correctly_and_oversized_ones_are_refused() {
    let path = scratch("large");
    let mut pager = Pager::open(&path, 64).unwrap();
    let root = btree::create(&mut pager);
    let mut random = Random(7);
    let mut model = BTreeMap::new();
    for _ in 0..800 {
        let key = random.bytes(200);
        let value = vec![b'x'; random.below(btree::MAX_ENTRY as u64 - 200) as usize];
        btree::insert(&mut pager, root, &key, &value).unwrap();
        model.insert(key, value);
    }
    assert_eq!(btree::check(&mut pager, root).unwrap().entries as usize, model.len());
    assert_eq!(contents(&mut pager, root).len(), model.len());
    assert!(btree::insert(&mut pager, root, b"k", &vec![0u8; btree::MAX_ENTRY]).is_err());
}

#[test]
fn committed_data_survives_reopening_and_uncommitted_data_does_not() {
    let path = scratch("reopen");
    let root;
    {
        let mut pager = Pager::open(&path, 64).unwrap();
        root = btree::create(&mut pager);
        for i in 0..3000u32 {
            btree::insert(&mut pager, root, &i.to_be_bytes(), b"committed").unwrap();
        }
        pager.commit().unwrap();
        for i in 3000..6000u32 {
            btree::insert(&mut pager, root, &i.to_be_bytes(), b"never committed").unwrap();
        }
        // dropped without commit: as if the process had died here
    }
    let mut pager = Pager::open(&path, 64).unwrap();
    assert!(pager.stats.recovered_frames > 0, "nothing was checkpointed, so the data must come from the log");
    assert_eq!(btree::check(&mut pager, root).unwrap().entries, 3000);
}

#[test]
fn rollback_restores_the_last_commit() {
    let path = scratch("rollback");
    let mut pager = Pager::open(&path, 64).unwrap();
    let root = btree::create(&mut pager);
    btree::insert(&mut pager, root, b"a", b"1").unwrap();
    pager.commit().unwrap();
    let pages = pager.page_count();
    for i in 0..5000u32 {
        btree::insert(&mut pager, root, &i.to_be_bytes(), b"x").unwrap();
    }
    btree::delete(&mut pager, root, b"a").unwrap();
    pager.rollback();
    assert_eq!(pager.page_count(), pages);
    assert_eq!(contents(&mut pager, root), vec![(b"a".to_vec(), b"1".to_vec())]);
}

#[test]
fn checkpoint_moves_the_log_into_the_database_file() {
    let path = scratch("checkpoint");
    let root;
    {
        let mut pager = Pager::open(&path, 64).unwrap();
        root = btree::create(&mut pager);
        for i in 0..4000u32 {
            btree::insert(&mut pager, root, &i.to_be_bytes(), b"value").unwrap();
        }
        pager.commit().unwrap();
        assert!(pager.wal_frames() > 0);
        pager.checkpoint().unwrap();
        assert_eq!(pager.wal_frames(), 0);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), pager.page_count() as u64 * PAGE as u64);
    }
    let mut pager = Pager::open(&path, 64).unwrap();
    assert_eq!(pager.stats.recovered_frames, 0);
    assert_eq!(btree::check(&mut pager, root).unwrap().entries, 4000);
}

#[test]
fn a_damaged_log_tail_is_cut_off_at_the_last_good_commit() {
    let path = scratch("damage");
    let root;
    {
        let mut pager = Pager::open(&path, 64).unwrap();
        root = btree::create(&mut pager);
        btree::insert(&mut pager, root, b"first", b"1").unwrap();
        pager.commit().unwrap();
        btree::insert(&mut pager, root, b"second", b"2").unwrap();
        pager.commit().unwrap();
    }
    // Flip one byte in the last frame of the log: the second commit no longer verifies.
    let wal = wal_path(&path);
    let mut bytes = std::fs::read(&wal).unwrap();
    let at = bytes.len() - 100;
    bytes[at] ^= 0xFF;
    std::fs::write(&wal, &bytes).unwrap();
    let mut pager = Pager::open(&path, 64).unwrap();
    assert!(pager.stats.discarded_bytes > 0);
    assert_eq!(contents(&mut pager, root), vec![(b"first".to_vec(), b"1".to_vec())]);
    // And the database goes on working after the cut.
    btree::insert(&mut pager, root, b"third", b"3").unwrap();
    pager.commit().unwrap();
    drop(pager);
    let mut pager = Pager::open(&path, 64).unwrap();
    assert_eq!(contents(&mut pager, root).len(), 2);
}

#[test]
fn a_small_cache_gives_the_same_answers() {
    let path = scratch("cache");
    let mut pager = Pager::open(&path, 16).unwrap();
    let root = btree::create(&mut pager);
    for i in 0..20000u32 {
        btree::insert(&mut pager, root, &i.to_be_bytes(), &[7u8; 40]).unwrap();
        if i % 500 == 0 {
            pager.commit().unwrap();
        }
    }
    pager.commit().unwrap();
    assert_eq!(btree::check(&mut pager, root).unwrap().entries, 20000);
    assert!(pager.stats.cache_misses > 100, "with 16 pages of cache most reads must miss");
}

#[test]
fn ascending_inserts_fill_pages_and_random_inserts_fill_them_about_two_thirds() {
    let fill = |keys: Vec<u32>, name: &str| {
        let path = scratch(name);
        let mut pager = Pager::open(&path, 256).unwrap();
        let root = btree::create(&mut pager);
        for key in &keys {
            btree::insert(&mut pager, root, &key.to_be_bytes(), &[1u8; 60]).unwrap();
        }
        let shape = btree::check(&mut pager, root).unwrap();
        assert_eq!(shape.entries as usize, keys.len());
        shape.bytes_used as f64 / ((shape.leaves + shape.interior) as f64 * PAGE as f64)
    };
    let ascending = fill((0..30000).collect(), "fill-ascending");
    let mut random = Random(3);
    let mut shuffled: Vec<u32> = (0..30000).collect();
    for i in (1..shuffled.len()).rev() {
        shuffled.swap(i, random.below(i as u64 + 1) as usize);
    }
    let scattered = fill(shuffled, "fill-random");
    assert!(ascending > 0.95, "ascending keys should leave pages nearly full, got {ascending:.2}");
    assert!((0.6..0.8).contains(&scattered), "random keys settle near ln 2 = 0.69, got {scattered:.2}");
}
