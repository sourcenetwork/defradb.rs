/-!
# ProximityLink: a local link's framing, its addresses, and its tie-break

The story, in plain words. A phone's radio gives a DefraDB node a byte
channel to a nearby phone (a link). pinc speaks in datagrams, so the node
writes each datagram on the channel behind a two-byte length, and the other
side cuts the bytes back into datagrams, whatever pieces the radio delivers
them in. Inside the node, pinc knows each link by an internal address, made
of a slot and a generation. And when two phones open links to each other at
the same moment, each keeps one by a fixed rule.

What is promised:
- framing: the length a frame carries is the datagram's own length
  (`length_roundtrip`); frames written one after another come back as the
  same datagrams (`decode_frames`); bytes cut anywhere decode the same as
  bytes delivered at once (`decode_append`); the bytes left waiting are
  never more than one frame (`rest_bounded`);
- addresses: a slot and a generation come back from their address
  (`v4_roundtrip`, `v6_roundtrip`), so two links with different slots or
  generations never share an address (`v4_injective`, `v6_injective`); and
  every link address is a path of the host's own relay role, which no relay
  of pinc's connectivity client uses, so pinc hands its packets back to the
  host (`v4_local_relay`, `v6_local_relay`);
- tie-break: node IDs compare byte by byte, as Rust's arrays do, and two
  different nodes looking at the same pair of links keep the same one
  (`keep_agrees`).

Decoding is a total function: no input, however malformed, makes it fail
other than by answering `none` for a zero length.

The temporal side (which links are opened and when, packets in flight to
closed links) is the TLA+ model `proofs/tla/ProximityLinkTable.tla`; this
file carries the laws that model takes on trust.

Rust anchors: `encode_frame` and `Deframer::push` (`crates/database/pinc/src/local_link/frame.rs`),
`LinkAddr::to_socket` and `LinkAddr::from_socket` (`crates/database/pinc/src/local_link/addr.rs`),
`keeps_own_link` (`crates/database/pinc/src/local_link/table.rs`).
-/

namespace ProximityLink

-- A byte: a number below 256.
abbrev Byte := Fin 256

-- The byte holding `n`'s low eight bits.
def byte (n : Nat) : Byte :=
  -- the remainder by 256 is below 256.
  ⟨n % 256, Nat.mod_lt _ (by decide)⟩

-- The largest datagram a frame carries: what two bytes can count.
def maxLen : Nat := 65535

-- A datagram a frame can carry: at least one byte, at most `maxLen`.
def Valid (d : List Byte) : Prop :=
  -- not empty, and countable in two bytes.
  0 < d.length ∧ d.length ≤ maxLen

-- The length two bytes carry, high byte first.
def lenOf (hi lo : Byte) : Nat :=
  -- the high byte counts 256 each.
  hi.val * 256 + lo.val

-- A datagram's frame: its length in two bytes, high first, then its bytes.
def encode (d : List Byte) : List Byte :=
  -- the length's high and low bytes, then the datagram.
  byte (d.length / 256) :: byte d.length :: d

-- Cut bytes into datagrams: the whole datagrams, and the bytes left waiting
-- for the rest of a frame; `none` when a frame says its length is zero.
def decode : List Byte → Option (List (List Byte) × List Byte)
  -- Two length bytes and more:
  | hi :: lo :: rest =>
    -- a zero length is a broken stream;
    if lenOf hi lo = 0 then none
    -- a whole frame is there: take it and cut the rest;
    else if lenOf hi lo ≤ rest.length then
      (decode (rest.drop (lenOf hi lo))).map (fun p => (rest.take (lenOf hi lo) :: p.1, p.2))
    -- part of a frame: wait for more.
    else some ([], hi :: lo :: rest)
  -- fewer than two bytes: wait for more.
  | buf => some ([], buf)
termination_by buf => buf.length
decreasing_by
  -- dropping a nonzero count from `rest` leaves less than `hi :: lo :: rest`.
  simp_wf
  omega

-- The length a frame carries is its datagram's length.
theorem length_roundtrip (d : List Byte) (h : Valid d) :
    lenOf (byte (d.length / 256)) (byte d.length) = d.length := by
  -- the high byte is the length over 256, the low byte its remainder.
  unfold lenOf byte Valid maxLen at *
  simp only
  omega

-- A frame followed by any bytes cuts into its datagram, then whatever those
-- bytes cut into.
theorem decode_encode (d : List Byte) (h : Valid d) (b : List Byte) :
    decode (encode d ++ b) = (decode b).map (fun p => (d :: p.1, p.2)) := by
  -- The frame's length bytes say d's length, which is not zero
  have hl := length_roundtrip d h
  have hpos : d.length ≠ 0 := by unfold Valid at h; omega
  -- and the frame holds that many bytes, so it is whole.
  unfold encode
  rw [List.cons_append, List.cons_append, decode]
  rw [if_neg (by rw [hl]; exact hpos)]
  rw [if_pos (by rw [hl]; simp)]
  rw [hl]
  simp [List.take_append_of_le_length, List.drop_append_of_le_length]

-- Frames written one after another cut back into the same datagrams, with
-- nothing left waiting.
theorem decode_frames (ds : List (List Byte)) (h : ∀ d ∈ ds, Valid d) :
    decode (ds.flatMap encode) = some (ds, []) := by
  -- one frame at a time, from the first.
  induction ds with
  | nil => simp [decode]
  | cons d ds ih =>
    rw [List.flatMap_cons, decode_encode d (h d (by simp))]
    rw [ih (fun x hx => h x (by simp [hx]))]
    rfl

-- Bytes that arrive in two pieces cut the same as bytes that arrive at
-- once: the first piece's datagrams, then the datagrams of what it left
-- waiting followed by the second piece.
theorem decode_append (a b : List Byte) (fs : List (List Byte)) (r : List Byte)
    (h : decode a = some (fs, r)) :
    decode (a ++ b) = (decode (r ++ b)).map (fun p => (fs ++ p.1, p.2)) := by
  -- By induction on how many bytes the first piece holds.
  induction a using decode.induct generalizing fs r with
  | case1 hi lo rest hz =>
    -- a zero length: the first piece already failed, so this cannot be.
    rw [decode, if_pos hz] at h
    exact absurd h (by simp)
  | case2 hi lo rest hz hle ih =>
    -- a whole first frame: it is cut the same way with more bytes behind it.
    rw [decode, if_neg hz, if_pos hle] at h
    cases hd : decode (rest.drop (lenOf hi lo)) with
    | none => rw [hd] at h; exact absurd h (by simp)
    | some p =>
      rw [hd] at h
      simp only [Option.map_some', Option.some.injEq, Prod.mk.injEq] at h
      obtain ⟨hfs, hr⟩ := h
      have ih' := ih p.1 p.2 hd
      rw [List.cons_append, List.cons_append, decode, if_neg hz,
          if_pos (by simp; omega)]
      rw [List.take_append_of_le_length hle, List.drop_append_of_le_length hle, ih']
      rw [← hfs, ← hr]
      cases decode (p.2 ++ b) <;> simp
  | case3 hi lo rest hz hle =>
    -- part of a frame: everything waits, so the two pieces are one.
    rw [decode, if_neg hz, if_neg hle] at h
    simp only [Option.some.injEq, Prod.mk.injEq] at h
    obtain ⟨hfs, hr⟩ := h
    subst hfs hr
    cases decode (hi :: lo :: rest ++ b) <;> simp
  | case4 buf hbuf =>
    -- under two bytes: everything waits, so the two pieces are one.
    have hd : decode buf = some ([], buf) := by
      match buf, hbuf with
      | [], _ => simp [decode]
      | [x], _ => simp [decode]
      | _ :: _ :: _, hb => exact absurd rfl (hb _ _ _)
    rw [hd] at h
    simp only [Option.some.injEq, Prod.mk.injEq] at h
    obtain ⟨hfs, hr⟩ := h
    subst hfs hr
    cases decode (buf ++ b) <;> simp

-- What waits for the rest of a frame is never more than one frame: its two
-- length bytes and fewer bytes than the length says.
theorem rest_bounded (a : List Byte) (fs : List (List Byte)) (r : List Byte)
    (h : decode a = some (fs, r)) : r.length < 2 + maxLen + 1 := by
  -- By induction on how many bytes there are.
  induction a using decode.induct generalizing fs r with
  | case1 hi lo rest hz =>
    -- a zero length fails: nothing to bound.
    rw [decode, if_pos hz] at h
    exact absurd h (by simp)
  | case2 hi lo rest hz hle ih =>
    -- a whole frame: the bound is the one of what follows it.
    rw [decode, if_neg hz, if_pos hle] at h
    cases hd : decode (rest.drop (lenOf hi lo)) with
    | none => rw [hd] at h; exact absurd h (by simp)
    | some p =>
      rw [hd] at h
      simp only [Option.map_some', Option.some.injEq, Prod.mk.injEq] at h
      obtain ⟨_, hr⟩ := h
      exact hr ▸ ih p.1 p.2 hd
  | case3 hi lo rest hz hle =>
    -- part of a frame: fewer bytes than its length, which two bytes count.
    rw [decode, if_neg hz, if_neg hle] at h
    simp only [Option.some.injEq, Prod.mk.injEq] at h
    obtain ⟨_, hr⟩ := h
    subst hr
    have : lenOf hi lo ≤ maxLen := by
      unfold lenOf maxLen; have := hi.isLt; have := lo.isLt; omega
    simp; omega
  | case4 buf hbuf =>
    -- under two bytes: well within.
    have hd : decode buf = some ([], buf) := by
      match buf, hbuf with
      | [], _ => simp [decode]
      | [x], _ => simp [decode]
      | _ :: _ :: _, hb => exact absurd rfl (hb _ _ _)
    rw [hd] at h
    simp only [Option.some.injEq, Prod.mk.injEq] at h
    obtain ⟨_, hr⟩ := h
    subst hr
    match buf, hbuf with
    | [], _ => simp [maxLen]
    | [x], _ => simp [maxLen]
    | _ :: _ :: _, hb => exact absurd rfl (hb _ _ _)

-- The relay index pinc reserves for the host's own relay role: pinc returns
-- packets for it to the host, and no relay of its client uses it.
def localRelay : Nat := 254

-- An IPv4 address and a port, as five numbers.
structure V4 where
  -- the four octets
  a : Nat
  b : Nat
  c : Nat
  d : Nat
  -- and the port.
  port : Nat
deriving DecidableEq

-- A link's IPv4 address: 240.254.<slot high>.<slot low>, the generation as
-- the port.
def v4 (slot gen : Nat) : V4 :=
  -- class E, the local relay index, the slot, the generation.
  ⟨240, localRelay, slot / 256, slot % 256, gen⟩

-- The slot and generation an IPv4 link address carries.
def v4Parts (x : V4) : Nat × Nat :=
  -- the slot from the last two octets, the generation from the port.
  (x.c * 256 + x.d, x.port)

-- A slot and a generation come back from their IPv4 address.
theorem v4_roundtrip (slot gen : Nat) :
    v4Parts (v4 slot gen) = (slot, gen) := by
  -- the slot's high and low bytes add back up to it.
  simp [v4Parts, v4]
  omega

-- Two links with different slots or generations never share an IPv4 address.
theorem v4_injective (s g s' g' : Nat) (h : v4 s g = v4 s' g') : s = s' ∧ g = g' := by
  -- their parts would be equal too.
  have := congrArg v4Parts h
  rw [v4_roundtrip, v4_roundtrip] at this
  exact Prod.mk.inj this

-- Every IPv4 link address is in the class E relay block, under the host's
-- own relay index.
theorem v4_local_relay (slot gen : Nat) :
    (v4 slot gen).a = 240 ∧ (v4 slot gen).b = localRelay := by
  -- by how the address is made.
  simp [v4]

-- An IPv6 address and a port: its eight 16-bit segments and the port.
structure V6 where
  -- the segments
  segs : List Nat
  -- and the port.
  port : Nat
deriving DecidableEq

-- A link's IPv6 address: fd56:494e:43::fe:0:<slot>, the generation as the
-- port; pinc's relay form with the local relay index.
def v6 (slot gen : Nat) : V6 :=
  -- pinc's relay prefix, the local relay index, the slot; the generation.
  ⟨[0xfd56, 0x494e, 0x43, 0, 0, localRelay, 0, slot], gen⟩

-- The slot and generation an IPv6 link address carries.
def v6Parts (x : V6) : Nat × Nat :=
  -- the slot is the last segment, the generation the port.
  (x.segs.getLastD 0, x.port)

-- A slot and a generation come back from their IPv6 address.
theorem v6_roundtrip (slot gen : Nat) : v6Parts (v6 slot gen) = (slot, gen) := by
  -- the slot is the last segment as written.
  simp [v6Parts, v6]

-- Two links with different slots or generations never share an IPv6 address.
theorem v6_injective (s g s' g' : Nat) (h : v6 s g = v6 s' g') : s = s' ∧ g = g' := by
  -- their parts would be equal too.
  have := congrArg v6Parts h
  rw [v6_roundtrip, v6_roundtrip] at this
  exact Prod.mk.inj this

-- Every IPv6 link address has pinc's relay form under the host's own relay
-- index: segments 0 to 4 are the prefix and segment 5 is the index.
theorem v6_local_relay (slot gen : Nat) :
    (v6 slot gen).segs.take 6 = [0xfd56, 0x494e, 0x43, 0, 0, localRelay] := by
  -- by how the address is made.
  simp [v6]

-- A node ID's bytes are compared the way Rust compares two byte arrays:
-- lexicographically, the first byte that differs decides.
def lexLt : List Byte → List Byte → Bool
  -- two empty IDs are equal, so neither is lower.
  | [], [] => false
  -- a shorter ID that is a prefix of the other is lower.
  | [], _ :: _ => true
  -- a longer ID is never lower than its own prefix.
  | _ :: _, [] => false
  -- the first bytes decide unless they are equal; then the rest does.
  | a :: as, b :: bs => if a < b then true else if b < a then false else lexLt as bs

-- Whether a node keeps the link it opened itself, of two links between it
-- and a peer: it does when its own ID is the lower, byte by byte. This is
-- `keeps_own_link`, which `LinkTable::proved` and the bridge both call.
def keepsOwn (me peer : List Byte) : Bool :=
  -- the lower node ID's link is kept.
  lexLt me peer

-- Of two different IDs of one length, exactly one is lower than the other.
theorem lex_flip : ∀ (x y : List Byte), x.length = y.length → x ≠ y →
    lexLt x y = !lexLt y x
  -- two empty IDs are the same ID, which the premise rules out.
  | [], [], _, h => absurd rfl h
  -- IDs of different lengths are ruled out by the premise.
  | [], _ :: _, hl, _ => by simp at hl
  -- likewise the other way round.
  | _ :: _, [], hl, _ => by simp at hl
  -- two IDs that start with a byte each:
  | a :: as, b :: bs, hl, h => by
    -- the rests have one length too.
    have hl' : as.length = bs.length := by simpa using hl
    by_cases hab : a < b
    -- the first byte of x is lower: x is lower and y is not.
    · have hba : ¬ b < a := by rw [Fin.lt_def] at hab ⊢; omega
      simp [lexLt, hab, hba]
    · by_cases hba : b < a
      -- the first byte of y is lower: y is lower and x is not.
      · simp [lexLt, hab, hba]
      -- the first bytes are equal: the rests differ, and decide alike.
      · have heq : a = b := by
          apply Fin.ext
          rw [Fin.lt_def] at hab hba
          omega
        subst heq
        have hne : as ≠ bs := fun e => h (by rw [e])
        simp [lexLt, hab, lex_flip as bs hl' hne]

-- Two different nodes looking at the same two links keep the same one: one
-- keeps its own exactly when the other keeps the one it did not open. Node
-- IDs all have one length (32 bytes for Ed25519).
theorem keep_agrees (x y : List Byte) (hl : x.length = y.length) (h : x ≠ y) :
    keepsOwn x y = !keepsOwn y x := by
  -- it is the flip law of the byte order.
  unfold keepsOwn
  exact lex_flip x y hl h

end ProximityLink
