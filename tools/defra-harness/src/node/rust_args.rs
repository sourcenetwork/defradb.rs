//! A Rust node's arguments with each scalar flag given once.
//!
//! The Rust CLI rejects a flag given twice unless it is a list, so a flag the
//! harness manages and the same flag in a caller's extra arguments would stop
//! the node. The last occurrence wins, as the extra arguments promise.

/// The flags that take a list and may be repeated.
const REPEATABLE: &[&str] = &[
    "--peers",
    "--pinc-public-addrs",
    "--pinc-hubs",
    "--pinc-allowed-peers",
    "--allowed-origins",
    "--replicator-retry-intervals",
    "--vera-embedded-operator",
];

/// Flags that take no separate value. Their following token may be another
/// flag or the `start` subcommand, never a value to remove with the flag.
const SWITCHES: &[&str] = &[
    "--at-rest-encryption",
    "--development",
    "--help",
    "--log-source",
    "--log-stacktrace",
    "--no-encryption",
    "--no-keyring",
    "--no-log-color",
    "--no-p2p",
    "--no-searchable-encryption",
    "--no-signing",
    "--no-telemetry",
    "--node-acp-enable",
    "--p2p-rebroadcast-on-merge",
    "--version",
];

/// Remove every earlier occurrence of a flag that is not a list, keeping the
/// last one and its value. `subcommand` is the position of the `start` token
/// the command builder appended.
pub(super) fn retain_last_occurrences(args: &mut Vec<String>, subcommand: usize) {
    let flags: Vec<(usize, usize, &str)> = occurrences(args, subcommand);
    let mut drop = vec![false; args.len()];
    for (position, &(start, end, flag)) in flags.iter().enumerate() {
        let repeated_later = flags[position + 1..]
            .iter()
            .any(|&(_, _, later)| later == flag);
        if repeated_later && !REPEATABLE.contains(&flag) {
            drop[start..end].iter_mut().for_each(|d| *d = true);
        }
    }
    let mut position = 0;
    args.retain(|_| {
        let keep = !drop[position];
        position += 1;
        keep
    });
}

/// Each flag's span (start, end) and normalized name. A flag's value is the
/// next argument unless the flag is a switch, the value follows an `=`, the
/// next argument is another flag, or it is the `start` subcommand. The short
/// identity flag shares the long flag's name.
fn occurrences(args: &[String], subcommand: usize) -> Vec<(usize, usize, &str)> {
    let mut found = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        let Some((flag, has_inline_value)) = flag_name(arg) else {
            index += 1;
            continue;
        };
        let end = if has_inline_value || SWITCHES.contains(&flag) {
            index + 1
        } else if args
            .get(index + 1)
            .is_some_and(|next| !next.starts_with('-'))
            && index + 1 != subcommand
        {
            index + 2
        } else {
            index + 1
        };
        found.push((index, end, flag));
        index = end;
    }
    found
}

fn flag_name(arg: &str) -> Option<(&str, bool)> {
    if arg == "-i" || arg.starts_with("-i=") {
        return Some(("--identity", arg.len() > 2));
    }
    // Clap also accepts the short flag's value attached (`-ikey`), which is
    // one scalar with the long spelling.
    if arg.len() > 2 && arg.starts_with("-i") && !arg.starts_with("--") {
        return Some(("--identity", true));
    }
    let name = arg.strip_prefix("--")?;
    if name.is_empty() {
        return None;
    }
    let (name, value) = name
        .split_once('=')
        .map_or((name, false), |(name, _)| (name, true));
    Some((&arg[..name.len() + 2], value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| arg.to_string()).collect()
    }

    /// The position the command builder appends `start` at. Cases without a
    /// subcommand pass `args.len()`.
    fn no_subcommand(list: &[String]) -> usize {
        list.len()
    }

    #[test]
    fn a_scalar_flag_keeps_its_last_value() {
        let mut given = args(&[
            "--query-timeout",
            "5",
            "--max-body-size",
            "1",
            "--query-timeout=7",
            "--max-body-size",
            "2",
        ]);
        let subcommand = no_subcommand(&given);
        retain_last_occurrences(&mut given, subcommand);
        assert_eq!(given, args(&["--query-timeout=7", "--max-body-size", "2"]));
    }

    #[test]
    fn a_switch_given_twice_is_given_once() {
        let mut given = args(&["--no-p2p", "--store", "memory", "--no-p2p=false"]);
        let subcommand = no_subcommand(&given);
        retain_last_occurrences(&mut given, subcommand);
        assert_eq!(given, args(&["--store", "memory", "--no-p2p=false"]));
    }

    #[test]
    fn list_flags_keep_every_occurrence() {
        let given = args(&[
            "--peers",
            "a",
            "--peers",
            "b",
            "--allowed-origins",
            "x",
            "--allowed-origins",
            "y",
            "--pinc-public-addrs",
            "127.0.0.1:4001",
            "--pinc-public-addrs",
            "127.0.0.1:4002",
            "--pinc-hubs",
            "hub-a",
            "--pinc-hubs",
            "hub-b",
            "--pinc-allowed-peers",
            "peer-a",
            "--pinc-allowed-peers",
            "peer-b",
        ]);
        let mut kept = given.clone();
        let subcommand = no_subcommand(&kept);
        retain_last_occurrences(&mut kept, subcommand);
        assert_eq!(kept, given);
    }

    #[test]
    fn every_embedded_vera_operator_is_kept() {
        let given = args(&[
            "--vera-embedded-operator",
            "a",
            "--vera-embedded-operator",
            "b",
        ]);
        let mut kept = given.clone();
        let subcommand = no_subcommand(&kept);
        retain_last_occurrences(&mut kept, subcommand);
        assert_eq!(kept, given);
    }

    #[test]
    fn positional_arguments_are_kept() {
        let mut given = args(&["start", "--store", "memory", "--store", "regolith"]);
        retain_last_occurrences(&mut given, 0);
        assert_eq!(given, args(&["start", "--store", "regolith"]));
    }

    #[test]
    fn a_switch_before_start_does_not_take_start_as_its_value() {
        let mut given = args(&["--no-keyring", "start", "--store", "memory", "--no-keyring"]);
        retain_last_occurrences(&mut given, 1);
        assert_eq!(given, args(&["start", "--store", "memory", "--no-keyring"]));
    }

    #[test]
    fn a_switch_does_not_swallow_a_following_short_flag() {
        let mut given = args(&["--no-p2p", "-i", "key", "--no-p2p=false"]);
        let subcommand = no_subcommand(&given);
        retain_last_occurrences(&mut given, subcommand);
        assert_eq!(given, args(&["-i", "key", "--no-p2p=false"]));
    }

    #[test]
    fn identity_short_and_long_flags_are_one_scalar() {
        let mut given = args(&["--identity", "first", "-i", "second"]);
        let subcommand = no_subcommand(&given);
        retain_last_occurrences(&mut given, subcommand);
        assert_eq!(given, args(&["-i", "second"]));
    }

    #[test]
    fn an_attached_short_identity_is_the_long_flag_s_scalar() {
        let mut given = args(&["--identity", "first", "-isecond"]);
        let subcommand = no_subcommand(&given);
        retain_last_occurrences(&mut given, subcommand);
        assert_eq!(given, args(&["-isecond"]));
    }

    #[test]
    fn a_rootdir_value_named_start_is_removed_with_its_flag() {
        let mut given = args(&[
            "--rootdir",
            "/managed",
            "start",
            "--store",
            "memory",
            "--rootdir",
            "start",
            "--rootdir=/tmp/actual",
        ]);
        retain_last_occurrences(&mut given, 2);
        assert_eq!(
            given,
            args(&["start", "--store", "memory", "--rootdir=/tmp/actual"])
        );
    }
}
