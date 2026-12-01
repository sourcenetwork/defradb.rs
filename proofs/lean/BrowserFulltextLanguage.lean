/-!
A full-text index asks for one of the languages native builds already support.
The browser ships an English analyzer. A browser index using another language
must never open with a different analyzer.

Rust owner: crates/engine/storage/src/index/fulltext.rs, FullTextIndex::try_new.
-/
namespace BrowserFulltextLanguage

-- The language name is recognized by the native tokenizer.
inductive Language where
  | english
  | other

-- A browser can open an English index. Native can open either kind.
def openIndex (browser : Bool) (language : Language) : Option Language :=
  match browser, language with
  | true, .other => none
  | _, language => some language

-- Opening an index always uses the language it requested.
theorem usesRequestedLanguage (browser : Bool) (language actual : Language)
    (opened : openIndex browser language = some actual) : language = actual := by
  cases browser <;> cases language <;> cases opened <;> rfl

-- English opens on every build.
theorem englishOpens (browser : Bool) :
    openIndex browser .english = some .english := by
  cases browser <;> rfl

-- The browser refuses an index with an unavailable analyzer.
theorem browserRefusesOther : openIndex true .other = none := rfl

-- Native preserves the requested analyzer.
theorem nativeOpens (language : Language) :
    openIndex false language = some language := by
  cases language <;> rfl

end BrowserFulltextLanguage
