/-!
# HubTicket: a hub ticket names exactly one address, and an unknown scheme is
# refused

The story, in plain words. A node names its hub in a ticket: a peer id, `@`,
then **one** address. That address is one of four shapes:

* `1.2.3.4:9000` — the hub's own UDP socket;
* `tcp://1.2.3.4:9000` — a plain TCP carrier, which pinc frames itself;
* `ws://1.2.3.4:9000` — a WebSocket carrier in the clear;
* `wss://1.2.3.4:9000` — a WebSocket carrier behind TLS.

The hub prints such a ticket, an operator copies it into `--pinc-hubs`, and the
node reads it back. This file proves four things about that codec:

* reading back what the hub printed gives the same field and the same address
  (`read_print`);
* each scheme names exactly one address field, and two different schemes never
  name the same one (`scheme_is_one_field`);
* a ticket with no address at all is refused, never quietly read as UDP
  (`empty_refused`);
* a ticket whose scheme is not one of the four is refused, never defaulted to
  UDP (`unknown_scheme_refused`).

What must never happen: a scheme silently becomes UDP, or two schemes claim one
field.

The Rust anchor is `HubAddress::parse` in
`crates/database/pinc/src/hub_ticket.rs`: it answers `Error::UnknownHubScheme`
for text with a `://` whose scheme it does not know, and `Error::HubAddress`
for text that is not an `<ip>:<port>`. A ticket with no address at all is
`Error::HubAddressCount { count: 0 }`.
-/

namespace HubTicket

/-- The four address fields a ticket may name. -/
inductive Field where
  /-- The hub's UDP socket. -/
  | udp
  /-- A plain TCP carrier, which pinc frames itself. -/
  | tcp
  /-- A WebSocket carrier in the clear. -/
  | ws
  /-- A WebSocket carrier behind TLS. -/
  | wss
  deriving DecidableEq, Repr

/-- The text a field is written with, before its address: none for UDP. -/
def Field.prefix : Field → List Char
  | .udp => []
  | .tcp => "tcp://".toList
  | .ws => "ws://".toList
  | .wss => "wss://".toList

/-- What reading an address's text may say. -/
inductive Ticket where
  /-- It names `field`, with `addr` after the field's prefix. -/
  | named (field : Field) (addr : List Char)
  /-- It has no address at all. -/
  | noAddress
  /-- Its scheme is not one of the four; its text is kept for the error. -/
  | unknownScheme (text : List Char)
  deriving DecidableEq, Repr

/-- The char sequence `://`, the mark of a scheme. -/
def sep : List Char := [':', '/', '/']

/-- Whether `cs` starts with a scheme mark. -/
def startsSep : List Char → Bool
  | ':' :: '/' :: '/' :: _ => true
  | _ => false

/-- Whether a scheme mark appears anywhere in `cs`. A colon that does not open
one (`foo:bar://x`) is no mark itself, but the search goes on: the Rust code
asks `contains("://")`, which finds the later mark. -/
def hasSep : List Char → Bool
  | [] => false
  | c :: rest =>
      if c = ':' then (if startsSep (c :: rest) then true else hasSep rest)
      else hasSep rest

/-- Whether `cs` starts with `ws://`, by looking at its first five chars. -/
def startsWs : List Char → Bool
  | 'w' :: 's' :: ':' :: '/' :: '/' :: _ => true
  | _ => false

/-- Whether `cs` starts with `wss://`, by looking at its first six chars. -/
def startsWss : List Char → Bool
  | 'w' :: 's' :: 's' :: ':' :: '/' :: '/' :: _ => true
  | _ => false

/-- Whether `cs` starts with `tcp://`, by looking at its first six chars. -/
def startsTcp : List Char → Bool
  | 't' :: 'c' :: 'p' :: ':' :: '/' :: '/' :: _ => true
  | _ => false

/-- Read an address's text: the scheme decides the field, text with any other
scheme mark is refused, and text with none is a UDP address. This is
`HubAddress::parse`. -/
def parse (cs : List Char) : Ticket :=
  if cs.isEmpty then .noAddress
  else if startsWss cs then .named .wss (cs.drop 6)
  else if startsWs cs then .named .ws (cs.drop 5)
  else if startsTcp cs then .named .tcp (cs.drop 6)
  else if hasSep cs then .unknownScheme cs
  else .named .udp cs

/-- The text a ticket writes for `field` and `addr`: the field's prefix, then
the address. -/
def print (field : Field) (addr : List Char) : List Char := field.prefix ++ addr

/-- An address written after a prefix is unchanged by dropping that prefix. -/
theorem drop_prefix (field : Field) (addr : List Char) :
    (print field addr).drop field.prefix.length = addr := by
  simp [print]

/-- An address is written plainly when it is nonempty, carries no scheme mark of
its own and opens with neither scheme, so it cannot be mistaken for one. -/
structure Plain (addr : List Char) : Prop where
  /-- It has bytes, so it is not read as no address. -/
  nonempty : addr ≠ []
  /-- It carries no scheme mark of its own. -/
  noSep : hasSep addr = false
  /-- It does not open with `ws://`. -/
  notWs : startsWs addr = false
  /-- It does not open with `wss://`. -/
  notWss : startsWss addr = false
  /-- It does not open with `tcp://`. -/
  notTcp : startsTcp addr = false

/-- Promise: reading back what `print` wrote gives back the same field and the
same address. A ticket round-trips. -/
theorem read_print (field : Field) (addr : List Char) (h : Plain addr) :
    parse (print field addr) = .named field addr := by
  cases field with
  | udp =>
      -- No prefix: the text is the address, which carries no scheme mark.
      simp [print, Field.prefix, parse, h.nonempty, h.noSep, h.notWs, h.notWss, h.notTcp]
  | tcp =>
      simp only [print, Field.prefix, parse, List.append_nil, List.nil_append]
      simp [startsWs, startsWss, startsTcp]
  | ws =>
      simp only [print, Field.prefix, parse, List.append_nil, List.nil_append]
      simp [startsWs, startsWss, startsTcp]
  | wss =>
      simp only [print, Field.prefix, parse, List.nil_append]
      simp [startsWs, startsWss, startsTcp]

/-- Promise: each scheme names exactly one address field, and two schemes never
name the same one. -/
theorem scheme_is_one_field (field other : Field) (addr : List Char)
    (h : Plain addr)
    (same : parse (print field addr) = parse (print other addr)) : field = other := by
  rw [read_print field addr h, read_print other addr h] at same
  exact (Ticket.named.inj same).1

/-- Promise: a ticket with no address is refused, never read as a UDP one. -/
theorem empty_refused : parse [] = .noAddress := by
  simp [parse]

/-- Promise: a scheme the node does not speak is refused, whatever its text,
and never defaulted to UDP. -/
theorem unknown_scheme_refused (cs : List Char) (hnil : ¬ cs.isEmpty)
    (hws : startsWs cs = false) (hwss : startsWss cs = false)
    (htcp : startsTcp cs = false) (hsep : hasSep cs = true) :
    parse cs = .unknownScheme cs := by
  simp [parse, hnil, hws, hwss, htcp, hsep]

end HubTicket
