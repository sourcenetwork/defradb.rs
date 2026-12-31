//! What names and paths may be, and how a name is shown when another entry has it too.

use crate::error::{Error, Result};

const PREFIX: &str = "bae-";

/// Refuses what can not be a name.
pub fn check(name: &str) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
        return Err(Error::NotAName(name.to_string()));
    }
    Ok(())
}

/// The name an entry is shown by when another of its folder has the same one:
/// `talk.wav` becomes `talk (1a2b3c4d).wav`.
pub fn apart(name: &str, id: &str) -> String {
    let rest = id.strip_prefix(PREFIX).unwrap_or(id);
    let short: String = rest.chars().take(8).collect();
    let suffix = format!(" ({short})");
    match name.rfind('.') {
        Some(dot) if dot > 0 => format!("{}{}{}", &name[..dot], suffix, &name[dot..]),
        _ => format!("{name}{suffix}"),
    }
}

/// The name a shown name was made from, when it was made apart.
pub(crate) fn stored(shown: &str) -> Option<String> {
    let (base, ending) = match shown.rfind('.') {
        Some(dot) if dot > 0 => (&shown[..dot], &shown[dot..]),
        _ => (shown, ""),
    };
    let open = base.rfind(" (")?;
    let suffix = base[open + 2..].strip_suffix(')')?;
    if suffix.chars().count() > 8 || suffix.contains(['(', '.']) {
        return None;
    }
    let stem = &base[..open];
    (!stem.is_empty()).then(|| format!("{stem}{ending}"))
}

/// The steps of `/music/talk.wav`: `music`, `talk.wav`. `/` has none.
pub fn steps(path: &str) -> Result<Vec<&str>> {
    let Some(rest) = path.strip_prefix('/') else {
        return Err(Error::NotAPath(path.to_string()));
    };
    if rest.is_empty() {
        return Ok(Vec::new());
    }
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.is_empty() {
        return Err(Error::NotAPath(path.to_string()));
    }
    let mut out = Vec::new();
    for step in rest.split('/') {
        if step.is_empty() || check(step).is_err() {
            return Err(Error::NotAPath(path.to_string()));
        }
        out.push(step);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.tree.shape")]
    fn check_refuses_what_can_not_be_a_name() {
        assert_eq!(check(""), Err(Error::NotAName(String::new())));
        assert_eq!(check("."), Err(Error::NotAName(".".to_string())));
        assert_eq!(check(".."), Err(Error::NotAName("..".to_string())));
        assert_eq!(check("a/b"), Err(Error::NotAName("a/b".to_string())));
        assert_eq!(check("a\0b"), Err(Error::NotAName("a\0b".to_string())));
        assert_eq!(check("talk.wav"), Ok(()));
        assert_eq!(check(".env"), Ok(()));
        assert_eq!(check("a b"), Ok(()));
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.apart")]
    fn apart_puts_the_short_id_before_the_last_dot() {
        assert_eq!(apart("talk.wav", "bae-1a2b3c4d5e6f"), "talk (1a2b3c4d).wav");
        assert_eq!(apart("a.b.c", "bae-1a2b3c4d"), "a.b (1a2b3c4d).c");
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.apart")]
    fn apart_goes_at_the_end_with_no_dot_or_a_leading_one() {
        assert_eq!(apart(".env", "bae-1a2b3c4d"), ".env (1a2b3c4d)");
        assert_eq!(apart("Makefile", "bae-1a2b3c4d"), "Makefile (1a2b3c4d)");
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.apart")]
    fn apart_takes_what_id_has_after_its_prefix() {
        assert_eq!(apart("f", "1a2b3c4d"), "f (1a2b3c4d)");
        assert_eq!(apart("f", "bae-12"), "f (12)");
        assert_eq!(apart("f", "bae-"), "f ()");
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.apart")]
    fn apart_cuts_on_a_char_border() {
        assert_eq!(apart("f", "bae-ééééé"), "f (ééééé)");
        let cut = apart("f", "bae-éééééééééé");
        assert_eq!(cut, "f (éééééééé)");
        assert_eq!(cut.chars().count(), "f ()".chars().count() + 8);
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.apart")]
    fn stored_reverses_apart() {
        let ids = [
            "bae-1a2b3c4d5e6f",
            "bae-1a2b3c4d",
            "bae-12",
            "bae-",
            "bae-ééééé",
            "bae-éééééééééé",
        ];
        for name in [
            "talk.wav",
            "a.b.c",
            ".env",
            "Makefile",
            "f",
            "a.b (c)",
            "notes (old).txt",
            "a.",
        ] {
            for id in ids {
                assert_eq!(stored(&apart(name, id)), Some(name.to_string()));
            }
        }
        assert_eq!(stored("talk.wav"), None);
        assert_eq!(stored("talk (1a2b.c3d4).wav"), None);
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.path")]
    fn steps_splits_a_path() {
        assert_eq!(steps("/music/talk.wav"), Ok(vec!["music", "talk.wav"]));
        assert_eq!(steps("/"), Ok(Vec::new()));
        assert_eq!(steps("/music/"), Ok(vec!["music"]));
        assert_eq!(steps("/music"), Ok(vec!["music"]));
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.path")]
    fn steps_refuses_what_is_not_a_path() {
        assert_eq!(steps("music"), Err(Error::NotAPath("music".to_string())));
        assert_eq!(steps(""), Err(Error::NotAPath(String::new())));
        assert_eq!(steps("//"), Err(Error::NotAPath("//".to_string())));
        assert_eq!(
            steps("/music//talk"),
            Err(Error::NotAPath("/music//talk".to_string()))
        );
        assert_eq!(
            steps("/./talk"),
            Err(Error::NotAPath("/./talk".to_string()))
        );
        assert_eq!(
            steps("/../talk"),
            Err(Error::NotAPath("/../talk".to_string()))
        );
        assert_eq!(steps("/a\0b"), Err(Error::NotAPath("/a\0b".to_string())));
    }
}
