/-!
Check every row before starting a batch. All the rows share a private
workspace. A failed check or write must not publish even the first row.
A client can pause a successful write and read pages from another write.
The final receipt must count all pages of just the write that finished.
Rust: crates/database/pg-compat/src/bridge/dml.rs translate_upsert;
crates/database/pg-compat/src/handler/execute.rs handle_upsert;
crates/database/pg-compat/src/wire/connection.rs begin_execute,
start_send and end_execute.
-/
namespace PgUpsertBatch

-- The number of values in each row must match the number of columns.
def admit (columns : Nat) (widths : List Nat) := widths.all (· == columns)

theorem all_widths (columns : Nat) (widths : List Nat) :
    admit columns widths = true ↔ ∀ width ∈ widths, width = columns := by
  simp [admit] -- No special treatment for the first row.

-- Each successful row contributes its affected count, a skip contributes
-- zero, and a failed operation contributes no result at all.
def run : List (Option Nat) → Option Nat
  | [] => some 0
  | none :: _ => none
  | some n :: more => (run more).map (n + ·)

theorem no_prefix (before after : List (Option Nat)) :
    run (before ++ none :: after) = none := by
  induction before with
  | nil => rfl -- The first operation failed.
  | cons step rest ih => cases step <;> simp [run, ih] -- An earlier success cannot hide a failure.

theorem complete_count (counts : List Nat) :
    run (counts.map some) = some counts.sum := by
  induction counts with
  | nil => rfl -- No rows changed.
  | cons n rest ih => simp [run, ih] -- Include this row and all later rows.

-- Follow one named portal from Bind until it completes, closes or reaches Sync.
-- Each pair says which portal paused and how many DataRows it just sent.
def pageCount (portal : String) : Nat → List (String × Nat) → Nat  -- Start with any saved count.
  | saved, [] => saved  -- No more pauses: the counter is ready for the final page.
  | saved, (name, rows) :: more =>  -- Another Execute reached PortalSuspended.
    pageCount portal (if name = portal then saved + rows else saved) more  -- Only its own page adds rows.

-- The final INSERT 0 N, UPDATE N or DELETE N counts exactly this portal's pages, even if the last is empty.
theorem paging_count (portal : String) (pages : List (String × Nat))  -- Pages from any number of portals.
    (saved last : Nat) :  -- Rows already counted and DataRows in the final Execute.
    pageCount portal saved pages + last =  -- What the wire puts on the receipt.
      saved + ((pages.filter (fun p => decide (p.1 = portal))).map Prod.snd).sum + last := by  -- Count just our pages.
  induction pages generalizing saved with  -- The next pause can start at any total.
  | nil => simp [pageCount]  -- The final page is all that remains.
  | cons page more ih =>  -- Split off the first pause.
    obtain ⟨name, rows⟩ := page  -- Read its portal and page size.
    rw [pageCount, ih]  -- The remaining pauses count correctly from the updated total.
    by_cases same : name = portal <;> simp [same, Nat.add_assoc]  -- Add our rows once or ignore someone else's.

end PgUpsertBatch
