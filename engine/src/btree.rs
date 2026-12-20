//! A B+tree of byte-string keys and values on top of the pager (docs/storage.md, "The tree").
//!
//! Keys compare as bytes. Leaves hold the entries and are chained left to right; interior nodes hold
//! separator keys: child i holds the keys k with separator[i-1] <= k < separator[i]. A node is read from
//! its page into a `Node`, changed, and written back whole; it splits when it no longer fits a page.
//! The root never moves, so whoever stores a root page number can keep it.
//!
//! Deleting removes the entry and nothing else: nodes are never merged and pages never freed.
use std::io;

use crate::pager::{Pager, PAGE};

/// The largest key plus value the tree accepts: a quarter of a page, so that a split always works.
pub const MAX_ENTRY: usize = PAGE / 4 - 16;
const HEADER: usize = 7;

#[derive(Default, Debug)]
pub struct Node {
    pub leaf: bool,
    pub keys: Vec<Vec<u8>>,
    pub values: Vec<Vec<u8>>,
    pub children: Vec<u32>,
    pub next: u32,
}

fn bad(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

impl Node {
    pub fn new_leaf() -> Node {
        Node { leaf: true, ..Node::default() }
    }

    pub fn size(&self) -> usize {
        let keys: usize = self.keys.iter().map(|k| k.len()).sum();
        if self.leaf {
            HEADER + keys + self.values.iter().map(|v| v.len()).sum::<usize>() + 4 * self.keys.len()
        } else {
            HEADER + 4 + keys + 6 * self.keys.len()
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(PAGE);
        out.push(if self.leaf { 1 } else { 2 });
        out.extend_from_slice(&(self.keys.len() as u16).to_le_bytes());
        out.extend_from_slice(&self.next.to_le_bytes());
        if self.leaf {
            for (key, value) in self.keys.iter().zip(&self.values) {
                out.extend_from_slice(&(key.len() as u16).to_le_bytes());
                out.extend_from_slice(&(value.len() as u16).to_le_bytes());
                out.extend_from_slice(key);
                out.extend_from_slice(value);
            }
        } else {
            out.extend_from_slice(&self.children[0].to_le_bytes());
            for (key, child) in self.keys.iter().zip(&self.children[1..]) {
                out.extend_from_slice(&(key.len() as u16).to_le_bytes());
                out.extend_from_slice(key);
                out.extend_from_slice(&child.to_le_bytes());
            }
        }
        debug_assert!(out.len() <= PAGE);
        out.resize(PAGE, 0);
        out
    }

    pub fn decode(data: &[u8]) -> io::Result<Node> {
        let mut at = HEADER;
        let mut take = |n: usize| -> io::Result<&[u8]> {
            let slice = data.get(at..at + n).ok_or_else(|| bad("a tree page is cut short"))?;
            at += n;
            Ok(slice)
        };
        let count = u16::from_le_bytes([data[1], data[2]]) as usize;
        let mut node = Node { leaf: data[0] == 1, next: u32::from_le_bytes(data[3..7].try_into().unwrap()), ..Node::default() };
        match data[0] {
            1 => {
                for _ in 0..count {
                    let head = take(4)?;
                    let (klen, vlen) = (u16::from_le_bytes([head[0], head[1]]) as usize, u16::from_le_bytes([head[2], head[3]]) as usize);
                    node.keys.push(take(klen)?.to_vec());
                    node.values.push(take(vlen)?.to_vec());
                }
            }
            2 => {
                node.children.push(u32::from_le_bytes(take(4)?.try_into().unwrap()));
                for _ in 0..count {
                    let head = take(2)?;
                    let klen = u16::from_le_bytes([head[0], head[1]]) as usize;
                    node.keys.push(take(klen)?.to_vec());
                    node.children.push(u32::from_le_bytes(take(4)?.try_into().unwrap()));
                }
            }
            other => return Err(bad(&format!("not a tree page (type byte {other})"))),
        }
        Ok(node)
    }

    /// Which child holds `key`: the number of separators that are <= key.
    fn child_for(&self, key: &[u8]) -> usize {
        self.keys.partition_point(|k| k.as_slice() <= key)
    }
}

fn load(pager: &mut Pager, page: u32) -> io::Result<Node> {
    Node::decode(&pager.read(page)?)
}

fn store(pager: &mut Pager, page: u32, node: &Node) {
    pager.write(page, node.encode());
}

/// Makes a new, empty tree and returns its root page.
pub fn create(pager: &mut Pager) -> u32 {
    let page = pager.allocate();
    store(pager, page, &Node::new_leaf());
    page
}

/// Whether a node that overflowed at its right end, at the right edge of the tree, is split unevenly.
/// DB_SPLIT=half switches that off, for the measurement in the README.
fn append_split() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("DB_SPLIT").as_deref() != Ok("half"))
}

/// Splits `node` in two; returns the separator and the new right node.
///
/// Normally the cut is at half the bytes. When keys arrive in ascending order that leaves every node
/// half empty for ever, because nothing is inserted into the left half again. So when `at_end` says the
/// overflow came from an insertion at the right end of the rightmost node, only the last entry moves.
fn split(node: &mut Node, at_end: bool) -> (Vec<u8>, Node) {
    let half = node.size() / 2;
    let (mut bytes, mut cut) = (HEADER, 0);
    for (i, key) in node.keys.iter().enumerate() {
        bytes += key.len() + if node.leaf { node.values[i].len() + 4 } else { 6 };
        if bytes >= half {
            cut = i;
            break;
        }
    }
    let mut cut = cut.clamp(1, node.keys.len() - 1);
    if at_end && append_split() && node.keys.len() >= 3 {
        cut = if node.leaf { node.keys.len() - 1 } else { node.keys.len() - 2 };
    }
    if node.leaf {
        let right = Node { leaf: true, keys: node.keys.split_off(cut), values: node.values.split_off(cut), children: Vec::new(), next: node.next };
        (right.keys[0].clone(), right)
    } else {
        // The separator at the cut moves up; it is in neither half.
        let right_keys = node.keys.split_off(cut + 1);
        let separator = node.keys.pop().unwrap();
        let right = Node { leaf: false, keys: right_keys, values: Vec::new(), children: node.children.split_off(cut + 1), next: 0 };
        (separator, right)
    }
}

/// `rightmost` says that `page` is on the right edge of the tree.
fn insert_into(pager: &mut Pager, page: u32, key: &[u8], value: &[u8], replaced: &mut bool, rightmost: bool) -> io::Result<Option<(Vec<u8>, u32)>> {
    let mut node = load(pager, page)?;
    let at_end;
    if node.leaf {
        match node.keys.binary_search_by(|k| k.as_slice().cmp(key)) {
            Ok(i) => {
                node.values[i] = value.to_vec();
                *replaced = true;
                at_end = false;
            }
            Err(i) => {
                at_end = rightmost && i == node.keys.len();
                node.keys.insert(i, key.to_vec());
                node.values.insert(i, value.to_vec());
            }
        }
    } else {
        let i = node.child_for(key);
        at_end = rightmost && i == node.keys.len();
        match insert_into(pager, node.children[i], key, value, replaced, at_end)? {
            None => return Ok(None),
            Some((separator, right)) => {
                node.keys.insert(i, separator);
                node.children.insert(i + 1, right);
            }
        }
    }
    if node.size() <= PAGE {
        store(pager, page, &node);
        return Ok(None);
    }
    let (separator, mut right) = split(&mut node, at_end);
    let right_page = pager.allocate();
    if node.leaf {
        right.next = node.next;
        node.next = right_page;
    }
    store(pager, right_page, &right);
    store(pager, page, &node);
    Ok(Some((separator, right_page)))
}

/// Inserts or replaces. Returns whether the key was already there.
pub fn insert(pager: &mut Pager, root: u32, key: &[u8], value: &[u8]) -> io::Result<bool> {
    if key.len() + value.len() > MAX_ENTRY {
        return Err(bad(&format!("an entry of {} bytes is too large (the limit is {MAX_ENTRY})", key.len() + value.len())));
    }
    let mut replaced = false;
    if let Some((separator, right)) = insert_into(pager, root, key, value, &mut replaced, true)? {
        // The root split. Its left half moves to a new page so that the root's page number stays the same.
        let left = pager.allocate();
        let data = pager.read(root)?;
        pager.write(left, data);
        store(pager, root, &Node { leaf: false, keys: vec![separator], values: Vec::new(), children: vec![left, right], next: 0 });
    }
    Ok(replaced)
}

fn find_leaf(pager: &mut Pager, root: u32, key: Option<&[u8]>) -> io::Result<Node> {
    let mut node = load(pager, root)?;
    while !node.leaf {
        let i = key.map_or(0, |k| node.child_for(k));
        node = load(pager, node.children[i])?;
    }
    Ok(node)
}

pub fn get(pager: &mut Pager, root: u32, key: &[u8]) -> io::Result<Option<Vec<u8>>> {
    let mut node = find_leaf(pager, root, Some(key))?;
    Ok(node.keys.binary_search_by(|k| k.as_slice().cmp(key)).ok().map(|i| std::mem::take(&mut node.values[i])))
}

/// Removes a key. Returns whether it was there.
pub fn delete(pager: &mut Pager, root: u32, key: &[u8]) -> io::Result<bool> {
    let mut page = root;
    let mut node = load(pager, page)?;
    while !node.leaf {
        page = node.children[node.child_for(key)];
        node = load(pager, page)?;
    }
    match node.keys.binary_search_by(|k| k.as_slice().cmp(key)) {
        Ok(i) => {
            node.keys.remove(i);
            node.values.remove(i);
            store(pager, page, &node);
            Ok(true)
        }
        Err(_) => Ok(false),
    }
}

/// Calls `visit` for every entry with key >= `start`, in key order, until it returns false.
pub fn scan(pager: &mut Pager, root: u32, start: Option<&[u8]>, mut visit: impl FnMut(&[u8], &[u8]) -> io::Result<bool>) -> io::Result<()> {
    let mut node = find_leaf(pager, root, start)?;
    let mut i = start.map_or(0, |s| node.keys.partition_point(|k| k.as_slice() < s));
    loop {
        while i < node.keys.len() {
            if !visit(&node.keys[i], &node.values[i])? {
                return Ok(());
            }
            i += 1;
        }
        if node.next == 0 {
            return Ok(());
        }
        node = load(pager, node.next)?;
        i = 0;
    }
}

/// What `check` found: the shape of a tree whose invariants hold.
#[derive(Default, Debug, Clone, Copy)]
pub struct Shape {
    pub entries: u64,
    pub leaves: u64,
    pub interior: u64,
    pub depth: u32,
    pub bytes_used: u64,
}

fn check_node(pager: &mut Pager, page: u32, low: Option<&[u8]>, high: Option<&[u8]>, depth: u32, shape: &mut Shape, leaves: &mut Vec<(u32, u32)>) -> io::Result<()> {
    let node = load(pager, page)?;
    for pair in node.keys.windows(2) {
        if pair[0] >= pair[1] {
            return Err(bad(&format!("page {page}: keys are not in ascending order")));
        }
    }
    if let (Some(low), Some(first)) = (low, node.keys.first()) {
        if first.as_slice() < low {
            return Err(bad(&format!("page {page}: a key is below its parent's separator")));
        }
    }
    if let (Some(high), Some(last)) = (high, node.keys.last()) {
        if last.as_slice() >= high {
            return Err(bad(&format!("page {page}: a key is not below its parent's next separator")));
        }
    }
    shape.bytes_used += node.size() as u64;
    if node.leaf {
        if shape.depth != 0 && shape.depth != depth {
            return Err(bad(&format!("page {page}: leaves are at different depths")));
        }
        shape.depth = depth;
        shape.leaves += 1;
        shape.entries += node.keys.len() as u64;
        leaves.push((page, node.next));
        return Ok(());
    }
    if node.children.len() != node.keys.len() + 1 {
        return Err(bad(&format!("page {page}: {} children for {} separators", node.children.len(), node.keys.len())));
    }
    shape.interior += 1;
    for (i, &child) in node.children.iter().enumerate() {
        let child_low = if i == 0 { low } else { Some(node.keys[i - 1].as_slice()) };
        let child_high = if i == node.keys.len() { high } else { Some(node.keys[i].as_slice()) };
        check_node(pager, child, child_low, child_high, depth + 1, shape, leaves)?;
    }
    Ok(())
}

/// Verifies every invariant of the tree: order within nodes, separators bounding their subtrees, all
/// leaves at one depth, and the leaf chain visiting the leaves in order.
pub fn check(pager: &mut Pager, root: u32) -> io::Result<Shape> {
    let mut shape = Shape::default();
    let mut leaves = Vec::new();
    check_node(pager, root, None, None, 1, &mut shape, &mut leaves)?;
    for pair in leaves.windows(2) {
        if pair[0].1 != pair[1].0 {
            return Err(bad(&format!("leaf {} is chained to page {} but the next leaf is {}", pair[0].0, pair[0].1, pair[1].0)));
        }
    }
    if leaves.last().map_or(false, |l| l.1 != 0) {
        return Err(bad("the last leaf is chained to another page"));
    }
    Ok(shape)
}
