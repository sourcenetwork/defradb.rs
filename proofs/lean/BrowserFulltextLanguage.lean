/-!
A name picks an analyzer. Native has all the analyzers; the browser only has
English. An unavailable analyzer must not be replaced with the wrong one.
Rust owners: fulltext::parse_language, english_fulltext::check_language and
FullTextIndex::{new, try_new, search_scored} in crates/engine/storage/src/index/.
-/
namespace BrowserFulltextLanguage

-- Distinguish a literal English name, a fallback name and a recognized non-English name.
inductive LanguageName where
  | english
  | alias
  | other

-- The analyzer is English or the specific non-English analyzer requested.
inductive Analyzer where
  | english
  | other

-- Native maps both kinds of English name to the same analyzer.
def nativeAnalyzer : LanguageName → Analyzer
  | .english | .alias => .english
  | .other => .other

-- The browser has the native analyzer exactly when it is English.
def browserAnalyzer (language : LanguageName) : Option Analyzer :=
  match nativeAnalyzer language with
  | .english => some .english
  | .other => none

-- When the browser can analyze a name, it uses the same analyzer as native.
theorem usesNativeAnalyzer (language : LanguageName) (actual : Analyzer)
    (available : browserAnalyzer language = some actual) : nativeAnalyzer language = actual := by
  cases language <;> cases available <;> rfl

-- Every name native treats as English works in the browser.
theorem englishNamesWork (language : LanguageName)
    (english : nativeAnalyzer language = .english) : browserAnalyzer language = some .english := by
  simp [browserAnalyzer, english]

-- A browser does not analyze a non-English index with a fallback tokenizer.
theorem browserRefusesOther : browserAnalyzer .other = none := rfl

end BrowserFulltextLanguage
