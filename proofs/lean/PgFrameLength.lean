-- A frontend length pays for its own four bytes before the message fields.
-- crates/database/pg-compat/src/wire/connection.rs: check_frame_length compares
-- signed lengths before the decoder can interpret a length as an unsigned size.
namespace PgFrameLength -- The PostgreSQL length excludes the one-byte tag.
-- Passing the check leaves enough bytes for all mandatory fields, without wrap.
theorem body_fits (declared : Int) (fields : Nat) : -- Include negative wire lengths.
    declared ≥ 4 + (fields : Int) ↔ -- The comparison at the wire boundary.
    declared ≥ 4 ∧ declared.toNat - 4 ≥ fields := by -- Removing the header is safe.
  omega -- Integer arithmetic covers empty bodies and the exact minimum.
end PgFrameLength -- No claim is made about the contents of variable fields.
