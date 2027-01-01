------------------------ MODULE PieceSettingsSync ------------------------
\* The story, in plain words.
\*
\* Who acts: a node that learns one collection, version by version. Each version
\* arrives as a block that states, for every `Blob` field it has, the sizes that
\* field's content is cut at. Version 1 is the collection's first version;
\* versions 2..N are patches, each built on the version just before it. A block
\* may come from a schema author or from a peer, and any peer can forge one.
\*
\* What can happen: a block states, for each of the collection's two fields,
\* the kind it gives the field — a `Blob`, whose content is cut, or a `String` —
\* and either no field at all ("none"), a field with no sizes ("unset"), or a
\* field with sizes: the ones the collection's first version uses ("Good"),
\* other sizes still inside the rules ("Sizes"), a cutter version this node
\* does not have ("Cutter"), or a minimum below the floor ("TooSmall"). A
\* `String` field never states sizes, since no schema could declare `@pieces`
\* on one. A block may also rename the first field ("voice" instead of
\* "audio"). Renaming a field leaves its ID alone, so a node that goes by ID
\* still knows it is the same field; a node that goes by name has lost it. With
\* Seed, the first version is already stored, as an older node left it: a
\* `Blob` field whose sizes were never written ("unset"), which no SDL can
\* declare.
\*
\* What must never happen: a stored version whose field states sizes no schema
\* could declare, or states a `Blob` with no sizes at all, or states `@pieces`
\* sizes on a field that is not a `Blob`; nor a stored patch whose field keeps
\* its ID while its sizes change — the pieces already stored were cut with the
\* old sizes. Nor may a patch hide such a change behind a rename or behind a
\* change of kind, and nor may the one `Blob` an older node left without sizes
\* hold up a patch to anything else.
\*
\* Rust anchors:
\* * `crates/database/db/src/merge/merge_handler/definition_pieces.rs`
\*   `piece_settings_error`, called from
\*   `crates/database/db/src/merge/merge_handler/definition.rs`
\*   `process_collection_definition_delta_merge`: a first version follows
\*   `schema::collection_piece_settings_errors` (FirstRules); a patch follows
\*   the same rules, which is what holds a `Blob` the patch adds (PatchRules);
\*   and a patch must keep its previous version's sizes,
\*   `schema::ensure_piece_settings_kept` (MergeGuard).
\*   `reject_piece_settings` quarantines a block either check refuses.
\* * `crates/foundation/schema/src/pieces_rules.rs` `piece_settings_errors`
\*   answers whether sizes and cutter follow the rules (Valid here);
\*   `collection_piece_settings_errors` reads a whole version that way;
\*   `ensure_piece_settings_kept` and `piece_fields_to_check` match fields by
\*   one rule: two fields are the same when both carry the same non-empty ID,
\*   and by name only when neither carries an ID; `ensure_piece_settings_kept`
\*   compares a stored field with the next field it matches (IdentityCheck).
\* * `crates/foundation/schema/src/definition_validation/pieces_validators.rs`
\*   `validate_pieces` runs the rules over the fields a patched collection adds or
\*   changes, which is the local path's PatchRules, and
\*   `validate_pieces_not_modified` runs the version rule on it, which is the
\*   local path's MergeGuard. `schema::piece_fields_to_check` picks those fields:
\*   a field the superseded version does not hold, one whose settings changed,
\*   and one whose kind changed — a `String` turned `Blob` gains the rules, and
\*   a `Blob` turned `String` loses the right to carry sizes. A field it already
\*   holds with the same settings and the same kind it leaves alone, so a
\*   `Blob` an older node stored with no settings holds up nothing. A next
\*   field with no ID is looked up by name, and only against a stored field
\*   with no ID too: a field whose ID the superseded version does not hold is
\*   new, so it takes a slot that version leaves "none" and is held to the
\*   rules even when it carries a name that version holds.
\* A `String` field here never states sizes, so the "sizes on a field that is not
\* a `Blob`" half of the rules is still vacuous: it is pinned by
\* `proofs/lean/BlobPieceRules.lean` `settings_off_a_blob_refused` and by
\* `crates/foundation/schema/tests/pieces_tests.rs`. What this model adds about
\* kinds is the change of one: a `String` turned `Blob` with its settings left
\* as they were must not slip past as an untouched field.
\*
\* Correspondence note: both `piece_fields_to_check` and
\* `ensure_piece_settings_kept` follow one rule: two fields are the same when
\* both carry the same non-empty ID, and by name only when neither carries an
\* ID. A stored field with an ID is never matched by name, so a field with a
\* fresh ID, or with no ID, under a stored field's name is new and may state
\* its own sizes. The model's slots all carry IDs, so its lookups are by ID
\* (IdentityCheck); the name lookup the code keeps applies only between two
\* fields that state no ID, a shape no version here has.
EXTENDS Naturals

\* N: how many versions the collection has; the highest is a patch.
\* FirstRules, PatchRules: whether the size and cutter rules are checked on the
\* first version and on the fields a patch adds or changes, TRUE in GREEN.
\* MergeGuard: whether a patch must keep the sizes of the version it patches,
\* TRUE in GREEN.
\* IdentityCheck: whether that comparison finds a field by its ID rather than by
\* its name, TRUE in GREEN.
\* KindCheck: whether a patch holds a field whose kind it changes, TRUE in GREEN.
\* Seed: whether a node may start with the first version already stored, as an
\* older node left it — a `Blob` field with no sizes, a shape no SDL declares —
\* TRUE in GREEN, so the fields a patch leaves alone decide something.
CONSTANTS N, FirstRules, PatchRules, MergeGuard, IdentityCheck, KindCheck, Seed

\* The versions a node can learn: 1 is the first, the rest are patches.
Versions == 1..N

\* The collection's fields, one slot per field ID, so slot `i` in one version is
\* the same field as slot `i` in another.
Fields == 1..2

\* The kinds a field can be given: a `Blob`, whose content is cut, or a
\* `String`, which carries no sizes.
Kinds == {"Blob", "String"}

\* The sizes a block can state for a field: "none" is no field at all, "unset"
\* a field with no sizes of its own, and the rest are sizes.
Settings == {"none", "unset", "Good", "Sizes", "Cutter", "TooSmall"}

\* What a schema could declare: the collection's own sizes, or other sizes that
\* still meet the floor and the ceiling and come in order. A cutter this node
\* does not have, a minimum under the floor, and a `Blob` with no sizes all fall
\* outside.
Valid(s) == s \in {"Good", "Sizes"}

\* A field is fine when the version states none, or states sizes a schema could
\* declare. This is `collection_piece_settings_errors` answering nothing for it.
FieldOK(s) == s = "none" \/ Valid(s)

\* A field is fine when its kind and its sizes agree: a `Blob` follows
\* `FieldOK`, a `String` states no field at all or a field with no sizes. This
\* is `field_piece_settings_errors` answering nothing for it.
KindOK(k, s) == IF k = "Blob" THEN FieldOK(s) ELSE s \in {"none", "unset"}

\* The names a block can give the first field: the name it has in version 1, or
\* a new one.
FirstNames == {"audio", "voice"}
\* The name a block always gives the second field, so a rename of the first one
\* never lands on the second one's name.
SecondName == "video"
\* Every name a block may give a field.
Names == FirstNames \cup {SecondName}

\* said: the sizes each version's block states for each field.
\* kind: the kind each version's block gives each field.
\* named: the name each version's block gives each field.
\* stored: the versions this node took.
\* rejected: the versions this node refused.
VARIABLES said, kind, named, stored, rejected

\* All five variables together, for stuttering steps.
vars == <<said, kind, named, stored, rejected>>

\* A whole version is fine when both of its fields are.
VersionOK(v) == \A i \in Fields : KindOK(kind[v][i], said[v][i])

\* Whether version `v` is the one an older node left: with Seed, the first
\* version's first field is a `Blob` with no sizes, a shape no SDL can declare.
\* `schema::piece_fields_to_check` leaves a field it already holds alone, so the
\* rules do not hold this one, and it holds up nothing else.
Seeded(v) ==
    Seed /\ v = 1 /\ kind[1][1] = "Blob" /\ said[1][1] = "unset"

\* A patch is fine when every field it adds or changes follows the rules. A
\* field it restates with the sizes and the kind the version before it states
\* keeps them, so the patch leaves it alone: this is
\* `schema::piece_fields_to_check`. The RED for KindCheck drops the kind half,
\* so a patch that turns a `String` into a `Blob` while its sizes stay as they
\* were slips past as an untouched field. The skip branch now decides something:
\* with Seed, a patch that leaves the older node's `Blob` alone must be taken,
\* and a `PatchOK` holding every field to the rules would refuse it and break
\* RefusedOnlyWhenBroken.
PatchOK(v) ==
    \A i \in Fields :
        (said[v][i] = said[v - 1][i] /\ (~KindCheck \/ kind[v][i] = kind[v - 1][i]))
            \/ KindOK(kind[v][i], said[v][i])

\* The first field of version `v` that states a size and carries the name the
\* version before it gives the field in slot `i`, or 0 when `v` states no such
\* field. The hole a rename opens: the field is still there under its ID, but
\* its old name finds nothing.
ByName(v, i) ==
    LET wanted == named[v - 1][i]
    IN IF \E j \in Fields : named[v][j] = wanted /\ said[v][j] # "none"
          THEN CHOOSE j \in Fields :
                   named[v][j] = wanted /\ said[v][j] # "none"
          ELSE 0

\* The slot version `v`'s rule compares with slot `i` of the version before it:
\* the same slot, since a field keeps its ID, or the name lookup when
\* IdentityCheck is off. 0 means version `v` states no such field.
Lookup(v, i) ==
    IF IdentityCheck
        THEN IF said[v][i] = "none" THEN 0 ELSE i
        ELSE ByName(v, i)

\* Whether patch `v` states every field the version before it states with the
\* sizes that version stated. This is `ensure_piece_settings_kept(previous, v)`
\* answering `Ok`.
KeepsPrevious(v) ==
    \A i \in Fields :
        said[v - 1][i] # "none" =>
            \/ Lookup(v, i) = 0
            \/ said[v][Lookup(v, i)] = said[v - 1][i]

\* Nothing is stored and nothing is refused yet, unless this node starts with
\* the first version an older node left.
Init ==
    \* A block may state any kind and any sizes for the first field.
    /\ kind \in [Versions -> [Fields -> Kinds]]
    /\ said \in [Versions -> [Fields -> Settings]]
    \* The second field is always a `Blob` and only takes sizes a schema could
    \* declare, so every forged case this model needs is one the first field can
    \* state.
    /\ \A v \in Versions :
           /\ kind[v][2] = "Blob"
           /\ said[v][2] \in {"none", "Good"}
           \* A `String` field states no sizes: no schema declares `@pieces` on one.
           /\ kind[v][1] = "String" => said[v][1] \in {"none", "unset"}
    \* A block may rename the first field; the second keeps its name.
    /\ named \in [Versions -> [Fields -> Names]]
    /\ \A v \in Versions : named[v][1] \in FirstNames /\ named[v][2] = SecondName
    \* Either the node starts empty, or, with Seed, it holds the first version an
    \* older node stored: a `Blob` field with no sizes, which no SDL declares.
    /\ \/ /\ stored = {}
          /\ rejected = {}
       \/ /\ Seed
          /\ kind[1][1] = "Blob"
          /\ said[1][1] = "unset"
          /\ stored = {1}
          /\ rejected = {}

\* The first version arrives. With FirstRules, a block whose fields break the
\* rules is refused; otherwise it is stored as it came.
MergeFirst ==
    \* It has not been handled yet.
    /\ 1 \notin stored /\ 1 \notin rejected
    \* The check the SDL also runs. The RED for FirstRules skips it.
    /\ IF FirstRules /\ ~VersionOK(1)
          \* Refused: quarantined, nothing stored.
          THEN /\ rejected' = rejected \cup {1}
               /\ UNCHANGED stored
          \* Accepted: the record holds the block's fields.
          ELSE /\ stored' = stored \cup {1}
               /\ UNCHANGED rejected
    \* Nothing else changes.
    /\ UNCHANGED <<said, kind, named>>

\* A patch arrives once the version it patches is stored. With PatchRules a
\* field it adds or changes is held to the rules, and with MergeGuard it must
\* keep the sizes of the field it supersedes.
MergePatch(v) ==
    \* It is a patch that has not been handled yet.
    /\ v \in Versions /\ v > 1
    /\ v \notin stored /\ v \notin rejected
    \* Its previous version is held; until then the merge is retried later.
    /\ (v - 1) \in stored
    \* The checks the local patch path also runs. Each RED skips one.
    /\ IF (PatchRules /\ ~PatchOK(v)) \/ (MergeGuard /\ ~KeepsPrevious(v))
          \* Refused: quarantined, nothing stored.
          THEN /\ rejected' = rejected \cup {v}
               /\ UNCHANGED stored
          \* Accepted: the record holds the patch's fields.
          ELSE /\ stored' = stored \cup {v}
               /\ UNCHANGED rejected
    \* Nothing else changes.
    /\ UNCHANGED <<said, kind, named>>

\* Any block may arrive next.
Next ==
    \/ MergeFirst
    \/ \E v \in Versions : MergePatch(v)

\* The whole behaviour: start, then take steps or stutter.
Spec == Init /\ [][Next]_vars

\* Each variable keeps its shape.
TypeOK ==
    \* Every version's block states sizes and a kind for every field.
    /\ said \in [Versions -> [Fields -> Settings]]
    /\ kind \in [Versions -> [Fields -> Kinds]]
    \* The second field is a `Blob`, and a `String` field states no sizes.
    /\ \A v \in Versions :
           kind[v][2] = "Blob" /\ (kind[v][1] = "String" => said[v][1] \in {"none", "unset"})
    \* Every version's block names every field.
    /\ \A v \in Versions : named[v][1] \in FirstNames /\ named[v][2] = SecondName
    \* Only the collection's own versions can be stored or refused.
    /\ stored \subseteq Versions
    /\ rejected \subseteq Versions

\* A stored version's fields follow the rules: each field it states has a kind
\* and sizes that agree, so no version is stored whose blobs cannot be cut, none
\* is stored whose `Blob` names no sizes at all, and none is stored whose
\* `String` carries sizes. Two ways out, both `schema::piece_fields_to_check`:
\* the first version an older node left with no sizes on its `Blob` (`Seeded`),
\* and a field a patch restates with the sizes and the kind the version before it
\* states, which the patch leaves alone.
StoredValid ==
    \A v \in stored :
        \A i \in Fields :
            \/ KindOK(kind[v][i], said[v][i])
            \/ Seeded(v)
            \/ (v > 1 /\ said[v][i] = said[v - 1][i] /\ kind[v][i] = kind[v - 1][i])

\* A field a patch restates exactly as the version before it states it: the same
\* sizes and the same kind, the two things `schema::piece_fields_to_check`
\* compares before it leaves the field alone.
Unchanged(v, i) ==
    v > 1 /\ said[v][i] = said[v - 1][i] /\ kind[v][i] = kind[v - 1][i]

\* Whether patch `v` restates a field whose kind and sizes disagree with the
\* rules without the version before it stating that same pair. This is
\* `field_piece_settings_errors` refusing a field `piece_fields_to_check` hands
\* it, so it is what a patch may be refused for.
Broken(v) == \E i \in Fields : ~Unchanged(v, i) /\ ~KindOK(kind[v][i], said[v][i])

\* Nothing is refused that breaks nothing: a first version only for fields that
\* break the rules, a patch only for such a field or for sizes it does not keep.
\* This is the half the skip branch decides: with Seed, a patch that leaves the
\* `Blob` an older node stored without sizes alone must be taken, so a `PatchOK`
\* that holds every field to the rules would refuse it and fail here.
RefusedOnlyWhenBroken ==
    \A v \in rejected :
        /\ v = 1 => ~VersionOK(1)
        /\ v > 1 => Broken(v) \/ ~KeepsPrevious(v)

\* Every stored patch keeps the sizes of the fields the version before it
\* states. A field is the same field by its ID, which is the slot.
MergedKeepsSettings ==
    \A v \in Versions :
        (v > 1 /\ v \in stored) =>
            \A i \in Fields :
                (said[v - 1][i] # "none" /\ said[v][i] # "none") =>
                    said[v][i] = said[v - 1][i]
=============================================================================
