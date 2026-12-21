//! Reject explicit YAML null tags attached to non-null scalar payloads.
//!
//! `serde-saphyr` treats any scalar carrying a null tag (`!!null`, `!null`,
//! `!<tag:yaml.org,2002:null>`, `!<tag:yaml.org,2002:!null>`) as `null`
//! regardless of its text, which would silently turn e.g. `types: !!null actor`
//! into an unrestricted empty list or `acp.node_owner: !!null did:key:...` into
//! `None`.

use serde_saphyr::granit_parser::{Event, Parser, ScalarStyle, Tag};

fn is_saphyr_null_tag(tag: &Tag) -> bool {
    tag.core_suffix() == Some("null")
        || tag.suffix_in_namespace("tag:yaml.org,2002:").as_deref() == Some("!null")
        || tag
            .suffix_in_namespace("!")
            .as_deref()
            .is_some_and(|suffix| matches!(suffix, "null" | "!null"))
}

/// Return an error message if `input` contains an explicit YAML null tag whose
/// scalar payload is not a valid YAML 1.2 plain null literal (`""`, `"~"`,
/// `"null"`, `"Null"`, `"NULL"`).
///
/// Kept as a single shared `#[cold]` helper so both `acp` and `cli` reuse one
/// `granit_parser::Parser<StrInput>` instantiation instead of duplicating it.
#[cold]
#[inline(never)]
pub fn malformed_null_tag_message(input: &str) -> Option<String> {
    if !input.contains('!') {
        return None;
    }
    for event in Parser::new_from_str(input) {
        let Ok((event, _)) = event else {
            // Let `serde-saphyr` report syntax errors with its normal formatting.
            return None;
        };
        if let Event::Scalar(value, style, _, Some(tag)) = event {
            if is_saphyr_null_tag(&tag)
                && !(matches!(style, ScalarStyle::Plain)
                    && matches!(value.as_ref(), "" | "~" | "null" | "Null" | "NULL"))
            {
                return Some(format!("invalid !!null scalar {value:?}"));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::malformed_null_tag_message;

    #[test]
    fn accepts_valid_null_tags_and_non_tag_bangs() {
        for yaml in [
            "!!null",
            "!!null ~",
            "!!null null",
            "!!null Null",
            "!!null NULL",
            "types: !!null\nother: value\n",
            "types: !!null # comment\nother: value\n",
            "description: \"!!null actor\"\n",
            "description: '!!null actor'\n",
            "description: hello !null world\n",
            "description: first\n  !!null actor\n",
            "# !!null actor\nname: ok\n",
            "description: |\n  !!null actor\n",
            "acp:\n  node_owner: !!null\n  node_enable: true\n",
            "acp:\n  node_owner: !!null ~\n",
            "- types: !!null\n  name: reader\n",
            "items:\n  - !!null\n  - next\n",
        ] {
            assert!(
                malformed_null_tag_message(yaml).is_none(),
                "expected valid for {yaml:?}"
            );
        }
    }

    #[test]
    fn rejects_malformed_null_tags_across_yaml_forms() {
        for yaml in [
            "types: !!null actor\n",
            "types: !null actor\n",
            "types: !!n%75ll actor\n",
            "types: !<tag:yaml.org,2002:null> actor\n",
            "types: !<tag:yaml.org,2002:!null> actor\n",
            "types: !!null \"null\"\n",
            "types: !!null ''\n",
            "types: !!null |-\n  null\n",
            "types: !!null null\n  actor\n",
            "types: !null\n  ---actor\n",
            "description: Bob's policy\ntypes: !!null actor\n",
            "%TAG !e! tag:yaml.org,2002:\n---\ntypes: !e!null actor\n",
            "%TAG !e! !\n---\ntypes: !e!null actor\n",
            "types: &a !!null actor\n",
            "types: !!null &a actor\n",
            "types: !!null\n  actor\n",
            "types:\n  !!null\n  actor\n",
            "[!!null actor]\n",
            "[!!null\n actor]\n",
            "{types: !!null actor}\n",
            "{!!null actor: value}\n",
            "!!null actor: value\n",
            "acp:\n  node_owner: !!null did:key:z6Mkexample\n",
            "acp:\n  node_owner: !null did:key:z6Mkexample\n",
        ] {
            assert!(
                malformed_null_tag_message(yaml).is_some(),
                "expected rejection for {yaml:?}"
            );
        }
    }
}
