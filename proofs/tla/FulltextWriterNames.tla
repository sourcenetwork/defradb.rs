------------------------- MODULE FulltextWriterNames -------------------------
\* A unique code index or a dynamic posting is loaded before SDL postings.
\* Exercise both collection admission and direct load, then insert a second code.
\* A full-text posting must never replace an ordinary writer or allow a duplicate unique value.
\* Rust: crates/foundation/schema/src/collection.rs
\* `CollectionVersion::validate_index_writer_name`, `CollectionVersion::validate_no_duplicate_index_names`
\* Rust: crates/database/db/src/index/manager/mod.rs
\* `IndexManager::from_indexes`
\* Rust: crates/database/db/src/merge/merge_handler/definition.rs
\* `DbMergeHandler::process_collection_definition_delta_merge`
CONSTANT Mode                                                     \* one fault per run
VARIABLES phase, fresh, kind, name, sdl, accept, writers, duplicate \* inputs and observations
vars == <<phase,fresh,kind,name,sdl,accept,writers,duplicate>>     \* all state
Title == "__fulltext__:title"                                      \* synthesized title posting
Init == /\ phase="bind" /\ fresh \in BOOLEAN /\ sdl \in BOOLEAN     \* new and restored declarations
        /\ kind \in {"key","posting"}                             \* unique code or dynamic text
        /\ name \in {Title,"title_fulltext","__fulltext__:other"}   \* exact and near matches
        /\ (kind="posting" => name=Title)                         \* dynamic names are canonical
        /\ accept=FALSE /\ writers={} /\ duplicate=FALSE           \* nothing installed yet
Collision == sdl /\ name=Title /\ kind="key"                       \* two different writers at one address
Bind == /\ phase="bind" /\ phase'="write"                          \* validate before publishing a map
        /\ accept'=~((Collision /\ ~(fresh /\ Mode="Create")       \* refuse a new collision
                               /\ ~(~fresh /\ Mode="Restore"))    \* also check stored definitions
                     \/ (Mode="Prefix" /\ name="__fulltext__:other") \* do not reserve unrelated names
                     \/ (Mode="Posting" /\ sdl /\ kind="posting"))  \* retain old duplicate text behavior
        /\ writers'=(IF ~accept' THEN {} ELSE                     \* no partial installation on refusal
               (IF kind="key" /\ ~Collision /\ Mode#"DropKey" THEN {"code"} ELSE {}) \* insert ordinary writer
             \cup (IF sdl /\ Mode#"DropSDL" THEN {"sdl"}          \* SDL owns the title posting
                    ELSE IF kind="posting" THEN {"dynamic"} ELSE {})) \* dynamic-only text survives
        /\ UNCHANGED <<fresh,kind,name,sdl,duplicate>>             \* same inputs
Write == /\ phase="write" /\ phase'="done"                        \* second document repeats the code
         /\ duplicate'=(accept /\ ("code" \notin writers \/ Mode="Bypass")) \* only a unique writer rejects it
         /\ UNCHANGED <<fresh,kind,name,sdl,accept,writers>>        \* installed writers stay fixed
Next == Bind \/ Write                                              \* one request
\* Accept only compatible writers and preserve the unique code constraint on the next insert.
INV_Writers == /\ (phase#"bind" => accept=(~Collision))            \* only the exact conflict fails
               /\ (accept => (("code" \in writers)=(kind="key")    \* maintain all ordinary keys
                   /\ ("sdl" \in writers)=sdl                     \* SDL wins over a dynamic posting
                   /\ ("dynamic" \in writers)=(~sdl /\ kind="posting"))) \* otherwise keep the dynamic posting
               /\ (~accept => writers={})                         \* no writer published on error
               /\ (phase="done" => duplicate=(accept /\ kind#"key")) \* enforce the first code owner
Spec == Init /\ [][Next]_vars \* The result is stable after the duplicate write.
================================================================================
