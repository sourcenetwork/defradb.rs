-- The listener counts unfinished tasks. Each task reads no more bytes than
-- remain in its input allowance. Count the tag too, but only on typed frames.
-- crates/database/pg-compat/src/wire/connection.rs: check_frame_length and
-- Connection::next. crates/database/pg-compat/src/lib.rs: PgServer::run.
namespace PgInputBudget -- Model logical bytes, not allocator overhead.
-- The next chunk always fits, even if another packet is already on the socket.
theorem read_fits (used cap chunk : Nat) (fits : used ≤ cap) : -- Start inside the allowance.
    used + min chunk (cap - used) ≤ cap := by -- Shorten a read at the boundary.
  omega -- The minimum cannot exceed the remaining room.
-- A wire length pays for the whole frame only when the extra tag fits too.
theorem tag_fits (declared cap tag : Nat) (room : tag ≤ cap) : -- Zero or one tag byte.
    declared ≤ cap - tag ↔ tag + declared ≤ cap := by -- Move it to the other side.
  omega -- No unsigned subtraction can truncate with the given room.
-- Even when every admitted client fills its allowance, the total is bounded.
theorem total_bound (slots used cap limit : Nat) (hs : slots ≤ limit) (hu : used ≤ cap) :
    slots * used ≤ limit * cap := by -- Here used is the largest live input.
  exact Nat.mul_le_mul hs hu -- Bound the two factors independently.
end PgInputBudget -- This bound concerns unread input, not query results.
