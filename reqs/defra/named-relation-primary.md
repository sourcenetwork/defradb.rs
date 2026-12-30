# `defra.collection_version.define.relation_primary`: Each one-to-one relation has its own primary

- **Parents:** ["go.collection_version.define"]
- **Scenarios:** ["collection_version::one_one::each_relation_needs_its_own_primary", "collection_version::one_one::two_relations_can_choose_opposite_primaries"]

When two different types declare singular fields pointing to each other with the same relation name, exactly one of those fields must carry `@primary`. This applies to each pair independently, including an unnamed pair. The order of the fields does not matter. A missing primary reports `relation missing field. Object: <type>, RelationName: <name>` for each side; two primaries report `relation can only have a single field set as primary`. A list, a self-reference or a field with a different relation name is not the opposite side of such a pair.
