----------------------- MODULE BrowserFulltextLanguage -----------------------
\* A client opens a full-text index for a language supported by native builds.
\* Both can open English. The browser must refuse a language it cannot analyze.
\* Rust owner: crates/engine/storage/src/index/fulltext.rs, FullTextIndex::try_new.
EXTENDS TLC

\* The red run disables the language check.
CONSTANT EnforceLanguage

\* Each state records the build, requested language and result of opening.
VARIABLES build, language, result

\* Start with either build and one of the two classes of language name.
Init ==
    \* Pick the build that received the request.
    /\ build \in {"native", "browser"}
    \* Pick whether the request names English or another language.
    /\ language \in {"english", "other"}
    \* The request has not been answered yet.
    /\ result = "pending"

\* Open the index if its analyzer is available, or return an error.
Open ==
    \* Answer the request once.
    /\ result = "pending"
    \* The check rejects an unavailable analyzer before the index opens.
    /\ result' = IF EnforceLanguage /\ build = "browser" /\ language = "other"
                 THEN "error" ELSE "opened"
    \* Answering never rewrites the request.
    /\ UNCHANGED <<build, language>>

\* After opening or rejecting the index, there is no more work.
Done ==
    \* Wait only after returning the result.
    /\ result # "pending"
    \* Keep the request and the answer intact.
    /\ UNCHANGED <<build, language, result>>

\* One request runs to completion and then leaves the result in place.
Next == Open \/ Done

\* No browser index opens without its requested analyzer.
BrowserUsesSupportedLanguage ==
    (build = "browser" /\ result = "opened") => language = "english"

\* Native indexes and English browser indexes always have an analyzer.
SupportedLanguageOpens ==
    result = "error" => (build = "browser" /\ language = "other")
=============================================================================
