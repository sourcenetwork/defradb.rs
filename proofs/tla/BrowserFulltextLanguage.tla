----------------------- MODULE BrowserFulltextLanguage -----------------------
\* A client creates an index, searches its postings, or uses an existing collection.
\* A missing analyzer stops creation and search, not ordinary collection access.
\* Rust owners: english_fulltext::check_language and FullTextIndex::{new, try_new, search_scored}.
\* GraphQL reports missing analyzers through nested_fulltext::check_fulltext_analyzer.

\* Red runs turn off one protection at a time.
CONSTANTS EnforceLanguage, AcceptAlias, KeepCollectionUsable

\* Remember who asked, the name, the operation, and its answer.
VARIABLES build, language, operation, result

\* Start with any request that has not yet received an answer.
Init ==
    \* Either kind of build can receive a request.
    /\ build \in {"native", "browser"}
    \* An alias is any name that falls back to English on native.
    /\ language \in {"english", "alias", "other"}
    \* Ordinary access includes reading, writing and removing the index.
    /\ operation \in {"create", "search", "ordinary"}
    \* Nobody has answered yet.
    /\ result = "pending"

\* Only browser requests for a recognized non-English language lack an analyzer.
Unavailable == build = "browser" /\ language = "other"

\* Answer once, without changing what the client asked for.
Answer ==
    \* Do not answer an already completed request again.
    /\ result = "pending"
    \* Refuse unavailable analysis, not access to the collection itself.
    /\ result' = IF (EnforceLanguage /\ Unavailable
                      /\ (operation # "ordinary" \/ ~KeepCollectionUsable))
                    \/ (~AcceptAlias /\ build = "browser" /\ language = "alias")
                 THEN "error" ELSE "ok"
    \* The request stays the same.
    /\ UNCHANGED <<build, language, operation>>

\* An answered request stays answered.
Done ==
    \* Wait only once there is an answer.
    /\ result # "pending"
    \* Keep the request and answer intact.
    /\ UNCHANGED <<build, language, operation, result>>

\* Either answer the request or keep the answer.
Next == Answer \/ Done

\* The browser never creates or searches an index without its analyzer.
BrowserUsesSupportedLanguage ==
    (Unavailable /\ operation # "ordinary") => result # "ok"

\* Every supported name, including aliases, works on both builds.
SupportedLanguageWorks == ~Unavailable => result # "error"

\* An existing index never blocks ordinary use of the collection.
CollectionStaysUsable == operation = "ordinary" => result # "error"
=============================================================================
