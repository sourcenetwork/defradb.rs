//! A Rust node's `start` arguments with each flag given once.
//!
//! The Rust CLI rejects a flag given twice unless it is a list, so a flag the
//! harness manages and the same flag in a caller's extra arguments would stop
//! the node. The last occurrence wins, as the extra arguments promise.

/// The `start` flags that take a list and may be repeated.
const REPEATABLE: &[&str] = &[
    "--peers",
    "--pinc-public-addrs",
    "--pinc-hubs",
    "--pinc-allowed-peers",
    "--allowed-origins",
    "--replicator-retry-intervals",
    "--vera-embedded-operator",
];

/// Remove every earlier occurrence of a flag that is not a list, keeping the
/// last one and its value.
pub(super) fn retain_last_occurrences(args: &mut Vec<String>) {
    let flags: Vec<(usize, usize, &str)> = occurrences(args);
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

/// Each flag's span (start, end) and name. A flag's value is the next argument
/// unless that is another flag or the value follows an `=`.
fn occurrences(args: &[String]) -> Vec<(usize, usize, &str)> {
    let mut found = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        if !arg.starts_with("--") {
            index += 1;
            continue;
        }
        let (flag, end) = match arg.split_once('=') {
            Some((flag, _)) => (flag, index + 1),
            None if args
                .get(index + 1)
                .is_some_and(|next| !next.starts_with("--")) =>
            {
                (arg, index + 2)
            }
            None => (arg, index + 1),
        };
        found.push((index, end, flag));
        index = end;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| arg.to_string()).collect()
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
        retain_last_occurrences(&mut given);
        assert_eq!(given, args(&["--query-timeout=7", "--max-body-size", "2"]));
    }

    #[test]
    fn a_switch_given_twice_is_given_once() {
        let mut given = args(&["--no-p2p", "--store", "memory", "--no-p2p=false"]);
        retain_last_occurrences(&mut given);
        assert_eq!(given, args(&["--store", "memory", "--no-p2p=false"]));
    }

    #[test]
    fn list_flags_keep_every_occurrence() {
        let mut given = args(&[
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
        retain_last_occurrences(&mut given);
        assert_eq!(
            given,
            args(&[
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
                "peer-b"
            ])
        );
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
        retain_last_occurrences(&mut kept);
        assert_eq!(kept, given);
    }

    #[test]
    fn positional_arguments_are_kept() {
        let mut given = args(&["start", "--store", "memory", "--store", "regolith"]);
        retain_last_occurrences(&mut given);
        assert_eq!(given, args(&["start", "--store", "regolith"]));
    }
}
