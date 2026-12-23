//! Temporary: defradb.rs's policy rules against acp.rs's port of them
//! (`acp::defra`), on every policy text in the repository. Each case is read
//! and checked by both, as a genesis or as a revision of the texts before
//! it, and both must give the same accept or refuse and, when both accept,
//! the same `relationship_log::Revision`. A difference fails the test unless
//! the allow-list in [`known`] names it, with both outcomes and the question
//! it belongs to; an entry that no longer matches fails it too.
//!
//! Step 3 of `design/20-acp-rs-move.md` in the acp1.5 workspace adds this
//! module, step 4 empties its allow-list, and step 6 deletes it with the
//! `acp-rs` dev-dependency.

mod corpus;
mod known;

use std::collections::BTreeMap;
use std::fmt;

use acp::policy_shape;
use acp::policy_yaml::{self, ParsedPolicy};
use relationship_log::Revision;

/// What one side makes of a case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The text, or a text before it, is refused, with the reason.
    Refused(String),
    /// Accepted for publishing, and lowered to this revision.
    Accepted(Revision),
    /// Accepted for publishing, but not lowered, with the reason.
    NotLowered(String),
}

impl Outcome {
    /// The outcome without its details, as the allow-list states it.
    pub fn summary(&self) -> Summary {
        match self {
            Self::Refused(_) => Summary::Refused,
            Self::Accepted(_) => Summary::Accepted,
            Self::NotLowered(_) => Summary::NotLowered,
        }
    }

    fn detail(&self) -> String {
        match self {
            Self::Refused(reason) | Self::NotLowered(reason) => reason.clone(),
            Self::Accepted(_) => String::new(),
        }
    }
}

/// An [`Outcome`] without its details.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Summary {
    Refused,
    Accepted,
    NotLowered,
    /// Both accept and lower, to different revisions.
    OtherRevision,
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Refused => "refused",
            Self::Accepted => "accepted",
            Self::NotLowered => "accepted, not lowered",
            Self::OtherRevision => "accepted, another revision",
        })
    }
}

/// defradb.rs's own path: `access::dac::parse` (duplicate keys, the YAML,
/// a name, the expressions), `build_policy` as a publish runs it, then
/// `check_revision` against the texts before, then `management_revision`.
fn defradb(texts: &[String]) -> Outcome {
    let parse = |text: &str| -> Result<ParsedPolicy, String> {
        policy_yaml::check_duplicate_yaml_keys(text).map_err(|e| e.to_string())?;
        let parsed = policy_yaml::parse_policy_yaml(text).map_err(|e| e.to_string())?;
        if parsed.name.is_empty() {
            return Err("name required".to_owned());
        }
        policy_yaml::validate_policy_expressions(&parsed).map_err(|e| e.to_string())?;
        Ok(parsed)
    };
    let (revision, earlier) = texts.split_last().unwrap();
    let mut parsed_earlier = Vec::new();
    for text in earlier {
        match parse(text) {
            Ok(parsed) => parsed_earlier.push(parsed),
            Err(error) => return Outcome::Refused(format!("an earlier revision: {error}")),
        }
    }
    let parsed = match parse(revision) {
        Ok(parsed) => parsed,
        Err(error) => return Outcome::Refused(error),
    };
    if let Err(error) = policy_yaml::build_parsed_policy(&parsed, 0) {
        return Outcome::Refused(error.to_string());
    }
    let earlier: Vec<&ParsedPolicy> = parsed_earlier.iter().collect();
    if let Err(error) = policy_shape::check_revision(&earlier, &parsed) {
        return Outcome::Refused(error.to_string());
    }
    match policy_shape::management_revision(&parsed) {
        Ok(revision) => Outcome::Accepted(revision),
        Err(error) => Outcome::NotLowered(error.to_string()),
    }
}

/// acp.rs's: `acp::defra::parse`, `check_revision` against the texts
/// before, then `management_revision`.
fn acp_rs(texts: &[String]) -> Outcome {
    let (revision, earlier) = texts.split_last().unwrap();
    let mut parsed_earlier = Vec::new();
    for text in earlier {
        match acp_rs::defra::parse(text) {
            Ok(parsed) => parsed_earlier.push(parsed),
            Err(error) => return Outcome::Refused(format!("an earlier revision: {error}")),
        }
    }
    let parsed = match acp_rs::defra::parse(revision) {
        Ok(parsed) => parsed,
        Err(error) => return Outcome::Refused(error.to_string()),
    };
    let earlier: Vec<_> = parsed_earlier.iter().collect();
    if let Err(error) = acp_rs::defra::check_revision(&earlier, &parsed) {
        return Outcome::Refused(error.to_string());
    }
    match acp_rs::defra::management_revision(&parsed) {
        Ok(revision) => Outcome::Accepted(revision),
        Err(error) => Outcome::NotLowered(error.to_string()),
    }
}

/// How the two sides differ on one case, if they do.
fn difference(defradb: &Outcome, acp: &Outcome) -> Option<(Summary, Summary)> {
    match (defradb, acp) {
        (Outcome::Accepted(ours), Outcome::Accepted(theirs)) if ours != theirs => {
            Some((Summary::OtherRevision, Summary::OtherRevision))
        }
        _ if defradb.summary() == acp.summary() => None,
        _ => Some((defradb.summary(), acp.summary())),
    }
}

#[test]
fn every_policy_text_in_the_repository_gives_the_same_outcome() {
    let cases = corpus::gather();
    assert!(
        cases.len() >= 300,
        "only {} policy texts found",
        cases.len()
    );
    let known: BTreeMap<&str, &known::Known> = known::KNOWN
        .iter()
        .map(|entry| (entry.key, entry))
        .collect();
    assert_eq!(
        known.len(),
        known::KNOWN.len(),
        "an allow-list key is listed twice"
    );
    let mut unexpected = Vec::new();
    let mut tally: BTreeMap<String, usize> = BTreeMap::new();
    let mut seen = Vec::new();
    for (key, case) in &cases {
        let ours = defradb(&case.texts);
        let theirs = acp_rs(&case.texts);
        let agreed = match (&ours, &theirs) {
            (Outcome::Accepted(_), Outcome::Accepted(_)) if ours == theirs => "both accept",
            _ if ours.summary() == theirs.summary() && ours.detail() == theirs.detail() => {
                "both refuse, in the same words"
            }
            _ if ours.summary() == theirs.summary() => "both refuse, in other words",
            _ => "differ",
        };
        *tally
            .entry(format!("{agreed}, {} text(s)", case.texts.len()))
            .or_default() += 1;
        *tally.entry(format!("from {}", case.area())).or_default() += 1;
        let found = difference(&ours, &theirs);
        match (found, known.get(key.as_str())) {
            (None, None) => {}
            (Some((defradb, acp)), Some(entry)) if entry.defradb == defradb && entry.acp == acp => {
                seen.push(key.clone());
            }
            (found, entry) => unexpected.push(format!(
                "{key} ({})\n  found: {}\n  listed: {}\n  defradb.rs: {}\n  acp.rs: {}\n  last text:\n{}",
                case.origin,
                found.map_or("agreement".to_owned(), |(d, a)| format!("defradb.rs {d}, acp.rs {a}")),
                entry.map_or("nothing".to_owned(), |e| format!("defradb.rs {}, acp.rs {}", e.defradb, e.acp)),
                ours.detail(),
                theirs.detail(),
                case.texts.last().unwrap(),
            )),
        }
    }
    for entry in known::KNOWN {
        if !cases.contains_key(entry.key) {
            unexpected.push(format!(
                "{} is listed but no such policy text exists ({})",
                entry.key, entry.policy
            ));
        }
    }
    println!(
        "{} cases: {tally:#?}; {} listed differences seen",
        cases.len(),
        seen.len()
    );
    for entry in known::KNOWN {
        println!(
            "{}: {}: defradb.rs {}, acp.rs {}; {}",
            entry.key, entry.policy, entry.defradb, entry.acp, entry.question
        );
    }
    assert!(
        unexpected.is_empty(),
        "{} unexpected:\n\n{}",
        unexpected.len(),
        unexpected.join("\n\n")
    );
}
