//! The JSON CRDT: every path of a JSON field is its own register.
//!
//! A JSON block carries [`JsonOp`]s, each one edit at one path: set a plain
//! value (a scalar or an array), make the path a map, or delete it. A field
//! stores a [`Frontier`]: for each path, the edits no later edit of that path
//! or of a path above it has seen. Edits racing on one path all stay, and
//! reading resolves them by priority, then block ID; the losers are the
//! conflicts query's answer.
//!
//! Edits at different depths meet two ways. An edit removes the edits it had
//! seen at its own path and below. An edit below a path its author had not
//! seen survives, and a set below a path makes that path a map, so an update
//! beats a concurrent delete. A delete below a path makes nothing.
//!
//! A [`Frontier`] is also an operand: the entries it removes and the entries
//! it adds. Applying one after another is [`Frontier::compose`], which is
//! exact and associative, and an operand never removes an entry its writer had
//! not seen, so concurrent operands commute and a writer of one path never
//! conflicts with a writer of another.
//!
//! The contract is `proofs/tla/JsonCrdt.tla`; the path key encoding and the
//! register laws are proven in `proofs/lean/JsonCrdt`.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::{Error, Result};

/// A path into a JSON value: its object keys, outermost first. The empty path
/// is the field itself.
pub type Path = Vec<String>;

/// Maximum container depth for a new JSON CRDT value, including the object
/// ancestors created by an edit. A delete never creates ancestors.
pub const MAX_JSON_PATH_DEPTH: usize = 128;

/// One edit at one path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum JsonEdit {
    /// The path holds this plain value: a scalar or an array, never an object.
    #[serde(rename = "set")]
    Set(Value),
    /// The path holds a map.
    #[serde(rename = "map")]
    Map,
    /// The path is gone.
    #[serde(rename = "del")]
    Delete,
}

/// One edit a JSON block carries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonOp {
    pub path: Path,
    pub edit: JsonEdit,
}

/// An edit on a frontier: the op, the block that made it, and the block IDs
/// of the edits above its path that its writer had seen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub path: Path,
    pub block: Vec<u8>,
    pub priority: u64,
    pub edit: JsonEdit,
    pub seen: Vec<Vec<u8>>,
}

/// A JSON field's stored value, or an operand on it: the entries it removes,
/// by path and block, and the entries it adds. A stored value removes nothing.
/// Both lists are sorted by path key, then block, with no repeats, so the
/// entries at a path and below it are one range; `decode` restores the order.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Frontier {
    removes: Vec<(Path, Vec<u8>)>,
    entries: Vec<Entry>,
}

/// Removed entries by (path key, block), each with its path and block.
type Removes = BTreeMap<(Vec<u8>, Vec<u8>), (Path, Vec<u8>)>;

/// One edit that lost a race at a path, as the conflicts query lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct Conflict {
    pub path: Path,
    pub block: Vec<u8>,
    pub priority: u64,
    pub edit: JsonEdit,
}

/// The key of a path: each segment with its 0 bytes written `0 255`, then
/// `0 1`. A path's key is a prefix of another's exactly when the path is that
/// one or above it, so a key range holds a path and everything below it.
pub fn encode_path(path: &[String]) -> Vec<u8> {
    let mut key = Vec::with_capacity(path.iter().map(|s| s.len() + 2).sum());
    for segment in path {
        for &byte in segment.as_bytes() {
            key.push(byte);
            if byte == 0 {
                key.push(255);
            }
        }
        key.extend_from_slice(&[0, 1]);
    }
    key
}

/// A path's key, byte by byte, as `encode_path` writes it, without building it.
fn key_bytes(path: &[String]) -> impl Iterator<Item = u8> + '_ {
    path.iter().flat_map(|segment| {
        segment
            .as_bytes()
            .iter()
            .flat_map(|&byte| std::iter::once(byte).chain((byte == 0).then_some(255)))
            .chain([0, 1])
    })
}

/// How `path`'s key sorts against `key`.
fn cmp_key(path: &[String], key: &[u8]) -> Ordering {
    key_bytes(path).cmp(key.iter().copied())
}

/// Whether `path`'s key starts with `key`: `path` is `key`'s path or below it.
fn key_starts_with(path: &[String], key: &[u8]) -> bool {
    let mut bytes = key_bytes(path);
    key.iter().all(|&byte| bytes.next() == Some(byte))
}

/// The path whose key is `key`, if it is one.
pub fn decode_path(mut key: &[u8]) -> Option<Path> {
    let mut path = Vec::new();
    let mut segment = Vec::new();
    while let Some((&byte, rest)) = key.split_first() {
        if byte != 0 {
            segment.push(byte);
            key = rest;
            continue;
        }
        let (&mark, rest) = rest.split_first()?;
        match mark {
            255 => segment.push(0),
            1 => path.push(String::from_utf8(std::mem::take(&mut segment)).ok()?),
            _ => return None,
        }
        key = rest;
    }
    segment.is_empty().then_some(path)
}

/// The ID a JSON block's edits take: a digest of its priority, its parents
/// and its plain ops. Every peer computes it from the block, and the writer
/// from the same three before the block exists.
pub fn block_id(priority: u64, parents: &[Vec<u8>], data: &[u8]) -> Vec<u8> {
    tagged_block_id(b"defra-json-block\0", priority, parents, data)
}

/// The ID a tagged block's operation takes under `domain`: a fixed-size digest
/// of its priority, its parents and its data, so a state that records the ID
/// per operation stores a constant number of bytes per operation however large
/// the payload was. Two CRDT types use different domains, so an ID of one
/// cannot name an operation of the other.
pub fn tagged_block_id(domain: &[u8], priority: u64, parents: &[Vec<u8>], data: &[u8]) -> Vec<u8> {
    let mut parents: Vec<&Vec<u8>> = parents.iter().collect();
    parents.sort_unstable();
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(priority.to_be_bytes());
    hasher.update((parents.len() as u64).to_be_bytes());
    for parent in parents {
        hasher.update((parent.len() as u64).to_be_bytes());
        hasher.update(parent);
    }
    hasher.update((data.len() as u64).to_be_bytes());
    hasher.update(data);
    hasher.finalize().to_vec()
}

/// The admission depth of a new edit: its path length plus one for a map or
/// the depth of a set's value. A delete only walks existing containers.
pub fn edit_depth(path: &[String], edit: &JsonEdit) -> usize {
    match edit {
        JsonEdit::Map => path.len() + 1,
        JsonEdit::Set(value) => path.len() + value_depth(value),
        JsonEdit::Delete => 0,
    }
}

/// Bound every value built by a batch before any edit takes effect.
pub fn check_path_depths(ops: &[JsonOp]) -> Result<()> {
    match ops
        .iter()
        .map(|op| edit_depth(&op.path, &op.edit))
        .find(|depth| *depth > MAX_JSON_PATH_DEPTH)
    {
        Some(depth) => Err(Error::JsonPathTooDeep {
            depth,
            limit: MAX_JSON_PATH_DEPTH,
        }),
        None => Ok(()),
    }
}

/// The `data` of a JSON block carrying `ops`.
pub fn encode_ops(ops: &[JsonOp]) -> Result<Vec<u8>> {
    check_path_depths(ops)?;
    let mut bytes = Vec::new();
    ciborium::into_writer(ops, &mut bytes)
        .map_err(|error| Error::Serialization(format!("json ops: {error}")))?;
    Ok(bytes)
}

/// The `data` of a JSON block a local update writes: `ops`, and a nonce
/// drawn for the write. Two writers that make the same edits on the same
/// heads at the same priority then write different data, so their blocks take
/// different IDs ([`block_id`]) and stay two operations, as their CIDs are two
/// blocks.
pub fn encode_write(nonce: i64, ops: &[JsonOp]) -> Result<Vec<u8>> {
    check_path_depths(ops)?;
    let mut bytes = Vec::new();
    ciborium::into_writer(&Write { nonce, ops }, &mut bytes)
        .map_err(|error| Error::Serialization(format!("json ops: {error}")))?;
    Ok(bytes)
}

/// A local update's block data: a CBOR map, where a create's is the bare list.
#[derive(Serialize)]
struct Write<'ops> {
    nonce: i64,
    ops: &'ops [JsonOp],
}

#[derive(Deserialize)]
struct WriteOps {
    ops: Vec<JsonOp>,
}

/// The ops a JSON block's `data` holds, from [`encode_ops`] or
/// [`encode_write`].
pub fn decode_ops(bytes: &[u8]) -> Result<Vec<JsonOp>> {
    let ops = decode_cbor_ops(bytes)?;
    check_path_depths(&ops)?;
    Ok(ops)
}

fn decode_cbor_ops(mut bytes: &[u8]) -> Result<Vec<JsonOp>> {
    const CBOR_MAP: u8 = 0xa0;
    let decoded = if bytes.first().is_some_and(|byte| byte & 0xe0 == CBOR_MAP) {
        ciborium::from_reader(&mut bytes).map(|write: WriteOps| write.ops)
    } else {
        ciborium::from_reader(&mut bytes)
    };
    decoded.map_err(|error| Error::Serialization(format!("json ops: {error}")))
}

/// The depth of the deepest container in `value`, by one walk that builds
/// nothing. A native JSON value may not have come from the parser, so it is
/// measured before a diff or expansion recurses through it.
pub fn value_depth(value: &Value) -> usize {
    children_of(value).map_or(0, |children| open_depth(vec![(children, 1)], 1))
}

/// The depth of an array that is not yet a [`Value`]: its own container plus
/// the deepest below it. A native array is measured before a caller clones it.
pub fn array_depth(items: &[Value]) -> usize {
    open_depth(vec![(Children::Array(items.iter()), 1)], 1)
}

/// One container's children, so the walk holds an iterator per *open*
/// container: memory follows depth, and a wide array of containers costs no
/// more than a narrow one.
enum Children<'a> {
    Map(serde_json::map::Values<'a>),
    Array(std::slice::Iter<'a, Value>),
}

impl<'a> Iterator for Children<'a> {
    type Item = &'a Value;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Children::Map(values) => values.next(),
            Children::Array(items) => items.next(),
        }
    }
}

fn children_of(value: &Value) -> Option<Children<'_>> {
    match value {
        Value::Object(map) => Some(Children::Map(map.values())),
        Value::Array(items) => Some(Children::Array(items.iter())),
        _ => None,
    }
}

/// The deepest container in the tree `open` walks, starting from `deepest`.
fn open_depth<'a>(mut open: Vec<(Children<'a>, usize)>, mut deepest: usize) -> usize {
    while let Some((iterator, depth)) = open.last_mut() {
        let Some(child) = iterator.next() else {
            open.pop();
            continue;
        };
        if let Some(children) = children_of(child) {
            let nested = *depth + 1;
            deepest = deepest.max(nested);
            open.push((children, nested));
        }
    }
    deepest
}

/// The fewest ops that turn `old` into `new`, both `None` when absent. Maps
/// are compared key by key; anything else that changed is set whole, and an
/// object replacing a non-object becomes a map and a set of each of its keys.
pub fn diff(old: Option<&Value>, new: Option<&Value>) -> Vec<JsonOp> {
    let mut ops = Vec::new();
    diff_at(&mut Vec::new(), old, new, &mut ops);
    ops
}

fn diff_at(path: &mut Path, old: Option<&Value>, new: Option<&Value>, ops: &mut Vec<JsonOp>) {
    let edit = |path: &Path, edit| JsonOp {
        path: path.clone(),
        edit,
    };
    match (old, new) {
        (None, None) => {}
        (Some(_), None) => ops.push(edit(&*path, JsonEdit::Delete)),
        (Some(Value::Object(old)), Some(Value::Object(new))) => {
            for key in old.keys().filter(|key| !new.contains_key(*key)) {
                path.push(key.clone());
                ops.push(edit(&*path, JsonEdit::Delete));
                path.pop();
            }
            for (key, value) in new {
                path.push(key.clone());
                diff_at(path, old.get(key), Some(value), ops);
                path.pop();
            }
        }
        (_, Some(Value::Object(new))) => {
            ops.push(edit(&*path, JsonEdit::Map));
            for (key, value) in new {
                path.push(key.clone());
                diff_at(path, None, Some(value), ops);
                path.pop();
            }
        }
        (old, Some(new)) => {
            if old != Some(new) {
                ops.push(edit(&*path, JsonEdit::Set(new.clone())));
            }
        }
    }
}

/// What a path reads as on its own.
enum Node<'a> {
    Absent,
    Map,
    Value(&'a Value),
}

/// A candidate in a path's race, with what it says about that path.
#[derive(Clone, Copy)]
struct Racer<'a> {
    entry: &'a Entry,
    /// It edits this very path, rather than setting a path below it.
    own: bool,
}

impl Racer<'_> {
    fn is_map(&self) -> bool {
        !self.own || self.entry.edit == JsonEdit::Map
    }
}

/// `a` beats `b`: higher priority, or the same priority and a higher block ID.
fn beats(a: &Entry, b: &Entry) -> bool {
    (a.priority, &a.block) > (b.priority, &b.block)
}

/// The entries of a frontier by path key, for range reads of a path and
/// everything below it.
struct Index<'a> {
    by_path: BTreeMap<Vec<u8>, Vec<&'a Entry>>,
}

impl<'a> Index<'a> {
    fn new(frontier: &'a Frontier) -> Self {
        let mut by_path: BTreeMap<Vec<u8>, Vec<&'a Entry>> = BTreeMap::new();
        for entry in &frontier.entries {
            by_path
                .entry(encode_path(&entry.path))
                .or_default()
                .push(entry);
        }
        Self { by_path }
    }

    /// The entries at `key`'s path and every path below it, with whether
    /// each is at the path itself.
    fn under<'k>(&'k self, key: &'k [u8]) -> impl Iterator<Item = (bool, &'a Entry)> + 'k {
        self.by_path
            .range(key.to_vec()..)
            .take_while(move |(k, _)| k.starts_with(key))
            .flat_map(move |(k, entries)| {
                let own = k.len() == key.len();
                entries.iter().map(move |entry| (own, *entry))
            })
    }

    /// The race at `key`'s path: its own edits and the sets below it. With
    /// any set below, the path's own deletes sit out, since an update beats a
    /// concurrent delete.
    fn racers(&self, key: &[u8]) -> Vec<Racer<'a>> {
        let all: Vec<Racer<'a>> = self
            .under(key)
            .filter(|(own, entry)| *own || entry.edit != JsonEdit::Delete)
            .map(|(own, entry)| Racer { entry, own })
            .collect();
        let implied = all.iter().any(|racer| !racer.own);
        all.into_iter()
            .filter(|racer| !(implied && racer.own && racer.entry.edit == JsonEdit::Delete))
            .collect()
    }

    fn winner(&self, key: &[u8]) -> Option<Racer<'a>> {
        self.racers(key).into_iter().reduce(|best, racer| {
            if beats(racer.entry, best.entry) {
                racer
            } else {
                best
            }
        })
    }

    fn node(&self, key: &[u8]) -> Node<'a> {
        match self.winner(key) {
            None => Node::Absent,
            Some(racer) if racer.is_map() => Node::Map,
            Some(racer) => match &racer.entry.edit {
                JsonEdit::Set(value) => Node::Value(value),
                JsonEdit::Map => Node::Map,
                JsonEdit::Delete => Node::Absent,
            },
        }
    }

    /// The value at `path`, whose key is `key`, given that every path above
    /// it is a map.
    fn build(&self, path: &mut Path, key: &[u8]) -> Result<Option<Value>> {
        let check = |depth| {
            if depth > MAX_JSON_PATH_DEPTH {
                Err(Error::JsonPathTooDeep {
                    depth,
                    limit: MAX_JSON_PATH_DEPTH,
                })
            } else {
                Ok(())
            }
        };
        match self.node(key) {
            Node::Absent => Ok(None),
            Node::Value(value) => {
                check(path.len() + value_depth(value))?;
                Ok(Some(value.clone()))
            }
            Node::Map => {
                let depth = path.len();
                check(depth + 1)?;
                let children: BTreeSet<&str> = self
                    .under(key)
                    .filter(|(own, entry)| !own && entry.edit != JsonEdit::Delete)
                    .map(|(_, entry)| entry.path[depth].as_str())
                    .collect();
                let mut map = Map::new();
                for child in children {
                    path.push(child.to_owned());
                    let child_key = encode_path(path);
                    // On error leave the stopping path intact for the caller.
                    if let Some(value) = self.build(path, &child_key)? {
                        map.insert(child.to_owned(), value);
                    }
                    path.pop();
                }
                Ok(Some(Value::Object(map)))
            }
        }
    }
}

impl Frontier {
    /// A frontier of `removes` and `entries` in any order, sorted as
    /// [`decode`](Self::decode) sorts them.
    pub fn new(removes: Vec<(Path, Vec<u8>)>, entries: Vec<Entry>) -> Self {
        let mut frontier = Self { removes, entries };
        frontier.sort();
        frontier
    }

    /// The entries it adds, sorted by path key, then block.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The entries it removes, by path and block, sorted the same way.
    pub fn removes(&self) -> &[(Path, Vec<u8>)] {
        &self.removes
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        ciborium::into_writer(self, &mut bytes)
            .map_err(|error| Error::Serialization(format!("json frontier: {error}")))?;
        Ok(bytes)
    }

    pub fn decode(mut bytes: &[u8]) -> Result<Self> {
        let mut frontier: Self = ciborium::from_reader(&mut bytes)
            .map_err(|error| Error::Serialization(format!("json frontier: {error}")))?;
        frontier.sort();
        Ok(frontier)
    }

    /// Put both lists in path key and block order, the last of any repeat
    /// winning, unless they already are.
    fn sort(&mut self) {
        let owned_entry_key = |entry: &Entry| (encode_path(&entry.path), entry.block.clone());
        if !is_strictly_sorted(&self.entries, entry_parts) {
            let entries: BTreeMap<EntryKey, Entry> = std::mem::take(&mut self.entries)
                .into_iter()
                .map(|entry| (owned_entry_key(&entry), entry))
                .collect();
            self.entries = entries.into_values().collect();
        }
        let owned_remove_key = |(path, block): &(Path, Vec<u8>)| (encode_path(path), block.clone());
        if !is_strictly_sorted(&self.removes, remove_parts) {
            let removes: Removes = std::mem::take(&mut self.removes)
                .into_iter()
                .map(|remove| (owned_remove_key(&remove), remove))
                .collect();
            self.removes = removes.into_values().collect();
        }
    }

    /// Apply `later` after this one: drop what it removes, add what it adds.
    /// The result removes what either removed, so it is itself an operand,
    /// and composing is associative. Each of `later`'s entries and removes is
    /// one binary search here, whatever this frontier's size.
    pub fn compose(&mut self, later: Frontier) {
        for (path, block) in &later.removes {
            if let Ok(at) = find(&self.entries, &encode_path(path), block, entry_parts) {
                self.entries.remove(at);
            }
        }
        for entry in later.entries {
            match find(
                &self.entries,
                &encode_path(&entry.path),
                &entry.block,
                entry_parts,
            ) {
                Ok(at) => self.entries[at] = entry,
                Err(at) => self.entries.insert(at, entry),
            }
        }
        for (path, block) in later.removes {
            if let Err(at) = find(&self.removes, &encode_path(&path), &block, remove_parts) {
                self.removes.insert(at, (path, block));
            }
        }
    }

    /// The same frontier as a stored value: what it removes no longer matters.
    pub fn settle(&mut self) {
        self.removes.clear();
    }

    /// The operand that writes `ops`, from the block `block` at `priority`,
    /// onto this frontier. `in_past` says whether an entry's block is in the
    /// new block's causal past: the edits it had seen at an op's path and
    /// below leave, and the edits above an op's path it had seen are recorded.
    /// An op reads only the entries at its path, below it and above it.
    pub fn delta<F>(&self, ops: &[JsonOp], block: &[u8], priority: u64, in_past: F) -> Frontier
    where
        F: DeltaCallback,
    {
        let mut removes = Removes::new();
        let mut entries: BTreeMap<Vec<u8>, Entry> = BTreeMap::new();
        for op in ops {
            let key = encode_path(&op.path);
            for entry in self.under(&key) {
                if in_past(&entry.block) {
                    removes.insert(
                        (encode_path(&entry.path), entry.block.clone()),
                        (entry.path.clone(), entry.block.clone()),
                    );
                }
            }
            let mut seen = BTreeSet::new();
            // A delete can name an arbitrarily long flat path. Do not build
            // every prefix of it when looking for recorded ancestors.
            if op.path.len() > MAX_JSON_PATH_DEPTH {
                for entry in &self.entries {
                    if entry.path.len() < op.path.len()
                        && op.path.starts_with(&entry.path)
                        && in_past(&entry.block)
                    {
                        seen.insert(entry.block.clone());
                    }
                }
            } else {
                for depth in 0..op.path.len() {
                    let above = encode_path(&op.path[..depth]);
                    for entry in self.at(&above) {
                        if in_past(&entry.block) {
                            seen.insert(entry.block.clone());
                        }
                    }
                }
            }
            entries.insert(
                key,
                Entry {
                    path: op.path.clone(),
                    block: block.to_vec(),
                    priority,
                    edit: op.edit.clone(),
                    seen: seen.into_iter().collect(),
                },
            );
        }
        Frontier {
            removes: removes.into_values().collect(),
            entries: entries.into_values().collect(),
        }
    }

    /// The entries at `key`'s path and every path below it: one range, since
    /// a key prefixes exactly its own path's and those below (`encode_path`).
    fn under(&self, key: &[u8]) -> &[Entry] {
        let start = self
            .entries
            .partition_point(|entry| cmp_key(&entry.path, key).is_lt());
        let len = self.entries[start..].partition_point(|entry| key_starts_with(&entry.path, key));
        &self.entries[start..start + len]
    }

    /// The entries at `key`'s path itself.
    fn at(&self, key: &[u8]) -> &[Entry] {
        let start = self
            .entries
            .partition_point(|entry| cmp_key(&entry.path, key).is_lt());
        let len = self.entries[start..].partition_point(|entry| cmp_key(&entry.path, key).is_eq());
        &self.entries[start..start + len]
    }

    /// The operand of a local write: its block's past is everything stored.
    pub fn local_delta(&self, ops: &[JsonOp], block: &[u8], priority: u64) -> Frontier {
        self.delta(ops, block, priority, |_| true)
    }

    /// The JSON this frontier reads as, or `None` when absent. Only winning
    /// edits can open containers: neither a tombstone nor a hidden set makes
    /// a document over-depth. Check before opening a map or copying a value.
    pub fn materialize(&self) -> Result<Option<Value>> {
        self.materialize_with_path(&mut Vec::new())
    }

    /// Like [`Self::materialize`], but leave the path of the first map or
    /// value that would exceed the depth limit in `path`. A local write can
    /// then repair a branch exposed by its preview without rendering it.
    /// Clears `path` before the walk and leaves it empty on success.
    pub fn materialize_with_path(&self, path: &mut Path) -> Result<Option<Value>> {
        path.clear();
        Index::new(self).build(path, &[])
    }

    /// Every edit that raced a path's winner and lost without the winner
    /// having seen it, except an implied map losing to a map: they agree. A
    /// block is listed once per path, however many paths below it sets.
    pub fn conflicts(&self) -> Vec<Conflict> {
        let index = Index::new(self);
        let mut conflicts = Vec::new();
        // Without an edit of its own a path can only race implied maps,
        // which always agree. No need to expand every prefix of a tombstone.
        for key in index.by_path.keys() {
            let Some(winner) = index.winner(key) else {
                continue;
            };
            let racers = index
                .under(key)
                .filter(|(own, entry)| *own || entry.edit != JsonEdit::Delete)
                .map(|(own, entry)| Racer { entry, own });
            let mut listed: BTreeSet<&[u8]> = BTreeSet::new();
            for racer in racers {
                let entry = racer.entry;
                if entry.block == winner.entry.block
                    || (racer.is_map() && winner.is_map())
                    || listed.contains(entry.block.as_slice())
                {
                    continue;
                }
                let concurrent = match (racer.own, winner.own) {
                    (true, true) => true,
                    (false, true) => !entry.seen.contains(&winner.entry.block),
                    (true, false) => !winner.entry.seen.contains(&entry.block),
                    (false, false) => true,
                };
                if concurrent {
                    let Some(path) = decode_path(key) else {
                        continue;
                    };
                    listed.insert(&entry.block);
                    conflicts.push(Conflict {
                        path,
                        block: entry.block.clone(),
                        priority: entry.priority,
                        edit: if racer.own {
                            entry.edit.clone()
                        } else {
                            JsonEdit::Map
                        },
                    });
                }
            }
        }
        conflicts
    }
}

fn entry_parts(entry: &Entry) -> (&[String], &[u8]) {
    (entry.path.as_slice(), entry.block.as_slice())
}

fn remove_parts((path, block): &(Path, Vec<u8>)) -> (&[String], &[u8]) {
    (path.as_slice(), block.as_slice())
}

/// Where the item with path key `key` and block `block` sits in `items`,
/// sorted by path key then block, or where it would go.
fn find<T, P>(items: &[T], key: &[u8], block: &[u8], parts: P) -> std::result::Result<usize, usize>
where
    P: FindCallback<T>,
{
    items.binary_search_by(|item| {
        let (path, item_block) = parts(item);
        cmp_key(path, key).then_with(|| item_block.cmp(block))
    })
}

/// Whether `items` are in path key then block order, with no repeats.
fn is_strictly_sorted<T, P>(items: &[T], parts: P) -> bool
where
    P: FindCallback<T>,
{
    items.windows(2).all(|pair| {
        let (path, block) = parts(&pair[0]);
        let (next_path, next_block) = parts(&pair[1]);
        key_bytes(path)
            .cmp(key_bytes(next_path))
            .then_with(|| block.cmp(next_block))
            .is_lt()
    })
}

/// One block of a Json field's DAG, for [`replay`]: its CID, its parents'
/// CIDs, its priority and its plain ops `data`.
pub struct ReplayBlock {
    pub cid: Vec<u8>,
    pub parents: Vec<Vec<u8>>,
    pub priority: u64,
    pub data: Vec<u8>,
}

/// Whether a block CID belongs to the document's published history.
pub type RecordedBlock<'history> = dyn Fn(&[u8]) -> bool + 'history;

/// The frontier of a whole Json DAG: every block merged after its parents,
/// which a higher priority than each of them guarantees. A block whose
/// parents are the tips merged so far has every entry in its past; any other
/// walks down its ancestors only as far as the entries it touches reach.
/// Each op reads only its own path, the paths below it and the ones above.
/// `recorded` identifies blocks already published for this document, not
/// just cached: a historical block can predate today's admission limit.
pub fn replay(mut blocks: Vec<ReplayBlock>, recorded: &RecordedBlock<'_>) -> Result<Frontier> {
    blocks.sort_by(|a, b| (a.priority, &a.cid).cmp(&(b.priority, &b.cid)));
    let mut merged: BTreeMap<Vec<u8>, Merged> = BTreeMap::new();
    let mut tips: BTreeSet<Vec<u8>> = BTreeSet::new();
    let mut entries: BTreeMap<EntryKey, Entry> = BTreeMap::new();
    for block in blocks {
        let id = block_id(block.priority, &block.parents, &block.data);
        let ops = decode_cbor_ops(&block.data)?;
        if let Err(error) = check_path_depths(&ops) {
            if !recorded(&block.cid) {
                return Err(error);
            }
        }
        let parents: BTreeSet<Vec<u8>> = block.parents.iter().cloned().collect();
        let all_past = parents == tips;
        let mut touched: Vec<Touched<'_>> = Vec::new();
        for (op_index, op) in ops.iter().enumerate() {
            let key = encode_path(&op.path);
            let below = entries
                .range((key.clone(), Vec::new())..)
                .take_while(|((path, _), _)| path.starts_with(&key));
            touched.extend(below.map(|(key, entry)| Touched {
                below: true,
                op_index,
                key,
                entry,
            }));
            let ancestor = |(key, entry)| Touched {
                below: false,
                op_index,
                key,
                entry,
            };
            if op.path.len() > MAX_JSON_PATH_DEPTH {
                touched.extend(
                    entries
                        .iter()
                        .filter(|(_, entry)| {
                            entry.path.len() < op.path.len() && op.path.starts_with(&entry.path)
                        })
                        .map(ancestor),
                );
            } else {
                for depth in 0..op.path.len() {
                    let above = encode_path(&op.path[..depth]);
                    let at = entries
                        .range((above.clone(), Vec::new())..)
                        .take_while(|((path, _), _)| *path == above);
                    touched.extend(at.map(ancestor));
                }
            }
        }
        let past = if all_past {
            BTreeSet::new()
        } else {
            let lowest = touched.iter().map(|t| t.entry.priority).min();
            past_ids(&merged, &block.parents, lowest.unwrap_or(u64::MAX))
        };
        let in_past = |entry: &Entry| all_past || past.contains(&entry.block);
        let mut removed = Vec::new();
        let mut seen: Vec<BTreeSet<Vec<u8>>> = vec![BTreeSet::new(); ops.len()];
        for touched in touched {
            if !in_past(touched.entry) {
                continue;
            }
            if touched.below {
                removed.push(touched.key.clone());
            } else {
                seen[touched.op_index].insert(touched.entry.block.clone());
            }
        }
        for key in removed {
            entries.remove(&key);
        }
        for (op, seen) in ops.into_iter().zip(seen) {
            entries.insert(
                (encode_path(&op.path), id.clone()),
                Entry {
                    path: op.path,
                    block: id.clone(),
                    priority: block.priority,
                    edit: op.edit,
                    seen: seen.into_iter().collect(),
                },
            );
        }
        for parent in &parents {
            tips.remove(parent);
        }
        tips.insert(block.cid.clone());
        merged.insert(
            block.cid,
            Merged {
                id,
                priority: block.priority,
                parents: block.parents,
            },
        );
    }
    Ok(Frontier {
        removes: Vec::new(),
        entries: entries.into_values().collect(),
    })
}

/// An entry's place in a replay: its path key and its block ID.
type EntryKey = (Vec<u8>, Vec<u8>);

/// A block a replay has merged: its ID, priority and parents' CIDs.
struct Merged {
    id: Vec<u8>,
    priority: u64,
    parents: Vec<Vec<u8>>,
}

/// An entry an op of the block being replayed reaches: at or below its
/// path, or above it.
struct Touched<'a> {
    below: bool,
    op_index: usize,
    key: &'a EntryKey,
    entry: &'a Entry,
}

/// The IDs of the merged blocks below `parents`, down to priority `lowest`:
/// no block further down can be an entry of that priority or above.
fn past_ids(
    merged: &BTreeMap<Vec<u8>, Merged>,
    parents: &[Vec<u8>],
    lowest: u64,
) -> BTreeSet<Vec<u8>> {
    let mut ids = BTreeSet::new();
    let mut visited: BTreeSet<&[u8]> = BTreeSet::new();
    let mut waiting: BTreeSet<(u64, &[u8])> = BTreeSet::new();
    let mut next: Vec<&[u8]> = parents.iter().map(Vec::as_slice).collect();
    loop {
        for cid in next.drain(..) {
            if let Some((cid, block)) = merged.get_key_value(cid) {
                if visited.insert(cid.as_slice()) {
                    waiting.insert((block.priority, cid.as_slice()));
                }
            }
        }
        let Some((priority, cid)) = waiting.pop_last() else {
            break;
        };
        if priority < lowest {
            break;
        }
        if let Some(block) = merged.get(cid) {
            ids.insert(block.id.clone());
            next.extend(block.parents.iter().map(Vec::as_slice));
        }
    }
    ids
}

pub trait DeltaCallback: Fn(&[u8]) -> bool {}

impl<CallbackImplementation> DeltaCallback for CallbackImplementation where
    CallbackImplementation: Fn(&[u8]) -> bool + ?Sized
{
}

trait FindCallback<T>: Fn(&T) -> (&[String], &[u8]) {}

impl<CallbackImplementation, T> FindCallback<T> for CallbackImplementation where
    CallbackImplementation: Fn(&T) -> (&[String], &[u8]) + ?Sized
{
}

#[cfg(test)]
#[path = "json_crdt_tests.rs"]
mod tests;
