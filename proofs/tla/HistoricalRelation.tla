----------------------------- MODULE HistoricalRelation -----------------------------
\* A node applies book and author versions to one durable journal. A reader
\* opens the book at one entry and replays only the author's entries up to it.
\* Correspondence: crates/database/db/src/read/related_history.rs, versions_through.
\* A book version with no journal entry (written before entries were recorded)
\* reads the author's current state instead; that fallback is outside this
\* model and is checked by db::read::historical_relation.
EXTENDS Naturals, Sequences
\* The broken reader uses the end of the journal as its cutoff.
CONSTANT UseLatest
\* The broken writer can assign the same version another position.
CONSTANT UseOnce
\* Each entry is either the book's version or one of two author versions.
VARIABLE journal
\* Start before applying any version.
Init == journal = <<>>
\* Apply independent versions in any order, each once, including late arrivals.
Next == \E entry \in {"book", "old", "new"} :
    \* The small journal has space for the three versions and one repeat.
    /\ Len(journal) < 4
    \* The first application assigns a position; receiving a copy changes nothing.
    /\ UseOnce => entry \notin {journal[i] : i \in 1..Len(journal)}
    \* Earlier positions stay fixed.
    /\ journal' = Append(journal, entry)
\* Look up the author's entries using the book's position as the upper bound.
Selected(book) == {i \in 1..(IF UseLatest THEN Len(journal) ELSE book) :
    \* Only the author's entries are replayed.
    journal[i] # "book"}
\* No selected version arrived after the book version being read.
NoFuture == \A book \in 1..Len(journal) :
    \* The promise applies when this position holds the book.
    journal[book] = "book" => \A i \in Selected(book) : i <= book
\* Each version gets only one position, including the version that anchors the read.
UniqueVersion == \A i, j \in 1..Len(journal) :
    \* Two entries of the same version are really the same entry.
    journal[i] = journal[j] => i = j
=============================================================================
