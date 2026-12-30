----------------------- MODULE SdlRelationIndex -----------------------
\* The builder finishes the fields, reads each directive left to right, places
\* its annotated field, names the index and checks one-to-one coverage.
\* A missing name or a non-unique covering index must stop publication.
\* Rust: crates/engine/query/src/sdl_parse/builder.rs SdlParser::build_collection.
EXTENDS Naturals, Sequences
\* Each RED run breaks one decision; the reference lists below do not use it.
CONSTANT Fault
\* Track one directive, the stage, the completed lookup, the ordered output and the answer.
VARIABLES item, phase, keys, terms, label, answer
\* The entire state is stable after the builder returns.
vars == <<item, phase, keys, terms, label, answer>>
\* A term has a field and a direction; ascending is the default here.
A(f) == <<f, FALSE>>
\* Explicit descending must survive substitution too.
D(f) == <<f, TRUE>>
\* The directive's direction belongs to the annotated field, independently of each include.
Directive(path, own, desc, input, want) == \* Keep the expected final order separate from the inputs.
  [path |-> path, own |-> own, desc |-> desc, input |-> input, want |-> want] \* A field may have no includes.
CaseOf(path, own, input, want) == Directive(path, own, FALSE, input, want) \* Ascending unless specified.
\* A type has no annotation. Address is the sole one-to-one relation in this schema.
Cases == { \* Each row is one independent declaration, not a choice between different rules.
  CaseOf("Type", "", <<D("author")>>, <<D("_authorID")>>), \* Keep the descending type term.
  CaseOf("Field", "author", <<>>, <<A("_authorID")>>), \* The annotation supplies the sole term.
  CaseOf("Self", "boss", <<>>, <<A("_bossID")>>), \* Self stores the same ID as a named relation.
  CaseOf("Explicit", "", <<A("_authorID")>>, <<A("_authorID")>>), \* Do not convert an ID twice.
  CaseOf("Inverse", "user", <<>>, <<A("user")>>), \* The other collection stores this relation.
  CaseOf("List", "books", <<>>, <<A("books")>>), \* A list has no single local key.
  CaseOf("Prepend", "title", <<D("author"), A("boss")>>, <<A("title"), D("_authorID"), A("_bossID")>>), \* Title goes first.
  Directive("Descending", "author", TRUE, <<A("title")>>, <<D("_authorID"), A("title")>>), \* Prepend the descending ID, not a copy of the include's direction.
  CaseOf("Alias", "author", <<A("title"), D("_authorID")>>, <<A("title"), D("_authorID")>>), \* Its ID already appears.
  CaseOf("Included", "author", <<D("boss"), A("author")>>, <<D("_bossID"), A("_authorID")>>), \* Both need IDs.
  CaseOf("Cover", "", <<D("address")>>, <<D("_addressID")>>), \* A single unique ID suffices.
  CaseOf("Composite", "", <<A("address"), D("title")>>, <<A("_addressID"), D("title")>>), \* A pair can repeat its first ID.
  CaseOf("Later", "", <<A("title"), D("address")>>, <<A("title"), D("_addressID")>>), \* A trailing ID cannot cover.
  CaseOf("NonUnique", "", <<A("address")>>, <<A("_addressID")>>), \* The key resolves before uniqueness fails.
  CaseOf("UnknownType", "", <<A("address"), D("missing")>>, <<>>), \* Missing wins over uniqueness.
  CaseOf("UnknownField", "title", <<A("author"), D("missing")>>, <<>>)} \* Never keep a partial include.
\* The ID of user exists only as inverse metadata; books has no ID at all.
Fields == {"author", "boss", "title", "address", "user", "books", "_userID", "_authorID", "_bossID", "_addressID"} \* All declared and generated names.
\* Start before the builder has installed any aliases or produced an index.
Init == /\ item \in Cases /\ phase = "build" /\ keys = [f \in {} |-> f] \* Begin every case with an empty table.
        /\ terms = <<>> /\ label = "" /\ answer = "" \* Nothing has been emitted.
\* Only the single primary relations produce usable local IDs, including Self.
Key(f) == CASE f = "author" -> "_authorID" \* A named primary relation stores its ID locally.
            [] f = "boss" /\ Fault # "Self" -> "_bossID" \* Self also supplied an ID.
            [] f = "address" -> "_addressID" \* Address is primary and one-to-one.
            [] f = "user" /\ Fault = "Inverse" -> "_userID" \* A bug treats inverse metadata as data.
            [] f = "books" /\ Fault = "List" -> "_booksID" \* A bug invents an absent list key.
            [] f = "_authorID" /\ Fault = "Explicit" -> "__authorIDID" \* A bug converts an ID twice.
            [] OTHER -> f \* Leave other names as written.
\* A forward reference must see keys built after the annotated field.
Build == /\ phase = "build" /\ phase' = "read" \* Finish adding fields before serving lookups.
         /\ keys' = [f \in Fields |-> IF Fault = "Forward" /\ item.own = "title" THEN f ELSE Key(f)] \* Title comes before author.
         /\ UNCHANGED <<item, terms, label, answer>> \* No directive has emitted terms yet.
\* Identify the next written term by the length of the already resolved prefix.
Current == item.input[Len(terms) + 1] \* Positions start at one.
\* Type terms and field includes must both consult the same completed table.
ReadKey(f) == IF (item.own = "" /\ Fault = "Type") \/ (item.own # "" /\ Fault = "Includes") \* Break only one path.
              THEN f ELSE keys[f] \* Only the broken path bypasses the lookup.
\* Mutating direction or order changes the actual term, not the expected list.
Add(t) == IF Fault = "Order" THEN <<t>> \o terms ELSE Append(terms, t) \* Normally the next term goes last.
\* Consume one known key without losing its direction.
Read == /\ phase = "read" /\ Len(terms) < Len(item.input) /\ Current[1] \in DOMAIN keys \* Another known field remains.
        /\ terms' = Add(<<ReadKey(Current[1]), IF Fault = "Direction" THEN FALSE ELSE Current[2]>>) \* Copy its direction.
        /\ UNCHANGED <<item, phase, keys, label, answer>> \* Continue until every component is resolved.
\* An unknown term stops before naming or checking uniqueness, even after a valid prefix.
Missing == /\ phase = "read" /\ Len(terms) < Len(item.input) /\ Current[1] \notin DOMAIN keys \* There is no such field.
           /\ Fault # "Progress" \* Omitting this branch would strand the builder.
           /\ phase' = (IF Fault = item.path THEN "name" ELSE "done") \* A broken path would continue naming.
           /\ terms' = (IF Fault = item.path THEN Append(terms, Current) ELSE <<>>) \* Discard the whole prefix.
           /\ answer' = (IF Fault = "ErrorOrder" /\ terms[1][1] = "_addressID" THEN "refused" ELSE Current[1]) \* Name the unknown field first.
           /\ UNCHANGED <<item, keys, label>> \* Do not assign an index name.
\* Compare both spellings so that an explicit position wins over an implicit first term.
Listed == \E i \in DOMAIN item.input : \* Look in every written position.
            (item.input[i][1] = item.own /\ Fault # "Spelling") \/ \* The object itself counts.
            (item.input[i][1] = keys[item.own] /\ Fault # "Alias") \* So does its backing ID.
Annotated == <<IF Fault = "Field" THEN item.own ELSE keys[item.own], \* Resolve the annotated field to its stored key.
               item.desc /\ Fault # "LeadingDirection">> \* Only a broken placement forgets the directive's direction.
\* A field omitted from its includes gets a leading term; a type has no such field.
Place == /\ phase = "read" /\ Len(terms) = Len(item.input) /\ phase' = "name" \* All written terms are known.
         /\ terms' = (IF item.own = "" \/ Listed \/ (Fault = "Prepend" /\ terms # <<>>) THEN terms \* Keep an explicit order.
                      ELSE <<Annotated>> \o terms) \* Put a missing key first, with its own direction.
         /\ UNCHANGED <<item, keys, label, answer>> \* Naming waits for the final order.
\* Simulate a prior field directive taking the default name before a type directive.
Taken == IF item.path = "Type" THEN {"_authorID"} ELSE {} \* Only the type example starts with a collision.
\* Model names by the varying part of the generated name and its collision suffix.
Base == IF Fault = "Name" /\ item.own = "" THEN item.input[1][1] ELSE terms[1][1] \* Use the stored name, not the object.
\* A user-supplied name wins; otherwise use the first resolved component.
Name == /\ phase = "name" /\ phase' = "cover" \* Decide the name before checking coverage.
        /\ label' = (IF item.path = "Cover" /\ Fault # "Custom" THEN <<"custom", 1>> \* Only this example supplies a name.
                     ELSE IF Base \in Taken /\ Fault # "Suffix" THEN <<Base, 2>> ELSE <<Base, 1>>) \* Skip an occupied name.
        /\ UNCHANGED <<item, keys, terms, answer>> \* The order is final.
\* The first component decides whether the index must be unique, not whether it is sufficient.
Leading == terms[1][1] = "_addressID" \* Check the resolved field, not its spelling.
Standalone == (Leading /\ Len(terms) = 1 /\ Fault # "Cover") \* Reuse just a standalone ID.
              \/ (Leading /\ Fault = "Composite") \* A broken rule accepts any suffix.
              \/ (Fault = "Later" /\ (\E i \in DOMAIN terms : terms[i][1] = "_addressID")) \* A trailing ID does not suffice either.
\* Reject a non-unique leading key before checking whether the index can replace the automatic one.
Cover == /\ phase = "cover" /\ phase' = "done" \* Decide whether another index is needed.
         /\ answer' = (IF Leading /\ item.path = "NonUnique" /\ Fault # "Unique" THEN "refused" \* Do not accept a non-unique key.
                       ELSE IF Standalone THEN "covered" ELSE "automatic") \* Keep a unique ID beside the pair.
         /\ UNCHANGED <<item, keys, terms, label>> \* Do not change any user term.
\* Only terminal states can pause, so a blocked nonterminal stage cannot hide behind stuttering.
Next == Build \/ Read \/ Missing \/ Place \/ Name \/ Cover \/ (phase = "done" /\ UNCHANGED vars) \* One stage runs per step.
\* Every unfinished stage has a real next step.
INV_Progress == phase # "done" => ENABLED Next \* Check even the paths that fail.
\* Before naming, every component has exactly its expected position, key and direction.
INV_Terms == phase = "name" /\ item.want # <<>> => terms = item.want \* Compare the entire nonempty list.
\* Unknown names win over any later check and return no partial description.
INV_Unknown == phase \in {"done", "name"} /\ item.want = <<>> => \* A bad input cannot proceed to naming.
                 phase = "done" /\ answer = "missing" /\ terms = <<>> /\ label = "" \* Report only the missing field.
\* Naming uses the resolved head, respecting explicit names and collisions.
INV_Name == phase = "cover" => label = (CASE item.path = "Cover" -> <<"custom", 1>> \* Preserve the supplied name.
                                       [] item.path = "Type" -> <<"_authorID", 2>> \* This base is already taken.
                                       [] OTHER -> <<item.want[1][1], 1>>) \* Other names come from the expected head.
\* A pair still needs another index on just the ID. Check the cases independently of the decision.
INV_Cover == phase = "done" /\ item.want # <<>> => answer = (CASE item.path = "Cover" -> "covered" \* Reuse the single unique key.
                                                           [] item.path = "Composite" -> "automatic" \* Reject a second owner even with a different suffix.
                                                           [] item.path = "NonUnique" -> "refused" \* A non-unique key cannot replace it.
                                                           [] OTHER -> "automatic") \* Every other case needs the extra key.
\* Check every fixture through completion.
Spec == Init /\ [][Next]_vars \* Start empty and allow only the described steps or pauses.
=======================================================================
