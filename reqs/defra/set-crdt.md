# `defra.set_crdt`: Set CRDT fields

- **Parents:** ["defra"]

Rust-only set fields converge per element through last-write-wins add and remove operations. Go has no set CRDT, so the scenarios run on the Rust clients only.

# `defra.set_crdt.field`: A set is a non-null scalar array

- **Parents:** ["defra.set_crdt"]
- **Scenarios:** ["mutation::update::crdt::set::set_create_and_replace_sort_and_deduplicate", "mutation::update::crdt::set::set_upsert_create_sorts_and_deduplicates", "mutation::update::crdt::set::a_null_set_holds_nothing_and_a_null_update_empties_it", "mutation::update::crdt::set::a_set_reads_in_value_order", "mutation::update::crdt::set::one_instant_written_with_two_offsets_is_one_element", "mutation::update::crdt::set::a_signed_year_set_value_can_be_removed_using_its_utc_read", "mutation::update::crdt::set::a_set_left_out_of_the_create_reads_null", "net::simple::replicator::crdt::set::a_null_set_create_replicates_as_null"]

`@crdt(type: set)` declares a set on `[Boolean!]`, `[Int!]`, `[Float64!]`, `[Float32!]`, `[String!]`, or `[DateTime!]`. A value is a list with each element once, in ascending order of value: `false` before `true`, numbers by value (`[10, -1, 3, -20]` reads `[-20, -1, 3, 10]`), strings by their text (`["b", "aa"]` reads `["aa", "b"]`), and times by the instant. A `DateTime` element is the instant: one written with two offsets is one element, read in UTC, and removing either spelling removes it. A create writes the initial set and returns that stored set, after duplicates and value ordering, and an update that gives the field a value replaces the set: it adds every element it names, those already present included, and removes the elements it omits that its writer reads as present. A replacement writes even when it names exactly the set its writer reads. Duplicate initial or replacement elements have one effect. A create with `null`, or one that leaves the field out, writes no set and reads `null`, as an unwritten text or JSON field does; a create with `[]` reads `[]`. An update with `null` removes every element and the set reads `[]`.

The state keeps a winner for every element the field has ever held, removed ones included, so concurrent operations on it can be ordered; nothing prunes those removed elements, and each write decodes and re-encodes the whole state. An operation is recorded by a 32-byte digest of its priority, its parents and its data, not by its payload, so a removed element's tombstone holds 32 bytes whatever the write that removed it carried. A write therefore costs in proportion to the number of distinct elements the field has ever held, which suits short lists such as tags.

# `defra.set_crdt.merge`: Adds and removes converge per element

- **Parents:** ["defra.set_crdt"]
- **Scenarios:** ["mutation::update::crdt::set::set_add_remove_replace_and_readd", "net::simple::replicator::crdt::set::concurrent_adds_of_different_elements_both_remain", "net::simple::replicator::crdt::set::a_concurrent_add_and_remove_of_one_element_converge", "net::simple::replicator::crdt::set::a_replacement_wins_against_an_older_remove_of_an_element_it_keeps", "field_contract::a_set_operand_never_reads_the_causal_past"]

An update adds elements with `add: { <field>: [<elements>] }` and removes elements with `remove: { <field>: [<elements>] }`; duplicate elements in either list have one effect. Concurrent adds of different elements both remain, and a remove affects only the elements it names. Of a concurrent add and remove of the same element, the operation from the higher-priority block wins; at equal priority the add wins over the remove, and the operation ID, a digest of the block, breaks a tie between two operations of the same kind. A later add can put a removed element back. A replacement counts as an add of each element it names, so it wins against a concurrent remove of one of them from a lower-priority block, as an add would, even when its writer already read the element as present.

# `defra.set_crdt.errors`: Set declarations and operations refuse invalid input

- **Parents:** ["defra.set_crdt"]
- **Scenarios:** ["mutation::update::crdt::set::set_is_refused_on_a_scalar_field", "mutation::update::crdt::set::set_add_and_remove_take_lists", "mutation::update::crdt::set::non_set_fields_refuse_add_and_remove", "mutation::update::crdt::set::set_values_take_a_list_of_the_declared_element_type_or_null", "mutation::update::crdt::set::set_values_take_elements_of_the_declared_type"]

Declaring `@crdt(type: set)` on a kind other than a supported non-null scalar array fails with `CRDT type set can't be assigned to field kind <kind>`; for a `String` field, the error is `CRDT type set can't be assigned to field kind String`. A set field's value is a list of its element type or `null`; another value fails with `a set field takes a list of its element type, or null`, and a list of the wrong element type with `<field> takes a list of <type> values`. `add` or `remove` on a set takes a list, and any other value fails before the write with `` `add` on `tags` takes a list of elements `` or `` `remove` on `tags` takes a list of elements ``. A `LwwRegister` array field accepts neither operation: `add` fails with `LwwRegister fields do not support add`, and `remove` fails with `LwwRegister fields do not support remove`.
