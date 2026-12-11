use defra_core::block::{CrdtDelta, JsonDeltaPayload};
use defra_core::json_crdt::{self, Conflict, Frontier, JsonEdit, JsonOp, ReplayBlock};
use document::{FieldOp, NormalValue};
use schema::{CType, FieldDescription};
use serde_json::{Map, Value};

use super::{
    DeltaParts, FieldCrdt, FieldCrdtError, FieldWrite, InPast, MergeResult, Tag, TaggedBlock,
    TaggedCrdt,
};
use crate::stored::{Part, StoredField, ValueKind};

/// A JSON value where every path is its own register
/// ([`json_crdt`](defra_core::json_crdt)). A block carries edits at paths,
/// and the field stores a [`Frontier`]: per path, the edits no later edit of
/// it or of a path above has seen. An edit removes only the edits in its
/// block's past, so the type is tagged ([`TaggedCrdt`]): a block's ID is a
/// digest of its priority, parents and edits ([`json_crdt::block_id`]).
pub struct JsonField;

/// A value as JSON, `None` when nil.
fn json_of(value: Option<&NormalValue>) -> Option<Value> {
    let value = value.filter(|value| !value.is_nil())?;
    match value.as_json() {
        Some(json) => Some(json.clone()),
        None => document::encoding::normal_value_to_json(value).ok(),
    }
}

/// [`json_of`] for a caller that has not yet bounded the value: a native value
/// is measured where it already lives, before it is copied, so a deep one
/// cannot overflow while being cloned.
fn json_of_checked(value: Option<&NormalValue>) -> crate::Result<Option<Value>> {
    if let Some(value) = value.filter(|value| !value.is_nil()) {
        check_depth(value)?;
    }
    Ok(json_of(value))
}

/// Refuse a native value whose encoded containers are deeper than
/// [`json_crdt::MAX_JSON_PATH_DEPTH`], measured by reference so nothing is
/// copied before the refusal can happen.
fn check_depth(value: &NormalValue) -> crate::Result<()> {
    // The CRDT's own error, so a peer's block is refused with the typed reason
    // and not a generic decode failure. The only failure this reports is depth.
    document::encoding::check_value_depth(value).map_err(|error| {
        let document::Error::JsonDepthTooDeep { depth, limit } = error else {
            unreachable!("a depth check reports only a depth")
        };
        FieldCrdtError::Core(defra_core::Error::JsonPathTooDeep { depth, limit })
    })
}

fn normal(value: Option<Value>) -> NormalValue {
    value.map_or(NormalValue::Null, NormalValue::Json)
}

fn decode_error(field: &FieldDescription, error: defra_core::Error) -> FieldCrdtError {
    match error {
        // A peer's block may carry a path deeper than the CRDT admits; the
        // merge admission needs the typed error to refuse the block.
        defra_core::Error::JsonPathTooDeep { .. } => FieldCrdtError::Core(error),
        error => FieldCrdtError::Decode {
            field: field.name.clone(),
            message: error.to_string(),
        },
    }
}

fn frontier(field: &FieldDescription, state: Option<Part<'_>>) -> crate::Result<Frontier> {
    match state.filter(|state| !state.value.is_empty()) {
        Some(state) => Frontier::decode(state.value).map_err(|error| decode_error(field, error)),
        None => Ok(Frontier::default()),
    }
}

fn stored(name: &str, priority: u64, frontier: &Frontier) -> crate::Result<StoredField> {
    Ok(StoredField {
        name: name.to_owned(),
        kind: ValueKind::Json,
        priority,
        value: frontier
            .encode()
            .map_err(|error| FieldCrdtError::Encode(error.to_string()))?,
    })
}

fn encode_ops(ops: &[JsonOp]) -> crate::Result<Vec<u8>> {
    json_crdt::encode_ops(ops).map_err(|error| FieldCrdtError::Encode(error.to_string()))
}

fn encode_write(nonce: i64, ops: &[JsonOp]) -> crate::Result<Vec<u8>> {
    json_crdt::encode_write(nonce, ops).map_err(|error| FieldCrdtError::Encode(error.to_string()))
}

/// The map `node` holds, after making it an empty one if it held anything else.
fn map_of(node: &mut Value) -> &mut Map<String, Value> {
    if !node.is_object() {
        *node = Value::Object(Map::new());
    }
    match node {
        Value::Object(map) => map,
        _ => unreachable!("the node was just made a map"),
    }
}

/// `value` after `ops`, in order, each at its path. A map edit sets an empty
/// map, dropping what was below. A set through a value that is not a map
/// makes it one, as the merge does. A delete never creates
/// anything: one through a missing path or a value that is not a map changes
/// nothing.
fn apply_ops(value: &mut Option<Value>, ops: &[JsonOp]) {
    for op in ops {
        let Some((last, parents)) = op.path.split_last() else {
            *value = match &op.edit {
                JsonEdit::Set(new) => Some(new.clone()),
                JsonEdit::Map => Some(Value::Object(Map::new())),
                JsonEdit::Delete => None,
            };
            continue;
        };
        if let JsonEdit::Delete = op.edit {
            let mut node = value.as_mut();
            for key in parents {
                node = node
                    .and_then(Value::as_object_mut)
                    .and_then(|map| map.get_mut(key));
            }
            if let Some(map) = node.and_then(Value::as_object_mut) {
                map.remove(last);
            }
            continue;
        }
        let mut node = value.get_or_insert(Value::Null);
        for key in parents {
            node = map_of(node).entry(key.clone()).or_insert(Value::Null);
        }
        let map = map_of(node);
        match &op.edit {
            JsonEdit::Set(new) => {
                map.insert(last.clone(), new.clone());
            }
            JsonEdit::Map => {
                map.insert(last.clone(), Value::Object(Map::new()));
            }
            JsonEdit::Delete => {}
        }
    }
}

/// The value at `path` of `value`, if every key on the way is in a map.
fn value_at<'value>(value: Option<&'value Value>, path: &[String]) -> Option<&'value Value> {
    path.iter()
        .try_fold(value?, |node, key| node.as_object()?.get(key))
}

/// The ops that set `value` at `path` over `current`: an object sets each of
/// its leaves at its own path, making each path above a map where it is not
/// one already, and leaves every other key alone.
fn deep_set(path: &mut Vec<String>, current: Option<&Value>, value: &Value, ops: &mut Vec<JsonOp>) {
    let Value::Object(map) = value else {
        ops.push(JsonOp {
            path: path.clone(),
            edit: JsonEdit::Set(value.clone()),
        });
        return;
    };
    let current = current.and_then(Value::as_object);
    if current.is_none() {
        ops.push(JsonOp {
            path: path.clone(),
            edit: JsonEdit::Map,
        });
    }
    for (key, child) in map {
        path.push(key.clone());
        deep_set(path, current.and_then(|map| map.get(key)), child, ops);
        path.pop();
    }
}

/// Make the ops written so far in a block agree with an edit at `path` that
/// follows them. A block's ops are one edit to the frontier, none in the
/// past of another, so an edit does not remove what the same block wrote
/// below it, and a value the block wrote above it races the map the edit
/// implies. Read in order, the edit replaces what is at and below `path`
/// and makes each path above it a map: the earlier ops at or below `path`
/// are dropped, and a value above it becomes a map.
fn settle_earlier(ops: &mut Vec<JsonOp>, path: &[String]) {
    ops.retain(|op| !op.path.starts_with(path));
    for op in ops.iter_mut() {
        if path.starts_with(&op.path) && matches!(op.edit, JsonEdit::Set(_)) {
            op.edit = JsonEdit::Map;
        }
    }
}

/// What `frontier` reads as once a local block carrying `ops` lands on it.
/// The block's priority is above every stored edit's.
fn landed(frontier: &Frontier, ops: &[JsonOp]) -> Option<Value> {
    let mut landed = frontier.clone();
    landed.compose(frontier.local_delta(ops, &[], u64::MAX));
    landed.materialize()
}

/// The shallowest path where `landed` and `read` differ other than in what
/// two maps hold, or `None` when they are equal.
fn mismatch(landed: Option<&Value>, read: Option<&Value>) -> Option<Vec<String>> {
    match (landed, read) {
        (Some(Value::Object(landed)), Some(Value::Object(read))) => {
            landed.keys().chain(read.keys()).find_map(|key| {
                let mut path = mismatch(landed.get(key), read.get(key))?;
                path.insert(0, key.clone());
                Some(path)
            })
        }
        (landed, read) if landed == read => None,
        _ => Some(Vec::new()),
    }
}

/// The ops a block carries for `op` written over `current`: a set is the
/// diff from `current`, and a set of an object at a path is a set of each of
/// its leaves. Each op is read against the value the ones before it left.
fn block_ops(current: Option<&Value>, op: &FieldOp) -> crate::Result<Vec<JsonOp>> {
    let edits = match op {
        FieldOp::Set(value) => {
            // A whole-field set's diff is as deep as the value it replaces, so
            // bound the value before `json_of` clones it and `diff` walks it.
            let value = json_of_checked(Some(value))?;
            // The diff's ops are never deeper than the value it read, which
            // `json_of_checked` has already bounded.
            return Ok(json_crdt::diff(current, value.as_ref()));
        }
        FieldOp::Paths(edits) => edits,
        op => {
            return Err(FieldCrdtError::UnsupportedOp {
                crdt: CType::Json,
                op: op.name(),
            })
        }
    };
    let mut working = current.cloned();
    let mut ops: Vec<JsonOp> = Vec::with_capacity(edits.len());
    for edit in edits {
        json_crdt::check_path_depths(std::slice::from_ref(edit)).map_err(FieldCrdtError::Core)?;
        settle_earlier(&mut ops, &edit.path);
        let start = ops.len();
        match &edit.edit {
            JsonEdit::Set(value) => {
                // The path plus the value is the depth `check_path_depths`
                // above already read, so `deep_set` cannot recurse past it.
                let at = value_at(working.as_ref(), &edit.path);
                deep_set(&mut edit.path.clone(), at, value, &mut ops);
            }
            _ => ops.push(edit.clone()),
        }
        // `deep_set` and `settle_earlier` only emit ops no deeper than the edit
        // checked above, so the expansion needs no second walk.
        apply_ops(&mut working, &ops[start..]);
    }
    Ok(ops)
}

impl JsonField {
    /// The edits of a Json field's `state` that lost a race at a path to an
    /// edit that had not seen them. Refused for a field of any other type.
    pub fn conflicts(
        field: &FieldDescription,
        state: Option<Part<'_>>,
    ) -> crate::Result<Vec<Conflict>> {
        if field.crdt_type != CType::Json {
            return Err(FieldCrdtError::UnsupportedOp {
                crdt: field.crdt_type,
                op: "conflict queries",
            });
        }
        Ok(frontier(field, state)?.conflicts())
    }
}

impl FieldCrdt for JsonField {
    fn ctype(&self) -> CType {
        CType::Json
    }

    fn replicates_ops(&self) -> bool {
        true
    }

    /// A written value replaces the field's, as the diff from the stored one
    /// once the write reads it ([`TaggedCrdt::write_data`]).
    fn op(&self, input: NormalValue, _creating: bool) -> crate::Result<FieldOp> {
        check_depth(&input)?;
        Ok(FieldOp::Set(input))
    }

    /// A named set sets each leaf of the value at its path and leaves every
    /// other key alone; path edits are taken as they are.
    fn named_op(&self, op: FieldOp) -> crate::Result<FieldOp> {
        match op {
            FieldOp::Set(value) => {
                check_depth(&value)?;
                Ok(FieldOp::Paths(vec![JsonOp {
                    path: Vec::new(),
                    edit: JsonEdit::Set(json_of(Some(&value)).unwrap_or(Value::Null)),
                }]))
            }
            op @ FieldOp::Paths(_) => Ok(op),
            op => Err(FieldCrdtError::UnsupportedOp {
                crdt: CType::Json,
                op: op.name(),
            }),
        }
    }

    fn apply(
        &self,
        _field: &FieldDescription,
        current: Option<&NormalValue>,
        op: &FieldOp,
    ) -> crate::Result<NormalValue> {
        // A stored value may be a native JSON one, which must be measured
        // before the copy.
        let mut value = json_of_checked(current)?;
        let ops = block_ops(value.as_ref(), op)?;
        apply_ops(&mut value, &ops);
        Ok(normal(value))
    }

    /// The document value takes the write as its prepared operand
    /// ([`FieldOp::Operand`]), never as a value.
    fn write<'value>(
        &self,
        value: &'value NormalValue,
        _op: Option<&'value FieldOp>,
    ) -> FieldWrite<'value> {
        FieldWrite {
            data: value,
            merges: true,
        }
    }

    /// The edits a write makes: those it prepared, or, for a first write,
    /// its value written over an absent field. A nil first write makes no
    /// block.
    fn block_data(
        &self,
        value: &NormalValue,
        op: Option<&FieldOp>,
    ) -> crate::Result<Option<Vec<u8>>> {
        match op {
            Some(FieldOp::Operand { data, .. }) => Ok(Some(data.clone())),
            Some(op) => encode_ops(&block_ops(None, op)?).map(Some),
            None if value.is_nil() => Ok(None),
            None => self.encode(value).map(Some),
        }
    }

    /// The edits that write `data` over an absent field.
    fn encode(&self, data: &NormalValue) -> crate::Result<Vec<u8>> {
        let value = json_of_checked(Some(data))?;
        encode_ops(&json_crdt::diff(None, value.as_ref()))
    }

    /// The value a block's edits make of an absent field.
    fn decode(&self, field: &FieldDescription, data: &[u8]) -> crate::Result<NormalValue> {
        let ops = json_crdt::decode_ops(data).map_err(|error| decode_error(field, error))?;
        let mut value = None;
        apply_ops(&mut value, &ops);
        Ok(normal(value))
    }

    fn delta(&self, parts: DeltaParts<'_>) -> CrdtDelta {
        CrdtDelta::Json(JsonDeltaPayload {
            field_name: parts.field_name.to_owned(),
            priority: parts.priority,
            collection_version_id: parts.collection_version_id.to_owned(),
            data: parts.data,
        })
    }

    /// The frontier of `value` written by one root block at `priority`, the
    /// block a create writes.
    fn state(
        &self,
        field: &FieldDescription,
        priority: u64,
        value: &NormalValue,
    ) -> crate::Result<StoredField> {
        let json = json_of_checked(Some(value))?;
        let ops = json_crdt::diff(None, json.as_ref());
        let data = encode_ops(&ops)?;
        let frontier = Frontier::default().local_delta(
            &ops,
            &json_crdt::block_id(priority, &[], &data),
            priority,
        );
        stored(&field.name, priority, &frontier)
    }

    /// A frontier past the admitted depth is still a state: storage must be
    /// able to decode and fold it, or an operator's document would be lost.
    /// Only reading its value is refused (see `materialize`).
    fn state_is_valid(&self, state: Part<'_>) -> bool {
        if state.kind != ValueKind::Json {
            return false;
        }
        state.value.is_empty() || Frontier::decode(state.value).is_ok()
    }

    fn materialize(&self, state: Part<'_>) -> Option<NormalValue> {
        if state.kind != ValueKind::Json {
            return None;
        }
        if state.value.is_empty() {
            return Some(NormalValue::Null);
        }
        let frontier = Frontier::decode(state.value).ok()?;
        match frontier.materialize() {
            // A frontier written before the bound was enforced would recurse
            // without end here; refuse to read it rather than overflow.
            // `Frontier::materialize` scans the depth before it builds; it is
            // scanned again here only when that returned `None`.
            None => frontier.within_path_limit().then_some(NormalValue::Null),
            Some(value) => Some(normal(Some(value))),
        }
    }

    /// Operands compose: the later drops what it removes and adds its
    /// entries, keeping what both remove for a base not merged yet.
    fn merge(&self, state: &mut StoredField, incoming: StoredField) -> Option<MergeResult> {
        let decode = |bytes: &[u8]| {
            if bytes.is_empty() {
                Some(Frontier::default())
            } else {
                Frontier::decode(bytes).ok()
            }
        };
        let mut frontier = decode(&state.value)?;
        frontier.compose(decode(&incoming.value)?);
        state.value = frontier.encode().ok()?;
        state.priority = state.priority.max(incoming.priority);
        Some(MergeResult::Applied)
    }

    fn folds_exactly(&self, _state: Part<'_>) -> bool {
        true
    }

    fn tagged(&self) -> Option<&dyn TaggedCrdt> {
        Some(self)
    }
}

impl TaggedCrdt for JsonField {
    fn op_id(&self, priority: u64, parents: &[Vec<u8>], data: &[u8]) -> Vec<u8> {
        json_crdt::block_id(priority, parents, data)
    }

    fn tags(&self, field: &FieldDescription, state: Part<'_>) -> crate::Result<Vec<Tag>> {
        Ok(frontier(field, Some(state))?
            .entries()
            .iter()
            .map(|entry| Tag {
                priority: entry.priority,
                id: entry.block.clone(),
            })
            .collect())
    }

    fn write_data(
        &self,
        field: &FieldDescription,
        state: Option<Part<'_>>,
        op: &FieldOp,
        nonce: i64,
    ) -> crate::Result<Vec<u8>> {
        let frontier = frontier(field, state)?;
        let current = frontier.materialize();
        if current.is_none() && !frontier.within_path_limit() {
            // The stored state names a path past the limit: refining it would
            // read it first, so refuse the write rather than treat it as
            // absent and overwrite an operator's data.
            return Err(FieldCrdtError::Core(defra_core::Error::JsonPathTooDeep {
                depth: frontier.deepest_path(),
                limit: json_crdt::MAX_JSON_PATH_DEPTH,
            }));
        }
        let mut ops = block_ops(current.as_ref(), op)?;
        let mut read = current;
        apply_ops(&mut read, &ops);
        // A map the stored value reads as may only be implied by a set below
        // it, which the write cannot see: a delete of that set takes the map
        // with it. Where the ops do not land as the write reads, the write
        // rewrites that subtree whole, which anchors the map.
        while let Some(path) = mismatch(landed(&frontier, &ops).as_ref(), read.as_ref()) {
            ops.retain(|op| !op.path.starts_with(&path));
            match value_at(read.as_ref(), &path) {
                Some(value) => ops.extend(json_crdt::diff(None, Some(value)).into_iter().map(
                    |op| JsonOp {
                        path: path.iter().chain(&op.path).cloned().collect(),
                        edit: op.edit,
                    },
                )),
                None => ops.push(JsonOp {
                    path,
                    edit: JsonEdit::Delete,
                }),
            }
        }
        // A write's paths are bounded where encode builds them.
        encode_write(nonce, &ops)
    }

    fn effect(
        &self,
        field: &FieldDescription,
        state: Option<Part<'_>>,
        data: &[u8],
        id: &[u8],
        priority: u64,
        in_past: &InPast<'_>,
    ) -> crate::Result<StoredField> {
        let ops = json_crdt::decode_ops(data).map_err(|error| decode_error(field, error))?;
        let delta = frontier(field, state)?.delta(&ops, id, priority, in_past);
        stored(&field.name, priority, &delta)
    }

    /// The frontier of the whole DAG, each block reading only the entries
    /// its edits reach ([`json_crdt::replay`]).
    fn replay(
        &self,
        field: &FieldDescription,
        history: &[TaggedBlock],
    ) -> crate::Result<Option<StoredField>> {
        let Some(priority) = history.iter().map(|block| block.priority).max() else {
            return Ok(None);
        };
        let blocks = history
            .iter()
            .map(|block| ReplayBlock {
                cid: block.cid.clone(),
                parents: block.parents.clone(),
                priority: block.priority,
                data: block.data.clone(),
            })
            .collect();
        let frontier = json_crdt::replay(blocks).map_err(|error| FieldCrdtError::History {
            field: field.name.clone(),
            message: error.to_string(),
        })?;
        stored(&field.name, priority, &frontier).map(Some)
    }

    fn settle(&self, state: &mut StoredField) -> Option<()> {
        if state.value.is_empty() {
            return Some(());
        }
        let mut frontier = Frontier::decode(&state.value).ok()?;
        frontier.settle();
        state.value = frontier.encode().ok()?;
        Some(())
    }
}
