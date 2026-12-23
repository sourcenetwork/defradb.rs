-- A deferred index can be stale only for documents it still owes.
-- IndexManager::read_index checks those documents live or asks for a scan.
namespace IndexMaintenance.Overlay

-- A document matches exactly when its live value matches, on either path.
theorem exact (owed stored live : Bool) (count cap : Nat)
    (settled : owed = false → stored = live) :
    -- The scan reads every document live; the overlay reads only owed ones live.
    (if count > cap then live else if owed then live else stored) = live := by
  by_cases over : count > cap -- Decide whether the caller must scan.
  · simp [over] -- A scan uses the live value directly.
  · cases owed with -- Within the bound, check each kind of document.
    | false => simp [over, settled rfl] -- Settled entries are current.
    | true => simp [over] -- Owed entries are replaced with live values.

end IndexMaintenance.Overlay
