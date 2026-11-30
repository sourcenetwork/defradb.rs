# `defra.set_crdt`: Set CRDT fields

- **Parents:** ["defra"]

Rust-only set fields converge per element through last-write-wins add and remove operations.

# `defra.set_crdt.field`: A set is a non-null scalar array

- **Parents:** ["defra.set_crdt"]
- **Scenarios:** ["mutation::update::crdt::set::set_create_and_replace_sort_and_deduplicate"]

`@crdt(type: set)` declares a set on `[Boolean!]`, `[Int!]`, `[Float64!]`, `[Float32!]`, `[String!]`, or `[DateTime!]`. A value is a list with each element once, in ascending encoded element order. A create writes the initial set, and an update that gives the field a value replaces the set by adding elements it names and removing elements it omits. Duplicate initial or replacement elements have one effect.

# `defra.set_crdt.merge`: Adds and removes converge per element

- **Parents:** ["defra.set_crdt"]
- **Scenarios:** ["mutation::update::crdt::set::set_add_remove_replace_and_readd"]

An update adds elements with `add: { <field>: [<elements>] }` and removes elements with `remove: { <field>: [<elements>] }`; duplicate elements in either list have one effect. Concurrent adds of different elements both remain, and a remove affects only the elements it names. Of a concurrent add and remove of the same element, the operation from the higher-priority block wins, with the operation ID breaking a priority tie. A later add can put a removed element back.

# `defra.set_crdt.errors`: Set declarations and operations refuse invalid input

- **Parents:** ["defra.set_crdt"]
- **Scenarios:** ["mutation::update::crdt::set::set_is_refused_on_a_scalar_field", "mutation::update::crdt::set::set_add_and_remove_take_lists", "mutation::update::crdt::set::non_set_fields_refuse_add_and_remove"]

Declaring `@crdt(type: set)` on a kind other than a supported non-null scalar array fails with `CRDT type set can't be assigned to field kind <kind>`; for a `String` field, the error is `CRDT type set can't be assigned to field kind String`. `add` or `remove` on a set takes a list, and any other value fails before the write with `` `add` on `tags` takes a list of elements `` or `` `remove` on `tags` takes a list of elements ``. A `LwwRegister` array field accepts neither operation: `add` fails with `LwwRegister fields do not support add`, and `remove` fails with `LwwRegister fields do not support remove`.
