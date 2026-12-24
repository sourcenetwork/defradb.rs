# `defra.acp.policy_language`: What a document access policy must look like

- **Parents:** ["defra.acp"]

A DAC policy is checked when it is added, before it is stored. Besides the checks on names, references and expressions every policy already had, every relation must declare its types (`defra.acp.policy_language.typed_relations`), and a policy must satisfy five constraints on how its relations are managed and on the permissions that carry finality, so that every node derives one answer from the same relationships. A policy that breaks one is refused, and nothing is stored. The refusal reads `failed to add policy with acp: invalid policy: <reason>. Type: <acp>, CreatorID: <identity>`, where the reason is the text each requirement below gives. A policy that uses none of the new permissions beyond the required `share`, `decrypt` and `finalize` (`defra.acp.policy_language.share_decrypt`, `defra.acp.policy_language.finalize`), whose relations declare their types and form a hierarchy, is accepted as before; its ID is derived from its signed genesis (`defra.acp.policy_store.genesis`). The node's own NAC policy is built in code and is not checked here.

In the texts below a relation or permission is written `<resource>.<name>`.

# `defra.acp.policy_language.typed_relations`: Every relation declares its types

- **Parents:** ["defra.acp.policy_language"]

Every relation a document policy declares in a resource names the subjects it accepts in `types`: `actor`, a resource of the policy, or `<resource>-><relation>`. A relation with no `types` is refused, before the constraints below are checked, with `relation '<resource>.<relation>' declares no types: every relation of a document policy must name the subjects it accepts (actor, a resource, or resource->relation)`. The policy's `actor` section declares no relations: the relationship log never gives an actor's relation a member, so a relation there is refused with `the actor resource may not declare relations`. The node's NAC policy is built in code and is not checked here.

# `defra.acp.policy_language.permission_userset`: A userset names a relation

- **Parents:** ["defra.acp.policy_language"]

A `<resource>-><name>` in a relation's `types` must name a relation `<resource>` declares, or `owner`. Naming one of its permissions instead is refused, once management is found to be a hierarchy (`defra.acp.policy_language.hierarchy`, which follows a userset of a permission through the permission's expression), with `relation '<resource>.<relation>' accepts '<resource>-><name>', a userset of a permission, which the relationship log cannot follow`: the relationship log decides membership from grants, and a permission has none.

# `defra.acp.policy_language.hierarchy`: Management is a hierarchy

- **Parents:** ["defra.acp.policy_language"]

Take every relation and permission of the policy as a node, with an edge from each relation to every relation that lists it under `manages` ("is managed by"), from each relation to every `<resource>-><relation>` its `types` name ("accepts"), and from each permission to every name its expression reads on its own resource, and through `<relation>-><name>` to `<name>` on every resource the relation admits ("reads"). `read` also reads `update` and `finalize` (`defra.acp.policy_language.implied_read`). Starting from any relation that manages a relation R and following edges of any kind, R must never be reached. A policy where it is reached is refused with `management is not a hierarchy: <path>`, where the path names each step from R back to R, each written `<a> is managed by <b>`, `<a> accepts <resource>-><relation>` or `<a> reads <b>`, separated by `, `. The smallest case, `group.admin` managing `group.member` and accepting `group->member`, reads `management is not a hierarchy: group.member is managed by group.admin, group.admin accepts group->member`. A relation that accepts a userset of itself on another object (nested groups) is accepted when nothing that manages it is reached that way.

# `defra.acp.policy_language.revisions`: Revisions form a hierarchy together

- **Parents:** ["defra.acp.policy_language"]

A new revision of a policy (`defra.acp.policy_store.publish_revision`) is checked alone, and then together with every revision it follows, back to the policy's first: the graph of `defra.acp.policy_language.hierarchy` is built from the edges of all of them joined, and must satisfy the same rule; and a relation that any of them treats as an authority relation (`defra.acp.policy_language.authority`) must satisfy the authority rules over the joined `manages` and `types`. A revision may add relations and edges; it may not reverse a dependency an earlier revision had, and may not let anyone but the owner grant a relation an earlier revision trusted for finality. The authority rule therefore holds on each revision and on the revisions joined. A revision that is a hierarchy alone but not together with the earlier ones is refused with `together with the earlier revisions of the policy: <reason>`, where the reason is that of the rule it breaks, and nothing is stored. The refusal reads `failed to publish a revision of policy <policy ID>: invalid policy: <reason>`.

# `defra.acp.policy_language.authority`: Authority relations are owner-only

- **Parents:** ["defra.acp.policy_language"]

A finality permission is `finalize`, the `create` of a resource's `collection` section, or a permission that a `create` arrow reads on the linked document's resource. An authority relation is a relation a finality permission reads (the relation an arrow follows to the linked document is not one: the new document's immutable field sets it). For each authority relation:

- no relation lists it under `manages`, so only the object's owner grants and revokes it. Otherwise the policy is refused with `authority relation '<relation>' (read by <reader>) must not be managed by another relation, but '<manager>' manages it`;
- its `types` name only `actor` and usersets `<resource>-><relation>` of a relation that no relation manages and whose `types` are actors only. Another type is refused with `authority relation '<relation>' (read by <reader>) must accept only actors and usersets of owner-only relations, but it accepts '<type>'`, and a userset of an unsuitable relation with `authority relation '<relation>' (read by <reader>) accepts '<type>', but '<target>' is managed by '<manager>'` or `... but '<target>' accepts subjects other than actors`.

`<reader>` is `<resource>.finalize`, `the collection create of '<resource>'`, or `<resource>.<permission>, which the collection create of '<resource>' reads`. That a userset granted an authority relation names an object of the same owner whose create is final is a property of a grant, checked when the grant is received, not when the policy is added.

# `defra.acp.policy_language.plain_finality`: Finality permissions are plain

- **Parents:** ["defra.acp.policy_language"]

`finalize`, and a permission a `create` arrow reads, must be a union of relations of their own resource: no difference, no intersection, no arrow, no name of another permission. Otherwise the policy is refused with `permission '<resource>.<name>' must be a union of relations of '<resource>': <why>`, where the why is `it uses difference`, `it uses intersection`, `it looks through another object with '<relation>-><name>'` or `'<name>' is a permission, not a relation`.

The `create` of a resource's `collection` section is absent, `"*"`, or a union or intersection, nested in any way, of terms that are each a relation of the resource (an authority relation granted on the collection) or an arrow `<relation>-><permission>`, whose relation's `types` are exactly one resource (the field the arrow follows) and whose permission is declared by that resource. Otherwise the policy is refused with `collection create of resource '<resource>' must be a union or intersection of relations and arrows: <why>`, where the why is `it uses difference`, `'<name>' is a permission, not a relation`, `'owner' cannot be named`, `arrow '<relation>-><permission>': '<relation>' is not a relation of '<resource>'`, `arrow '<relation>-><permission>': relation '<resource>.<relation>' must accept exactly one resource, the linked document's`, or `arrow '<relation>-><permission>': '<permission>' is not a permission of '<target>'`. A `create` that does not parse is refused with `collection create of resource '<resource>' is not a valid expression: <error>`. Any other permission (`read`, `update`) may use the whole expression language.

# `defra.acp.policy_language.usersets_in_policy`: Usersets stay inside the policy

- **Parents:** ["defra.acp.policy_language"]

A relation's `types` name only `actor`, a resource of the same policy, or `<resource>-><relation>` with a resource and a relation, a permission or `owner` of the same policy, so every userset names an object whose relationships are in the same policy. Another type is refused with the reason `invalid policy: unknown subject type '<type>'`. `actor:individual` is not a type, and is refused the same way (`unknown subject type 'actor:individual'`): a relation that accepts `actor` accepts every actor, and whether it may be granted to all actors at once is not a property of the relation. Nor is `"*"`: a relation does not accept any subject, so `"*"` in `types` is refused the same way (`unknown subject type '*'`), and every policy that is added can be judged by the relationship log.

# `defra.acp.policy_language.weak_create`: The `weak_create` of a collection section

- **Parents:** ["defra.acp.policy_language"]

A resource's `collection` section may carry `weak_create` beside `create`: who may create a document tentatively. It takes the shape `create` takes (relations, arrows, unions and intersections, no difference), and is refused with the texts of `defra.acp.policy_language.plain_finality` naming `collection weak_create` in place of `collection create`; a permission a `weak_create` arrow reads must be a union of relations, but its relations are not authority relations. Omitted, the collection has no tentative creates. An empty `weak_create` is refused with `collection weak_create of resource '<resource>' must not be empty: omit it to have no tentative creates`, and `"*"` with `collection weak_create of resource '<resource>' cannot be "*": omit create, or write "*" there, to let anyone create`. A policy with a `weak_create` is a different text, so its genesis and its ID differ from the same policy without it.

# `defra.acp.policy_language.finalize`: `finalize` is a required permission

- **Parents:** ["defra.acp.policy_language"]
- **Scenarios:** ["acp::dac::policy_language::specification::a_resource_without_finalize_is_refused", "acp::dac::policy_language::specification::a_collection_on_a_resource_without_finalize_is_refused"]

A document resource declares a `finalize` permission, a union of relations (`defra.acp.policy_language.plain_finality`) whose relations are authority relations (`defra.acp.policy_language.authority`). Declared with no expression, the document's owner is its only finalizer, which is what leaving it out meant when it was optional. `finalize` is a required permission, as `read`, `update`, `delete`, `share` and `decrypt` are (`defra.acp.policy_language.share_decrypt`): linking a collection to a resource that lacks it is refused, and nothing is stored, with `resource is missing required permission on policy. PolicyID: <policyID>, ResourceName: <resource>, Permission: finalize: declare it on the resource, with no expression to keep what omitting it meant: only the owner finalizes`, once the other five are present; under `spec: defra` every resource declares it when the policy is published (`defra.acp.policy_language.spec_defra`). A policy without that specification may leave it out of a resource no collection is linked to, such as a group; that resource's `finalize` is then its owner's alone. No other permission is required. Requiring it changes no holder: `finalize` declared with no expression and `finalize` left out of a group are both the owner's alone, and nothing implies `finalize`. A permission named `create` or `weak_create` in a resource's `permissions` list is an ordinary permission: the creation permissions are those of the `collection` section.

# `defra.acp.policy_language.spec_defra`: `spec: defra` asks every resource for the document permissions

- **Parents:** ["defra.acp.policy_language"]

A policy whose `spec` is `defra`, in any letter case, declares `read`, `update`, `delete`, `share`, `decrypt` and `finalize` as permissions on every resource it has, groups and other resources no collection is linked to included: the permissions a resource needs before a collection can be linked to it (`go.acp.dac.link.bad-policy`, `defra.acp.policy_language.share_decrypt`, `defra.acp.policy_language.finalize`). A resource that lacks one is refused when the policy is added, or a revision of it is published, and nothing is stored. A missing `read`, `update` or `delete` is refused with ``resource `<resource>`: specification Defra requires the permission `<permission>` ``, and a missing `share` or `decrypt` with ``resource `<resource>`: specification Defra requires the permission `<permission>`: declare it on the resource, with the same expression as `read` to keep what omitting it meant``, and a missing `finalize` with ``resource `<resource>`: specification Defra requires the permission `finalize`: declare it on the resource, with no expression to keep what omitting it meant: only the owner finalizes``. A relation of that name does not count. The specification changes no permission: what each permission grants is the same as in the policy without it. Go's `spec: defra`, which asked for `read` and `write` and let `write` read, is gone: a policy with only `read` and `write` is refused for its missing `update`.

# `defra.acp.policy_language.evaluable`: The permission engine can evaluate the policy

- **Parents:** ["defra.acp.policy_language"]

A policy, or a revision of one, is refused when the permission engine cannot evaluate it once `read`, `share` and `decrypt` are joined as `defra.acp.policy_language.share_decrypt` joins them, and nothing is stored. Where the relationship log and the permission engine would answer such a policy differently, the policy is not taken:

- a relation named `read`, `update`, `delete`, `finalize`, `share` or `decrypt`, which every document has as a permission, is refused with `relation '<resource>.<relation>' is named like a permission of every document: read, update, delete, finalize, share and decrypt are permissions, never relations`;
- a permission that, once those are joined, excludes something that depends on itself, such as `read: reader - parent->share` with `share: reader` (`share` holds whoever holds `read`), is refused with `the policy has no model the permission engine can evaluate, with read, share and decrypt joined as the closure joins them: <reasons>`, the reasons `; `-separated, here `non-stratified negation: `note.read` depends negatively on `note.share` within a cycle`;
- an arrow that reads a relation of the linked document instead of a permission (`team->member`, with `member` a relation of the team) is refused with the same text, here with the reason `duplicate relation `group.member``. An arrow to the linked document's `owner` (`parent->owner`) is accepted.

# `defra.acp.policy_language.delete_owner_only`: `delete` carries no expression

- **Parents:** ["defra.acp.policy_language"]

Only a document's owner deletes it (`defra.acp.documents.delete_by_owner`), so a resource's `delete` permission grants nothing to anyone else. A resource that declares `delete` gives it no expression: the owner holds every permission (`defra.acp.policy_language.owner_holds_all`), and `owner` is reserved, in `delete` as in every other expression. An expression is refused when the policy is added, or a revision of it is published, and nothing is stored: one that names `owner` as every other reference to `owner` is, with ``permission cannot reference `owner` relation``, and any other with `the delete permission of resource '<resource>' must have no expression: only a document's owner deletes it (found "<expression>")`. `delete` is a required permission of a document resource: linking a collection to a resource that does not declare it is refused (`go.acp.dac.link.bad-policy`), and a `spec: defra` policy declares it on every resource (`defra.acp.policy_language.spec_defra`). A policy without that specification may leave it out of a resource no collection is linked to.

# `defra.acp.policy_language.implied_read`: `update` and `finalize` imply `read`

- **Parents:** ["defra.acp.policy_language"]

Whoever holds `update` or `finalize` on a document reads it: a resource's `read` is joined by union to its `update` and its `finalize`, when it declares them. An actor granted only a relation that `update` reads, or only one that `finalize` reads, gets the document from a query; an actor granted neither does not.

# `defra.acp.policy_language.share_decrypt`: `share` and `decrypt` say where a document goes

- **Parents:** ["defra.acp.policy_language"]
- **Scenarios:** ["closure::unexpressed_share_and_decrypt_hold_the_closure", "closure::named_share_and_decrypt_are_joined_by_the_closure", "closure::losing_read_keeps_a_share_held_another_way", "acp::dac::p2p::share::share_and_decrypt_as_read_send_a_note_to_its_readers"]

A document resource declares a `share` permission, the nodes a document's blocks may be sent to, and a `decrypt` permission, the nodes a document's key may be handed to, each with any expression an ordinary permission takes. Both are required permissions, as `read`, `update`, `delete` and `finalize` are: linking a collection to a resource that lacks one is refused, and nothing is stored, with `resource is missing required permission on policy. PolicyID: <policyID>, ResourceName: <resource>, Permission: <permission>: declare it on the resource, with the same expression as `read` to keep what omitting it meant`, the first of `share` and `decrypt` missing once `read`, `update` and `delete` are present; under `spec: defra` every resource declares both when the policy is published (`defra.acp.policy_language.spec_defra`). A policy without that specification may leave them out of a resource no collection is linked to, such as a group; such a resource's `share` and `decrypt` are then held through the closure alone, which gives them exactly to its owner and to whoever holds its `read`, `update` or `finalize`. `share` and `decrypt` given the same expression as `read` mean what a resource that could leave them out meant: they are held by whoever holds `read`. Whatever their expressions say, whoever holds `decrypt` or `finalize` holds `share`, and whoever holds `update` or `read` holds `decrypt` (every identity being a node's); so `share` always includes the readers, writers and finalizers, and a relay granted only `share` holds neither `read` nor `decrypt`. The owner holds both. These rules are applied when a permission is evaluated, never written into the policy, so the policy's text, its genesis and its ID are what its owner wrote. `decrypt` gates nothing yet.

# `defra.acp.policy_language.owner_holds_all`: The owner holds every permission

- **Parents:** ["defra.acp.policy_language"]

A document's owner holds every permission its resource declares, `finalize` included: each permission's expression is joined to `owner` by union, and a permission without an expression is the owner's alone. So the owner of a linked document holds the permission a `create` arrow reads on it without a grant: the owner of an author may create a book under `create: author->publish`, and that create is final when the author's create is. The owner of a collection has no implicit right to create documents in it: a `create` that names relations admits the owner only once the owner is granted one of them. Because the owner is joined to every permission, `owner` is a reserved name: a resource may not declare a relation or permission named `owner`, and no expression names it (`delete` included, `defra.acp.policy_language.delete_owner_only`); `<relation>->owner`, the owner of another object, and the userset `<resource>->owner` in `types` name it legitimately.

# `defra.acp.create_gate.weak_create`: A create admitted by `weak_create`

- **Parents:** ["defra.acp.create_gate"]

In a gated collection (`defra.acp.create_gate`), a create is admitted when either `create` or `weak_create` admits it, each decided as `defra.acp.create_gate` decides `create`. A create neither admits is refused as before. Whether the create is final or tentative makes no difference to whether it is stored yet. A relation term of `create` or `weak_create` (a relation granted on the collection itself) admits nobody yet: the collection has no object of its own to grant it on.
