//! Collection building methods
//!
//! Contains SdlParser methods for building CollectionVersion schemas:
//! - `collect_primary_directives()` - Gather @primary directive info
//! - `build_collections()` - Main entry point for building all collections
//! - `build_collection()` - Build a single collection schema
//!
//! Related modules:
//! - `builder_cycles` - Cycle detection (`detect_collection_set`, `find_sccs`)
//! - `builder_field_kinds` - Field kind resolution (`resolve_field_kind`)

use cid::Cid;

use crate::error::{QueryError, Result};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use schema::{
    CType, CollectionVersion, FieldDescription, FieldKind, IndexDescription,
    IndexedFieldDescription, VectorEmbeddingDescription,
};

use super::directives::IndexDirection;
use super::field_type_refusal::{unlisted, FieldTypeRefusal, FieldTypeRefusals};
use super::helpers::{
    generate_collection_id, generate_field_id, generate_function_field_id, generate_index_name,
    generate_relation_name,
};
use super::parser::{ParsedTypeDef, SdlParser};

type PrimaryDirectiveMap = RapidHashMap<(String, String, String), bool>;

impl<'a> SdlParser<'a> {
    pub(super) fn collect_primary_directives(
        &self,
        type_names: &RapidHashSet<String>,
    ) -> PrimaryDirectiveMap {
        let mut result = RapidHashMap::new();

        for (type_name, type_def) in &self.type_defs {
            for field in &type_def.fields {
                let target = &field.field_type.base_type;

                // Only consider relations to other types in the schema
                if type_names.contains(target) {
                    let relation_name = self.relation_name_for_field(type_name, field);
                    // Key: (source_type, target_type, relation_name) -> has_primary directive.
                    // The relation name is required because the same pair of collection types can
                    // participate in multiple independent relations with different primary sides.
                    let entry = result
                        .entry((type_name.clone(), target.clone(), relation_name))
                        .or_insert(false);
                    if field.directives.is_primary {
                        *entry = true;
                    }
                }
            }
        }

        for (type_name, type_def) in &self.type_defs {
            for field in &type_def.fields {
                let target = &field.field_type.base_type;
                let relation_name = self.relation_name_for_field(type_name, field);
                let counterpart = self.stored_counterpart(type_name, target, &relation_name);
                if counterpart.is_some_and(|counterpart| counterpart.states_primary) {
                    let key = (target.clone(), type_name.clone(), relation_name);
                    result.insert(key, true);
                }
            }
        }

        result
    }

    /// The stored other side of a kept type's relation, when the SDL leaves
    /// it out.
    fn stored_counterpart(
        &self,
        type_name: &str,
        target: &str,
        relation_name: &str,
    ) -> Option<schema::Counterpart> {
        if self.type_defs.contains_key(target) {
            return None;
        }
        self.kept_collections
            .counterpart(type_name, target, relation_name)
    }

    pub(super) fn relation_name_for_field(
        &self,
        source_type: &str,
        field: &super::parser::ParsedField,
    ) -> String {
        field.directives.relation_name.clone().unwrap_or_else(|| {
            generate_relation_name(source_type, &field.name, &field.field_type.base_type)
        })
    }

    /// Validate parsed types before building collections.
    /// Checks for NonNull fields, one-one relation primary constraints, and default value constraints.
    pub(super) fn build_collections(&self) -> Result<Vec<CollectionVersion>> {
        // Build collection names set for relation detection, including external types
        let mut type_names: RapidHashSet<_> = self.type_defs.keys().cloned().collect();
        type_names.extend(self.known_collections.keys().cloned());

        // Pre-validate all field types to accumulate multiple errors (Go compatibility).
        // Go collects ALL "no type found" errors before returning, rather than stopping at first.
        let scalar_types: RapidHashSet<&str> = [
            "String", "Int", "Float", "Float64", "Float32", "Boolean", "ID", "DateTime", "JSON",
            "Blob", "Self",
        ]
        .into_iter()
        .collect();
        let mut unlisted_scalars = Vec::new();
        let mut unknown_types = Vec::new();
        for type_def in self.type_defs.values() {
            for field in &type_def.fields {
                let base = &field.field_type.base_type;
                let refused = field
                    .field_type
                    .is_list
                    .then(|| unlisted(&field.name, base))
                    .flatten();
                if let Some(refused) = refused {
                    unlisted_scalars.push(refused);
                } else if !scalar_types.contains(base.as_str())
                    && !type_names.contains(base)
                    && base != &type_def.name
                {
                    let kind = match field.field_type.is_list {
                        true => format!("[{base}]"),
                        false => base.clone(),
                    };
                    unknown_types.push(FieldTypeRefusal::UnknownType {
                        field: field.name.clone(),
                        kind,
                    });
                }
            }
        }
        if !unlisted_scalars.is_empty() {
            // An unknown type beside a refused one keeps the refusal's code.
            let mut refusals = unlisted_scalars;
            refusals.append(&mut unknown_types);
            refusals.sort_by_key(ToString::to_string);
            return Err(FieldTypeRefusals(refusals).into());
        }
        if !unknown_types.is_empty() {
            let mut lines: Vec<String> = unknown_types.iter().map(ToString::to_string).collect();
            lines.sort();
            return Err(QueryError::parse(lines.join("\n")));
        }

        // Collect @primary directive information for determining actual primaryness
        let primary_directives = self.collect_primary_directives(&type_names);

        // Detect circular relation sets - types that form TRUE cycles
        // A cycle only occurs if BOTH sides of a mutual reference are PRIMARY
        // (i.e., neither has @primary making the other secondary)
        let (collection_set, collection_set_groups) =
            self.detect_collection_set(&type_names, &primary_directives);

        // Process types in alphabetical order (Go behavior)
        let mut sorted_type_names: Vec<_> = self.type_defs.keys().cloned().collect();
        sorted_type_names.sort();
        // Hashed last, so a new collection is hashed as it is without them.
        let (kept_type_names, sorted_type_names): (Vec<_>, Vec<_>) = sorted_type_names
            .into_iter()
            .partition(|name| self.kept_collections.id(name).is_some());

        // TOPOLOGICAL ORDER APPROACH (matches Go behavior):
        // Process types in topological order based on CID dependencies.
        //
        // A type A depends on type B if A has a PRIMARY relation field to B
        // (meaning B's CollectionID must be known to calculate A's CID).
        //
        // Types are sorted by:
        // 1. Dependency order (types with fewer dependencies first)
        // 2. Alphabetical order as tiebreaker
        //
        // This ensures that when we process a type, all types it depends on
        // have already been processed and their CollectionIDs are known.

        // Build dependency graph: which types does each type's CID depend on?
        let mut dependencies: RapidHashMap<String, RapidHashSet<String>> = RapidHashMap::new();

        for type_name in &sorted_type_names {
            let type_def = self.type_defs.get(type_name).ok_or_else(|| {
                QueryError::internal(format!("unknown type in dependency graph: {type_name}"))
            })?;
            let mut deps = RapidHashSet::new();

            for field in &type_def.fields {
                let target = &field.field_type.base_type;
                if !type_names.contains(target) || target == type_name {
                    continue; // Not a relation to another type in schema, or self-ref
                }
                if !self.type_defs.contains_key(target)
                    || self.kept_collections.id(target).is_some()
                {
                    continue; // A stored collection: its ID is known already
                }

                // Check if this field is PRIMARY (included in CID calculation)
                let is_array = field.field_type.is_list;
                if is_array {
                    continue; // Arrays are secondary, not in CID
                }

                let has_primary = field.directives.is_primary;
                let relation_name = self.relation_name_for_field(type_name, field);
                let counterpart_has_primary = primary_directives
                    .get(&(target.clone(), type_name.clone(), relation_name))
                    .copied()
                    .unwrap_or(false);

                let is_field_primary = has_primary || !counterpart_has_primary;
                if is_field_primary {
                    // If both types are in the same collection set, they use SelfRef
                    // (relative_id) instead of Relation (CID), so no CID dependency.
                    let same_set = match (
                        collection_set.get(type_name.as_str()),
                        collection_set.get(target.as_str()),
                    ) {
                        (Some(&(_, g1)), Some(&(_, g2))) => g1 == g2,
                        _ => false,
                    };
                    if !same_set {
                        deps.insert(target.clone());
                    }
                }
            }

            dependencies.insert(type_name.clone(), deps);
        }

        // Topological sort using Kahn's algorithm
        // In-degree = number of types this type depends on (not how many depend on it).
        // Types with in-degree 0 have no unresolved dependencies and can be processed.
        let mut in_degree: RapidHashMap<String, usize> = RapidHashMap::new();
        for (type_name, deps) in &dependencies {
            in_degree.insert(type_name.clone(), deps.len());
        }

        // Queue starts with types that have no dependencies
        let mut queue: Vec<&String> = sorted_type_names
            .iter()
            .filter(|name| {
                dependencies
                    .get(*name)
                    .map(|d| d.is_empty())
                    .unwrap_or(true)
            })
            .collect();
        // Sort queue alphabetically for determinism
        queue.sort();

        let mut processing_order = Vec::new();
        while !queue.is_empty() {
            // Sort queue alphabetically for deterministic ordering
            queue.sort();
            let current = queue.remove(0);
            processing_order.push(current.clone());

            // For each type that depends on current, decrease its in-degree
            for (type_name, deps) in &dependencies {
                if deps.contains(current) {
                    let Some(degree) = in_degree.get_mut(type_name) else {
                        continue;
                    };
                    *degree = degree.saturating_sub(1);
                    if *degree == 0 && !processing_order.contains(type_name) {
                        queue.push(type_name);
                    }
                }
            }
        }

        // If there's a cycle, fall back to alphabetical order for remaining types
        for type_name in &sorted_type_names {
            if !processing_order.contains(type_name) {
                processing_order.push(type_name.clone());
            }
        }

        // TWO-PASS APPROACH:
        // Pass 1: Calculate CollectionIDs in topological order
        // This ensures CID dependencies are resolved correctly.
        // Also simulates Go's headstore to replicate prefix collision behavior.
        let mut all_collection_ids: RapidHashMap<String, String> = RapidHashMap::new();
        // Version IDs are tracked beside them: they equal the collection ID
        // unless a policy is attached, which reaches the version only.
        let mut all_version_ids: RapidHashMap<String, String> = RapidHashMap::new();
        let mut headstore: RapidHashMap<String, (Cid, u64)> = RapidHashMap::new();
        // The IDs relations commit to: a kept collection's own, else the one above.
        let mut relation_ids: RapidHashMap<String, String> = kept_type_names
            .iter()
            .filter_map(|name| Some((name.clone(), self.kept_collections.id(name)?.clone())))
            .collect();
        processing_order.extend(kept_type_names.iter().cloned());

        for type_name in &processing_order {
            let type_def = self.type_defs.get(type_name).ok_or_else(|| {
                QueryError::internal(format!("unknown type in processing order: {type_name}"))
            })?;
            let collection = self.build_collection(
                type_def,
                &type_names,
                &collection_set,
                &relation_ids, // Pass already-calculated CollectionIDs
                &primary_directives,
                &headstore,
            )?;
            // Store this type's CollectionID for later types to reference
            all_collection_ids.insert(type_name.clone(), collection.collection_id.clone());
            all_version_ids.insert(type_name.clone(), collection.version_id.clone());
            // A kept collection is not created, so it adds no head and keeps its ID.
            if kept_type_names.contains(type_name) {
                continue;
            }
            relation_ids.insert(type_name.clone(), collection.collection_id.clone());

            // Update simulated headstore: store this collection's CID with height=1
            // (Go stores collection definition CIDs at prefix /g/<CollectionName>)
            if let Ok(cid) = collection.collection_id.parse::<Cid>() {
                // Determine height: check if any prefix collision occurred
                let prefix = format!("/g/{}", type_name);
                let max_height: u64 = headstore
                    .iter()
                    .filter(|(k, _)| format!("/g/{}", k).starts_with(&prefix))
                    .map(|(_, (_, h))| *h)
                    .max()
                    .unwrap_or(0);
                let height = max_height + 1;
                headstore.insert(type_name.clone(), (cid, height));
            }
        }
        // Compute CollectionSetIDs for multi-type circular groups
        let mut collection_set_map: RapidHashMap<String, schema::CollectionSetDescription> =
            RapidHashMap::new();
        for group in &collection_set_groups {
            if group.len() < 2 {
                continue;
            }
            let collection_cids: Vec<Cid> = group
                .iter()
                .filter_map(|name| all_collection_ids.get(name))
                .filter_map(|id| id.parse::<Cid>().ok())
                .collect();
            if collection_cids.len() != group.len() {
                continue;
            }
            if let Ok(set_cid) = schema::generate_collection_set_cid(&collection_cids) {
                let set_id = set_cid.to_string();
                for name in group {
                    if let Some(&(relative_id, _)) = collection_set.get(name) {
                        collection_set_map.insert(
                            name.clone(),
                            schema::CollectionSetDescription::new(&set_id, relative_id),
                        );
                    }
                }
            }
        }

        // Pass 2: Rebuild all collections with ALL CollectionIDs known
        // This ensures all relation fields have proper CollectionKind (not NamedKind)
        // for query resolution, even for secondary fields pointing to later types.
        // Return in SDL definition order to match Go's parser behavior (Go's sequential
        // prefix counter assigns IDs in the order types appear in the SDL).
        //
        // IMPORTANT: Use the collection_id/version_id from Pass 1, not the regenerated
        // ones from Pass 2. Pass 1 computes CIDs in topological order with headstore
        // simulation matching Go's behavior. Pass 2 may produce different field CIDs
        // (because Named → Relation resolution changes the field kind), which would
        // change the collection CID incorrectly.
        let mut collections = Vec::new();

        for type_name in &self.definition_order {
            let type_def = self.type_defs.get(type_name).ok_or_else(|| {
                QueryError::internal(format!("unknown type in definition order: {type_name}"))
            })?;
            let mut collection = self.build_collection(
                type_def,
                &type_names,
                &collection_set,
                &relation_ids, // Now has ALL CollectionIDs
                &primary_directives,
                &headstore,
            )?;

            // Override with Pass 1's CID (computed in topological order with headstore)
            if let Some(pass1_id) = all_collection_ids.get(type_name) {
                collection.collection_id = pass1_id.clone();
                collection.version_id = all_version_ids.get(type_name).unwrap_or(pass1_id).clone();
            }

            // Relations to a kept collection name this ID, so checks find it by it.
            if let Some(kept_id) = self.kept_collections.id(type_name) {
                collection.collection_id = kept_id.clone();
            }

            // Assign CollectionSetDescription for multi-type circular groups
            if let Some(set_desc) = collection_set_map.get(type_name) {
                collection.collection_set = Some(set_desc.clone());
            }

            // Interface types are embedded-only (not root-queryable)
            if type_def.is_interface {
                collection.is_embedded_only = true;
            }

            collections.push(collection);
        }

        Ok(collections)
    }

    pub(super) fn build_collection(
        &self,
        type_def: &ParsedTypeDef,
        type_names: &RapidHashSet<String>,
        collection_set: &RapidHashMap<String, (i32, usize)>,
        known_collection_ids: &RapidHashMap<String, String>,
        primary_directives: &PrimaryDirectiveMap,
        headstore: &RapidHashMap<String, (Cid, u64)>,
    ) -> Result<CollectionVersion> {
        // collection_id will be generated after fields are created (like Go)
        let mut fields = Vec::new();
        let mut indexes = Vec::new();
        let mut existing_index_names: Vec<String> = Vec::new();
        let mut index_id_counter = 0u32;

        // Track primary relation FK fields that may need auto-created indexes.
        // The bool indicates whether the FK index must be unique (one-to-one) or not
        // (one-to-many / unidirectional). We defer auto-index creation until after
        // type-level indexes are processed so user-defined covering indexes win.
        let mut auto_fk_indexes: Vec<(String, bool)> = Vec::new();

        // Add implicit _docID field
        // NOTE: Go uses CType::None (0) for _docID, not LwwRegister (1)
        let doc_id_kind = FieldKind::doc_id();
        let doc_id_field_id = generate_field_id("_docID", &doc_id_kind, CType::None, None);
        fields.push(FieldDescription::new(
            &doc_id_field_id,
            "_docID",
            doc_id_kind,
            CType::None,
        ));

        // Process user-defined fields
        for parsed_field in &type_def.fields {
            let kind = self.resolve_field_kind(
                &parsed_field.field_type,
                &parsed_field.name,
                type_names,
                &type_def.name,
                collection_set,
                known_collection_ids,
            )?;

            if parsed_field.directives.function_transform.is_some() {
                if parsed_field.directives.is_primary
                    || parsed_field.directives.relation_name.is_some()
                    || parsed_field.directives.crdt_type.is_some()
                    || parsed_field.directives.default_value.is_some()
                    || !parsed_field.directives.index.is_empty()
                    || !parsed_field.directives.vector_index.is_empty()
                    || parsed_field.directives.encrypted_index
                    || parsed_field.directives.embedding.is_some()
                    || parsed_field.directives.fulltext.is_some()
                    || parsed_field.directives.immutable
                    || parsed_field.directives.policy_relation.is_some()
                    || parsed_field.directives.chunk.is_some()
                {
                    return Err(QueryError::parse(format!(
                        "@function cannot be combined with storage directives. Field: {}.{}",
                        type_def.name, parsed_field.name
                    )));
                }
                if kind.is_relation() {
                    return Err(QueryError::parse(format!(
                        "@function requires a scalar or scalar-array field. Field: {}.{}",
                        type_def.name, parsed_field.name
                    )));
                }
            }

            // Determine if this relation creates an implicit _id field (FK):
            // - Single-object relations (not arrays) get an implicit {field}_id field
            // - But only on the PRIMARY side (the side with @primary OR the default primary)
            let creates_fk_field = kind.is_relation() && !kind.is_array();

            // Check if this is a self-reference relation (field type == current type)
            let is_self_ref_relation =
                kind.is_relation() && parsed_field.field_type.base_type == type_def.name;

            // Determine the actual primary status for this relation field
            // In Go, a field is PRIMARY if:
            // 1. It has explicit @primary directive, OR
            // 2. It's a single-object relation AND the counterpart does NOT have @primary
            // A field is SECONDARY if:
            // 1. It's an array relation, OR
            // 2. The counterpart (target->source) has @primary
            let is_primary = if kind.is_relation() {
                let target_type = &parsed_field.field_type.base_type;
                let source_type = &type_def.name;

                // Check if this field has @primary directive
                let has_primary_directive = parsed_field.directives.is_primary;

                // Check if counterpart has @primary directive
                let relation_name = self.relation_name_for_field(&type_def.name, parsed_field);
                let counterpart_has_primary = primary_directives
                    .get(&(target_type.clone(), source_type.clone(), relation_name))
                    .copied()
                    .unwrap_or(false);

                if kind.is_array() {
                    // Arrays are always secondary
                    false
                } else if has_primary_directive {
                    // Explicit @primary makes this primary
                    true
                } else if counterpart_has_primary {
                    // Counterpart has @primary, so this is secondary
                    false
                } else {
                    // Neither has @primary - single-object defaults to primary
                    true
                }
            } else {
                // Non-relation fields: use explicit @primary directive
                parsed_field.directives.is_primary
            };

            // Determine CRDT type: directive overrides > relation defaults > LwwRegister
            // Go uses NONE_CRDT (Typ=0) for ALL relation object fields, not just single-object
            let crdt_type = if let Some(ct) = parsed_field.directives.crdt_type {
                ct
            } else if kind.is_relation() {
                // All relation object fields use NONE_CRDT in Go
                CType::None
            } else {
                CType::LwwRegister
            };

            // A `Blob` records how its content is cut, whether or not the SDL
            // said so: the defaults are written in, so a later change of them
            // leaves this field alone. They are part of the field's identity.
            let pieces = schema::is_blob_field(&kind).then(|| {
                parsed_field
                    .directives
                    .pieces
                    .clone()
                    .unwrap_or_else(super::pieces::default_piece_settings)
            });

            // Generate field ID using actual kind and CRDT type.
            // Go assigns empty FieldID to:
            // - Secondary (non-primary) relation object fields
            // - Self-referencing relation object fields with empty RelativeID
            //   (Go's Delta() skips them because strconv.Atoi("") fails)
            //
            // A list of an embedded type (an `interface`) is the exception: no
            // field on the other side can carry it, so it has a field ID and a
            // block of its own, which says it holds a list
            // (`defra.view.sync.view_only.list_fields`).
            let embeds_a_list = kind.is_relation()
                && kind.is_array()
                && self
                    .type_defs
                    .get(&parsed_field.field_type.base_type)
                    .is_some_and(|target| target.is_interface);
            // A function field's ID covers its transform link: a peer derives
            // the same ID from the field's block, so a later patch of the
            // transform keeps its identity on both sides.
            let field_id =
                if is_self_ref_relation || (kind.is_relation() && !is_primary && !embeds_a_list) {
                    String::new()
                } else if let Some(ref transform) = parsed_field.directives.function_transform {
                    generate_function_field_id(
                        &parsed_field.name,
                        &kind,
                        crdt_type,
                        pieces.as_ref(),
                        transform,
                    )
                } else {
                    generate_field_id(&parsed_field.name, &kind, crdt_type, pieces.as_ref())
                };

            let mut field =
                FieldDescription::new(&field_id, &parsed_field.name, kind.clone(), crdt_type);
            if let Some(settings) = pieces {
                field = field.with_pieces(settings);
            }
            if let Some(ref transform) = parsed_field.directives.function_transform {
                field = field.with_function(transform);
            }

            // Set is_primary based on our earlier computation
            if is_primary {
                field = field.as_primary();
            }
            if let Some(ref default_value) = parsed_field.directives.default_value {
                field = field.with_default(default_value.clone());
            }
            if let Some(size) = parsed_field.directives.size_constraint {
                field = field.with_size(size);
            }
            // A single-object relation's `@immutable` and `@policy(relation:)`
            // apply to the document ID it stores, so they go to its `_xID`
            // field below. Anywhere else, `@immutable` stays on the field and
            // field validation decides whether it may be there.
            let single_relation = creates_fk_field;
            if parsed_field.directives.immutable && !single_relation {
                field = field.as_immutable();
            }
            if parsed_field.directives.policy_relation.is_some() && !single_relation {
                return Err(QueryError::parse(format!(
                    "@policy(relation:) requires a single-object relation field. Field: {}.{}",
                    type_def.name, parsed_field.name
                )));
            }

            // Set relation name - use explicit @relation(name:) if provided, otherwise auto-generate
            if kind.is_relation() {
                let relation_name = parsed_field
                    .directives
                    .relation_name
                    .clone()
                    .unwrap_or_else(|| {
                        // Go uses lexicographic sort of type names for auto-generated relation names
                        generate_relation_name(
                            &type_def.name,
                            &parsed_field.name,
                            &parsed_field.field_type.base_type,
                        )
                    });
                field = field.with_relation_name(relation_name.clone());

                // For single-object relations (not arrays), Go automatically creates an
                // implicit _{field}ID field to store the foreign key.
                // The FK field has the SAME is_primary status as the main relation field:
                // - If main field is PRIMARY, FK field is also PRIMARY (non-empty FieldID)
                // - If main field is SECONDARY, FK field is also SECONDARY (empty FieldID)
                if creates_fk_field {
                    let id_field_name = format!("_{}ID", parsed_field.name);
                    let id_field_kind = FieldKind::doc_id();
                    let id_field_crdt = CType::LwwRegister;

                    // FK field gets a FieldID only if primary.
                    // Go's Delta() skips secondary fields: RelationName.HasValue() && !IsPrimary.
                    // This applies to both self-ref and cross-type secondary FK fields.
                    let id_field_id = if is_primary {
                        generate_field_id(&id_field_name, &id_field_kind, id_field_crdt, None)
                    } else {
                        String::new()
                    };
                    // FK field has same is_primary status as relation object field
                    let mut id_field = FieldDescription::new(
                        &id_field_id,
                        &id_field_name,
                        id_field_kind,
                        id_field_crdt,
                    )
                    .with_relation_name(relation_name.clone());
                    id_field.immutable = parsed_field.directives.immutable;
                    id_field.policy_relation = parsed_field.directives.policy_relation.clone();
                    if is_primary {
                        id_field = id_field.as_primary();

                        // Match finalize_relations(): find the counterpart relation by
                        // relation name, excluding this field for self-references.
                        let counterpart_field = self
                            .type_defs
                            .get(&parsed_field.field_type.base_type)
                            .and_then(|target_def| {
                                target_def.fields.iter().find(|candidate| {
                                    let candidate_relation_name =
                                        candidate.directives.relation_name.clone().unwrap_or_else(
                                            || {
                                                generate_relation_name(
                                                    &target_def.name,
                                                    &candidate.name,
                                                    &candidate.field_type.base_type,
                                                )
                                            },
                                        );

                                    candidate_relation_name == relation_name
                                        && !(target_def.name == type_def.name
                                            && candidate.name == parsed_field.name)
                                })
                            });
                        let is_one_to_one = match counterpart_field {
                            Some(counterpart) => !counterpart.field_type.is_list,
                            None => self
                                .stored_counterpart(
                                    &type_def.name,
                                    &parsed_field.field_type.base_type,
                                    &relation_name,
                                )
                                .is_some_and(|counterpart| !counterpart.is_array),
                        };

                        // Track primary one-to-one FK fields for potential auto-index creation.
                        // Go does not auto-create one-to-many FK indexes; those require
                        // an explicit @index on the relation field.
                        // We defer coverage checks until all user-defined indexes exist.
                        if is_one_to_one {
                            auto_fk_indexes.push((id_field_name.clone(), true));
                        }
                    }
                    fields.push(id_field);
                }
            }

            // Handle field-level @index directives, of which a field may carry
            // several.
            for idx_config in &parsed_field.directives.index {
                // Build fields list based on includes
                // For relation fields (non-array), Go DefraDB stores indexes on the FK field
                // (_fieldID) rather than the relation field name.
                let target = &parsed_field.field_type.base_type;
                let is_relation_field = !parsed_field.field_type.is_list
                    && (self.type_defs.contains_key(target)
                        || self.known_collections.contains_key(target));

                let primary_field_name = if is_relation_field {
                    // Use FK field name for relation fields (e.g., "address" -> "_addressID")
                    format!("_{}ID", parsed_field.name)
                } else {
                    parsed_field.name.clone()
                };
                let primary_descending = matches!(idx_config.direction, IndexDirection::Desc);

                let index_fields: Vec<IndexedFieldDescription> = if idx_config
                    .includes
                    .iter()
                    .any(|(name, _)| name == &parsed_field.name || name == &primary_field_name)
                {
                    // includes explicitly contains the primary field - use includes order
                    // Transform relation field names to FK field names
                    idx_config
                        .includes
                        .iter()
                        .map(|(name, descending)| {
                            let final_name = if *name == parsed_field.name && is_relation_field {
                                format!("_{}ID", parsed_field.name)
                            } else {
                                name.clone()
                            };
                            IndexedFieldDescription {
                                name: final_name,
                                descending: *descending,
                            }
                        })
                        .collect()
                } else if idx_config.includes.is_empty() {
                    // No includes - just the primary field
                    vec![IndexedFieldDescription {
                        name: primary_field_name.clone(),
                        descending: primary_descending,
                    }]
                } else {
                    // includes doesn't contain primary field - prepend it
                    let mut fields = vec![IndexedFieldDescription {
                        name: primary_field_name.clone(),
                        descending: primary_descending,
                    }];
                    for (name, descending) in &idx_config.includes {
                        fields.push(IndexedFieldDescription {
                            name: name.clone(),
                            descending: *descending,
                        });
                    }
                    fields
                };

                // Generate index name based on first field
                let first_field_name = index_fields
                    .first()
                    .map(|f| f.name.as_str())
                    .unwrap_or(&primary_field_name);
                let idx_name = idx_config.name.clone().unwrap_or_else(|| {
                    generate_index_name(&type_def.name, first_field_name, &existing_index_names)
                });
                existing_index_names.push(idx_name.clone());

                index_id_counter += 1;
                indexes.push(IndexDescription {
                    name: idx_name,
                    id: index_id_counter,
                    fields: index_fields,
                    unique: idx_config.unique,
                    kind: None,
                    auto_generated: false,
                });
            }

            fields.push(field);
        }

        // Handle type-level @index directives (composite indexes)
        // Build a set of valid field names for validation.
        // Use the `fields` vector (not type_def.fields) because it includes auto-generated
        // FK fields like `_addressID` that may be referenced in type-level indexes.
        let valid_field_names: RapidHashSet<_> = fields.iter().map(|f| f.name.as_str()).collect();

        for composite_idx in &type_def.directives.indexes {
            // Validate that all referenced fields exist
            for (field_ref, _) in &composite_idx.fields {
                if !valid_field_names.contains(field_ref.as_str()) {
                    return Err(QueryError::parse(format!(
                        "@index on type {} references unknown field '{}'",
                        type_def.name, field_ref
                    )));
                }
            }

            let idx_name = composite_idx.name.clone().unwrap_or_else(|| {
                let first_field = composite_idx
                    .fields
                    .first()
                    .map(|(n, _)| n.as_str())
                    .unwrap_or("unknown");
                generate_index_name(&type_def.name, first_field, &existing_index_names)
            });
            existing_index_names.push(idx_name.clone());

            let indexed_fields: Vec<IndexedFieldDescription> = composite_idx
                .fields
                .iter()
                .map(|(name, descending)| IndexedFieldDescription {
                    name: name.clone(),
                    descending: *descending,
                })
                .collect();

            index_id_counter += 1;
            indexes.push(IndexDescription {
                name: idx_name,
                id: index_id_counter,
                fields: indexed_fields,
                unique: composite_idx.unique,
                kind: None,
                auto_generated: false,
            });
        }

        // A function field stores nothing, so an index naming it, as a field
        // of a type-level index or in a field-level index's `includes`, would
        // answer every filter from an empty value.
        for index in &indexes {
            if let Some(indexed) = index.fields.iter().find(|indexed| {
                fields
                    .iter()
                    .any(|field| field.name == indexed.name && field.function.is_some())
            }) {
                return Err(QueryError::parse(format!(
                    "@function cannot be combined with storage directives. Field: {}.{}",
                    type_def.name, indexed.name
                )));
            }
        }

        // Create auto-indexes for primary FK fields that aren't covered by user indexes.
        // We deferred this until after type-level indexes so we can check coverage.
        // Go's behavior: if user defines ANY index with FK field as first field,
        // that determines uniqueness and suppresses auto-creation.
        // Sort alphabetically to match Go's deterministic index ID assignment.
        auto_fk_indexes.sort_by(|a, b| a.0.cmp(&b.0));
        auto_fk_indexes.dedup_by(|a, b| a.0 == b.0);
        for (fk_field_name, requires_unique) in &auto_fk_indexes {
            // Check if any existing index has this FK field as its first field
            let covering_index = indexes.iter().find(|idx| {
                idx.fields
                    .first()
                    .map(|f| f.name == *fk_field_name)
                    .unwrap_or(false)
            });

            if let Some(existing_index) = covering_index {
                if *requires_unique && !existing_index.unique {
                    return Err(QueryError::parse(
                        "one-to-one relation must have a unique index",
                    ));
                }
                continue;
            }

            // No user index - create auto FK index with the required uniqueness.
            let idx_name =
                generate_index_name(&type_def.name, fk_field_name, &existing_index_names);
            existing_index_names.push(idx_name.clone());
            index_id_counter += 1;
            indexes.push(IndexDescription {
                name: idx_name,
                id: index_id_counter,
                fields: vec![IndexedFieldDescription {
                    name: fk_field_name.clone(),
                    descending: false,
                }],
                unique: *requires_unique,
                kind: None,
                auto_generated: true,
            });
        }

        // INTEROP CRITICAL: Sort fields alphabetically after _docID (like Go does).
        //
        // Go's collection.go sorts fields so _docID stays at position 0,
        // and remaining fields are sorted alphabetically by name.
        //
        // Field order affects collection CID generation because:
        // 1. Each field gets a priority based on its position (1, 2, 3, ...)
        // 2. Priority is encoded in the field's CRDT delta payload
        // 3. Different priorities = different field CIDs = different collection CID
        //
        // Without this sort, schemas like "type Users { name: String, age: Int }"
        // would have fields [_docID, name, age] in Rust but [_docID, age, name] in Go,
        // causing CID mismatches and P2P topic subscription failures.
        if fields.len() > 1 {
            fields[1..].sort_by(|a, b| a.name.cmp(&b.name));
        }

        // Generate collection ID from type name and fields (like Go, includes field CIDs as links)
        // The headstore simulates Go's prefix collision behavior for deterministic CIDs
        let commitments = schema::Commitments {
            governance_root: type_def.directives.governance_root.as_deref(),
            is_branchable: type_def.directives.is_branchable,
            is_dagless: type_def.directives.is_dagless,
            // The collection ID never carries the policy: see below.
            policy_cid: None,
            chunked_fields: &type_def.directives.chunked_fields,
            chunk_of: type_def.directives.chunk_of.as_ref(),
            embedding_generation: None,
            vector_embeddings: &[],
            indexes: &[],
        };
        let collection_id = generate_collection_id(&type_def.name, &fields, headstore, commitments);

        // Version ID equals collection ID for new schemas (Go behavior), unless
        // a governed collection has a policy attached: that reaches the version
        // and not the collection, so attaching or amending one mints a new
        // version of the same collection rather than a different collection.
        // An ungoverned collection commits to no policy at all, and keeps the
        // version ID it has today.
        let policy = type_def.directives.policy.as_ref().map(|policy_config| {
            schema::PolicyDescription::new(&policy_config.id, &policy_config.resource)
        });
        let policy_commitment = commitments
            .is_governed()
            .then(|| schema::policy_commitment(policy.as_ref()))
            .flatten();
        let version_id = match policy_commitment {
            None => collection_id.clone(),
            Some(policy_cid) => generate_collection_id(
                &type_def.name,
                &fields,
                headstore,
                schema::Commitments {
                    policy_cid: Some(policy_cid),
                    ..commitments
                },
            ),
        };

        // Build encrypted indexes from @encryptedIndex directives
        let encrypted_indexes: Vec<schema::EncryptedIndexDescription> = type_def
            .fields
            .iter()
            .filter(|f| f.directives.encrypted_index)
            .map(|f| schema::EncryptedIndexDescription::new(&f.name))
            .collect();

        // Build vector indexes from `@index(vector: {...})` directives.
        //
        // These join `indexes` as a kind rather than becoming a parallel list
        // the way full-text did. That is what #1326 asks for, and it is what
        // the Go implementation does: the kind lives on the index description,
        // so a collection definition carries one list whichever runtime wrote
        // it.
        for field in &type_def.fields {
            for config in &field.directives.vector_index {
                let name = config.name.clone().unwrap_or_else(|| {
                    generate_index_name(&type_def.name, &field.name, &existing_index_names)
                });
                existing_index_names.push(name.clone());
                index_id_counter += 1;

                // The algorithm is chosen by which block is set, which is also
                // what the wire envelope does. `alg:` names one directly, for the
                // default configuration; giving both is fine as long as they agree,
                // and a disagreement is refused rather than resolved by precedence.
                let mut algorithm: Option<schema::VectorAlgorithm> = None;
                for (present, selected) in [
                    (config.flat.is_some(), schema::VectorAlgorithm::Flat),
                    (config.hnsw.is_some(), schema::VectorAlgorithm::Hnsw),
                    (config.ivfpq.is_some(), schema::VectorAlgorithm::IvfPq),
                    (config.ivfflat.is_some(), schema::VectorAlgorithm::IvfFlat),
                    (config.ssg.is_some(), schema::VectorAlgorithm::Ssg),
                    (config.diskann.is_some(), schema::VectorAlgorithm::DiskAnn),
                ] {
                    if !present {
                        continue;
                    }
                    if let Some(existing) = algorithm.filter(|existing| *existing != selected) {
                        return Err(QueryError::parse(format!(
                            "@index vector configures both {} and {}",
                            existing.as_str(),
                            selected.as_str()
                        )));
                    }
                    algorithm = Some(selected);
                }
                if let Some(named) = config.algorithm.as_deref() {
                    let named = schema::VectorAlgorithm::from_sdl_name(named).ok_or_else(|| {
                        QueryError::parse(format!("@index vector has no algorithm named '{named}'"))
                    })?;
                    if let Some(existing) = algorithm.filter(|existing| *existing != named) {
                        return Err(QueryError::parse(format!(
                            "@index vector alg is {} but the {} block is configured",
                            named.as_str(),
                            existing.as_str()
                        )));
                    }
                    algorithm = Some(named);
                }
                let algorithm = algorithm.unwrap_or_default();

                // The metric belongs to the algorithm, so it is read from that
                // algorithm's own block and nowhere else.
                let hnsw = config.hnsw.clone().unwrap_or_default();
                let named_metric = match algorithm {
                    schema::VectorAlgorithm::Flat => {
                        config.flat.as_ref().and_then(|f| f.metric.clone())
                    }
                    schema::VectorAlgorithm::Hnsw => hnsw.metric.clone(),
                    schema::VectorAlgorithm::IvfPq => {
                        config.ivfpq.as_ref().and_then(|b| b.metric.clone())
                    }
                    schema::VectorAlgorithm::IvfFlat => {
                        config.ivfflat.as_ref().and_then(|b| b.metric.clone())
                    }
                    schema::VectorAlgorithm::Ssg => {
                        config.ssg.as_ref().and_then(|b| b.metric.clone())
                    }
                    schema::VectorAlgorithm::DiskAnn => {
                        config.diskann.as_ref().and_then(|b| b.metric.clone())
                    }
                };
                let metric = match named_metric.as_deref() {
                    None => schema::DistanceMetric::default(),
                    Some(name) => schema::DistanceMetric::from_sdl_name(name).ok_or_else(|| {
                        QueryError::parse(format!("@index vector has no metric named '{name}'"))
                    })?,
                };

                let defaults = schema::HnswParams::default();

                indexes.push(
                    IndexDescription {
                        name,
                        id: index_id_counter,
                        fields: vec![IndexedFieldDescription {
                            name: field.name.clone(),
                            descending: false,
                        }],
                        unique: false,
                        kind: None,
                        auto_generated: false,
                    }
                    .as_vector(schema::VectorIndexDescription {
                        algorithm,
                        metric,
                        // Absent leaves this zero, which definition validation
                        // rejects. Go stopped inferring it from an `@embedding` in
                        // sourcenetwork/defradb#5188.
                        dimensions: config.dimensions.unwrap_or(0),
                        hnsw: match algorithm {
                            schema::VectorAlgorithm::Hnsw => Some(schema::HnswParams {
                                m: hnsw.m.unwrap_or(defaults.m),
                                ef_construction: hnsw
                                    .ef_construction
                                    .unwrap_or(defaults.ef_construction),
                                ef_search: hnsw.ef_search.unwrap_or(defaults.ef_search),
                            }),
                            schema::VectorAlgorithm::Flat
                            | schema::VectorAlgorithm::IvfPq
                            | schema::VectorAlgorithm::IvfFlat
                            | schema::VectorAlgorithm::Ssg
                            | schema::VectorAlgorithm::DiskAnn => None,
                        },
                        ivfpq: match algorithm {
                            schema::VectorAlgorithm::IvfPq => {
                                let ivfpq = config.ivfpq.clone().unwrap_or_default();
                                let defaults = schema::IvfPqParams::default();
                                Some(schema::IvfPqParams {
                                    nlist: ivfpq.nlist.unwrap_or(defaults.nlist),
                                    nprobe: ivfpq.nprobe.unwrap_or(defaults.nprobe),
                                    m: ivfpq.m.unwrap_or(defaults.m),
                                    sample_bytes: ivfpq
                                        .sample_bytes
                                        .map_or(defaults.sample_bytes, u64::from),
                                    rerank: ivfpq.rerank.unwrap_or(defaults.rerank),
                                })
                            }
                            _ => None,
                        },
                        ivfflat: match algorithm {
                            schema::VectorAlgorithm::IvfFlat => {
                                let ivfflat = config.ivfflat.clone().unwrap_or_default();
                                let defaults = schema::IvfFlatParams::default();
                                Some(schema::IvfFlatParams {
                                    nlist: ivfflat.nlist.unwrap_or(defaults.nlist),
                                    nprobe: ivfflat.nprobe.unwrap_or(defaults.nprobe),
                                    sample_bytes: ivfflat
                                        .sample_bytes
                                        .map_or(defaults.sample_bytes, u64::from),
                                })
                            }
                            _ => None,
                        },
                        ssg: match algorithm {
                            schema::VectorAlgorithm::Ssg => {
                                let ssg = config.ssg.clone().unwrap_or_default();
                                let defaults = schema::SsgParams::default();
                                Some(schema::SsgParams {
                                    r: ssg.r.unwrap_or(defaults.r),
                                    angle: ssg.angle.unwrap_or(defaults.angle),
                                    pool: ssg.pool.unwrap_or(defaults.pool),
                                })
                            }
                            _ => None,
                        },
                        diskann: match algorithm {
                            schema::VectorAlgorithm::DiskAnn => {
                                let diskann = config.diskann.clone().unwrap_or_default();
                                let defaults = schema::DiskAnnParams::default();
                                Some(schema::DiskAnnParams {
                                    r: diskann.r.unwrap_or(defaults.r),
                                    l_build: diskann.l_build.unwrap_or(defaults.l_build),
                                    l_search: diskann.l_search.unwrap_or(defaults.l_search),
                                    alpha_percent: diskann
                                        .alpha_percent
                                        .unwrap_or(defaults.alpha_percent),
                                    m: diskann.m.unwrap_or(defaults.m),
                                    sample_bytes: diskann
                                        .sample_bytes
                                        .map_or(defaults.sample_bytes, u64::from),
                                    resident_codes: diskann
                                        .resident_codes
                                        .unwrap_or(defaults.resident_codes),
                                    codes_only: diskann.codes_only.unwrap_or(defaults.codes_only),
                                })
                            }
                            _ => None,
                        },
                        maintenance: config.maintenance.unwrap_or_default(),
                        deferred: config.deferred,
                    }),
                );
            }
        }

        // Build full-text indexes from @fulltext directives
        let fulltext_indexes: Vec<schema::FullTextIndexDescription> = type_def
            .fields
            .iter()
            .filter_map(|f| {
                f.directives.fulltext.as_ref().map(|ft| {
                    let mut desc = schema::FullTextIndexDescription::new(&f.name);
                    if let Some(ref lang) = ft.language {
                        desc.language = lang.clone();
                    }
                    if let Some(k1) = ft.k1 {
                        desc.k1 = k1;
                    }
                    if let Some(b) = ft.b {
                        desc.b = b;
                    }
                    desc
                })
            })
            .collect();

        // Build vector embeddings from @embedding directives
        let vector_embeddings: Vec<VectorEmbeddingDescription> = type_def
            .fields
            .iter()
            .filter_map(|f| {
                f.directives.embedding.as_ref().map(|emb| {
                    VectorEmbeddingDescription::new(&f.name, &emb.model, &emb.provider)
                        .with_fields(emb.fields.clone())
                        .with_url(&emb.url)
                        .with_template(&emb.template)
                        .with_optional_max_tokens(emb.max_tokens)
                })
            })
            .collect();

        let mut collection =
            CollectionVersion::new(&type_def.name, &version_id, &collection_id, fields);
        collection.indexes = indexes;
        collection.encrypted_indexes = encrypted_indexes;
        collection.fulltext_indexes = fulltext_indexes;
        collection.vector_embeddings = vector_embeddings;
        collection.view_storage = type_def.directives.view_settings.storage;
        collection.view_head_merge = type_def.directives.view_settings.head_merge;
        collection.view_source_retention = type_def.directives.view_settings.source_retention;
        collection.downsample_interval = type_def.directives.downsample_interval.clone();
        collection.downsample_time_field = type_def.directives.downsample_time_field.clone();
        collection.downsample_retention = type_def.directives.downsample_retention.clone();
        collection.retention_max_depth = type_def.directives.retention_max_depth;
        collection.is_dagless = type_def.directives.is_dagless;
        collection.is_branchable = type_def.directives.is_branchable;
        collection
            .governance_root
            .clone_from(&type_def.directives.governance_root);
        collection.policy = policy;
        collection
            .chunked_fields
            .clone_from(&type_def.directives.chunked_fields);
        // Sorted like the identity, so a synced copy compares equal.
        collection
            .chunked_fields
            .sort_by(|a, b| a.field_name.cmp(&b.field_name));
        collection
            .chunk_of
            .clone_from(&type_def.directives.chunk_of);

        Ok(collection)
    }
}
