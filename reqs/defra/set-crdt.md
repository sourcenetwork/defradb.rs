# `defra.set_crdt`: Set CRDT fields

- **Parents:** ["defra"]

Rust-only set fields converge per element through last-write-wins add and remove operations. Go has no set CRDT, so the scenarios run on the Rust clients only.

# `defra.set_crdt.field`: A set is a non-null scalar array

- **Parents:** ["defra.set_crdt"]
- **Scenarios:** ["mutation::update::crdt::set::set_create_and_replace_sort_and_deduplicate", "mutation::update::crdt::set::a_null_set_holds_nothing_and_a_null_update_empties_it", "mutation::update::crdt::set::a_set_reads_in_value_order", "mutation::update::crdt::set::one_instant_written_with_two_offsets_is_one_element"]

`@crdt(type: set)` declares a set on `[Boolean!]`, `[Int!]`, `[Float64!]`, `[Float32!]`, `[String!]`, or `[DateTime!]`. A value is a list with each element once, in ascending order of value: `false` before `true`, numbers by value (`[10, -1, 3, -20]` reads `[-20, -1, 3, 10]`), strings by their text (`["b", "aa"]` reads `["aa", "b"]`), and times by the instant. A `DateTime` element is the instant: one written with two offsets is one element, read in UTC, and removing either spelling removes it. A create writes the initial set, and an update that gives the field a value replaces the set by adding elements it names and removing elements it omits. Duplicate initial or replacement elements have one effect. `null` is the empty set: a create with `null` holds no element and reads `[]`, as one with `[]` does, and an update with `null` removes every element.

The state keeps a winner for every element the field has ever held, removed ones included, so concurrent operations on it can be ordered; nothing prunes those removed elements, and each write decodes and re-encodes the whole state. A write therefore costs in proportion to the number of distinct elements the field has ever held, which suits short lists such as tags.

# `defra.set_crdt.merge`: Adds and removes converge per element

- **Parents:** ["defra.set_crdt"]
- **Scenarios:** ["mutation::update::crdt::set::set_add_remove_replace_and_readd", "net::simple::replicator::crdt::set::concurrent_adds_of_different_elements_both_remain", "net::simple::replicator::crdt::set::a_concurrent_add_and_remove_of_one_element_converge"]

An update adds elements with `add: { <field>: [<elements>] }` and removes elements with `remove: { <field>: [<elements>] }`; duplicate elements in either list have one effect. Concurrent adds of different elements both remain, and a remove affects only the elements it names. Of a concurrent add and remove of the same element, the operation from the higher-priority block wins, with the operation ID breaking a priority tie. A later add can put a removed element back.

# `defra.set_crdt.errors`: Set declarations and operations refuse invalid input

- **Parents:** ["defra.set_crdt"]
- **Scenarios:** ["mutation::update::crdt::set::set_is_refused_on_a_scalar_field", "mutation::update::crdt::set::set_add_and_remove_take_lists", "mutation::update::crdt::set::non_set_fields_refuse_add_and_remove"]

Declaring `@crdt(type: set)` on a kind other than a supported non-null scalar array fails with `CRDT type set can't be assigned to field kind <kind>`; for a `String` field, the error is `CRDT type set can't be assigned to field kind String`. A set field's value is a list of its element type or `null`; another value fails with `a set field takes a list of its element type, or null`, and a list of the wrong element type with `<field> takes a list of <type> values`. `add` or `remove` on a set takes a list, and any other value fails before the write with `` `add` on `tags` takes a list of elements `` or `` `remove` on `tags` takes a list of elements ``. A `LwwRegister` array field accepts neither operation: `add` fails with `LwwRegister fields do not support add`, and `remove` fails with `LwwRegister fields do not support remove`.
