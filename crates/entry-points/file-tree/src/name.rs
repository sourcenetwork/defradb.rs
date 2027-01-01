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
        if step.is_empty() {
            return Err(Error::NotAPath(path.to_string()));
        }
        check(step)?;
        out.push(step);
    }
    Ok(out)
}

/// Where a path begins, an entry's ID or the top, and the steps from there.
pub(crate) fn start(path: &str) -> Result<(Option<&str>, Vec<&str>)> {
    if !path.starts_with(PREFIX) {
        return Ok((None, steps(path)?));
    }
    let Some(slash) = path.find('/') else {
        return Ok((Some(path), Vec::new()));
    };
    match steps(&path[slash..]) {
        Ok(steps) => Ok((Some(&path[..slash]), steps)),
        Err(Error::NotAPath(_)) => Err(Error::NotAPath(path.to_string())),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.tree.shape")]
    fn check_refuses_what_can_not_be_a_name() {
        for refused in ["", ".", "..", "a/b", "a\0b"] {
            assert!(matches!(check(refused), Err(Error::NotAName(name)) if name == refused));
        }
        for allowed in ["talk.wav", ".env", "a b"] {
            assert!(check(allowed).is_ok());
        }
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
        assert!(matches!(steps("/music/talk.wav"), Ok(steps) if steps == ["music", "talk.wav"]));
        assert!(matches!(steps("/"), Ok(steps) if steps.is_empty()));
        assert!(matches!(steps("/music/"), Ok(steps) if steps == ["music"]));
        assert!(matches!(steps("/music"), Ok(steps) if steps == ["music"]));
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.path")]
    fn steps_refuses_what_is_not_a_path() {
        for refused in ["music", "", "//", "/music//talk"] {
            assert!(matches!(steps(refused), Err(Error::NotAPath(path)) if path == refused));
        }
        for (refused, step) in [("/./talk", "."), ("/../talk", ".."), ("/a\0b", "a\0b")] {
            assert!(matches!(steps(refused), Err(Error::NotAName(name)) if name == step));
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.path")]
    fn start_reads_where_a_path_begins() {
        assert!(matches!(start("/a/b"), Ok((None, steps)) if steps == ["a", "b"]));
        assert!(matches!(start("bae-1"), Ok((Some("bae-1"), steps)) if steps.is_empty()));
        assert!(matches!(start("bae-1/x/y"), Ok((Some("bae-1"), steps)) if steps == ["x", "y"]));
        assert!(matches!(start("bae-1/"), Ok((Some("bae-1"), steps)) if steps.is_empty()));
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.path")]
    fn start_refuses_what_is_not_a_path() {
        for refused in ["bae-1//x", "music"] {
            assert!(matches!(start(refused), Err(Error::NotAPath(path)) if path == refused));
        }
    }
}
