------------------------ MODULE SubscriptionPlainRefusal ------------------------
\* THE STORY. A client sends a "subscription { ... }" document. It may ask for a
\* live stream (SSE) or send it as an ordinary request (plain), through the HTTP
\* API, the CLI, or the embedded node. The server answers with one error or, for
\* a good subscription, a stream (or "send me over SSE" if the request was plain).
\* Two rules must hold whatever the client asked for:
\*   1. A subscription whose root is something no subscription serves (a total
\*      like COUNT, _cursor, _join, SIMILARITY, an encrypted collection) gets the
\*      error `Cannot query field "<field>" on type "Subscription".` It must not
\*      be told to "use SSE", and must not be told the field is missing from
\*      "Query".
\*   2. A document that expands to several root fields gets the root-count error,
\*      unless one of them is an unsupported root: then, as in Go, it gets that
\*      field's Subscription error, because fields are checked before counted.
\* Rust: crates/engine/query/src/query_parse/parser.rs parse_request_document, check_subscription_roots;
\* crates/engine/query/src/subscription/root_fields.rs check_subscription_root.
EXTENDS Naturals
\* Bypass names the one check a RED run switches off ("none" keeps all of them):
\* "transport" lets a plain request reach the SSE check before the root check;
\* "order" lets the root-count check run before the unsupported-root check.
CONSTANT Bypass
\* The kind of root the document has, how it was sent, and what the server said.
VARIABLES root, transport, answer
\* The root kinds a client can send.
\* "supported" is a collection or _commits; "unsupported" is one field no
\* subscription serves; "multiple" has several supported fields;
\* "multipleWithUnsupported" has several fields and one is an unsupported one.
Roots == {"supported", "unsupported", "multiple", "multipleWithUnsupported"}
\* Before the server looks, any root kind may arrive over either transport.
Init == /\ root \in Roots
        /\ transport \in {"sse", "plain"}
        \* Nothing has been answered yet.
        /\ answer = "none"
\* The server answers once. Each branch is one rule from the story.
Respond == /\ answer = "none"
           /\ answer' =
                \* Several supported fields: the root-count error.
                IF root = "multiple" THEN "count"
                \* Several fields with an unsupported one: its field error, unless the
                \* order bug counts first and reports only the root count.
                ELSE IF root = "multipleWithUnsupported"
                  THEN IF Bypass = "order" THEN "count" ELSE "field"
                \* One unsupported field: the Subscription field error, unless the
                \* transport bug lets a plain request reach the SSE check first.
                ELSE IF root = "unsupported"
                  THEN IF Bypass = "transport" /\ transport = "plain"
                         THEN "needsSse" ELSE "field"
                \* A good subscription streams over SSE and is told to use SSE otherwise.
                ELSE IF transport = "sse" THEN "stream" ELSE "needsSse"
           /\ UNCHANGED <<root, transport>>
\* The whole run: pick a request, then the server answers once.
Spec == Init /\ [][Respond]_<<root, transport, answer>>
\* PROMISE: an unsupported root, alone or among several, always gets the
\* Subscription field error, whatever the transport.
INV_FieldError == root \in {"unsupported", "multipleWithUnsupported"} => answer \in {"none", "field"}
\* PROMISE: several supported fields always get the root-count error.
INV_CountError == root = "multiple" => answer \in {"none", "count"}
\* PROMISE: a good subscription streams over SSE and asks a plain request to use SSE.
INV_ValidNeedsSse == root = "supported" =>
                       answer \in {"none", IF transport = "sse" THEN "stream" ELSE "needsSse"}
=============================================================================
