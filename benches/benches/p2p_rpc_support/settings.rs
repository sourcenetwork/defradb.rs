//! What one run measures, from the environment, and the stages it runs in.

use super::{Operation, Path, Topics};

/// Calls every caller makes in a measured cell, at least.
const PER_CALLER: usize = 4;

/// What runs while the server holds one count of topics. Creates only run
/// at `Full`: they are what fills the server, so no count of topics is
/// theirs to have.
pub struct Stage {
    pub topics: Topics,
    pub operations: Vec<Operation>,
}

impl Stage {
    /// The relay runs in the first stage only: an earlier version of this
    /// benchmark could not start a relayed caller once the server's topics
    /// were full, and that has not been checked again.
    pub fn runs(&self, path: Path) -> bool {
        path != Path::Relay || self.topics == Topics::Few
    }
}

/// What one run measures, from the environment.
pub struct Settings {
    pub rounds: usize,
    pub callers: Vec<usize>,
    pub operations: Vec<Operation>,
    pub paths: Vec<Path>,
    pub topics: Vec<Topics>,
}

impl Settings {
    pub fn from_env() -> Self {
        Settings {
            rounds: positive("DEFRA_P2P_BENCH_ROUNDS", 3),
            callers: std::env::var("DEFRA_P2P_BENCH_CALLERS")
                .unwrap_or_else(|_| "1,4,16,64".into())
                .split(',')
                .map(|count| {
                    let count: usize = count.parse().expect("DEFRA_P2P_BENCH_CALLERS");
                    assert!(
                        count > 0,
                        "DEFRA_P2P_BENCH_CALLERS: a count of callers must be positive"
                    );
                    count
                })
                .collect(),
            operations: chosen("DEFRA_P2P_BENCH_OPS", &Operation::ALL, Operation::name),
            paths: chosen("DEFRA_P2P_BENCH_PATHS", &Path::ALL, Path::name),
            topics: chosen("DEFRA_P2P_BENCH_TOPICS", &Topics::ALL, Topics::name),
        }
    }

    /// Calls measured in one cell, all callers together: the operation's
    /// own count, and never fewer than `PER_CALLER` for each caller.
    pub fn target(&self, operation: Operation, callers: usize) -> usize {
        let calls = match operation {
            Operation::Small => positive("DEFRA_P2P_BENCH_SMALL", 4096),
            Operation::Large => positive("DEFRA_P2P_BENCH_LARGE", 160),
            Operation::Create => positive("DEFRA_P2P_BENCH_CREATE", 2048),
        };
        calls.max(callers * PER_CALLER)
    }

    /// Calls of the warm-up that comes before a cell's: an eighth of them,
    /// and one for each caller at least, so every caller's connection and
    /// stream are open when the measurement starts.
    pub fn warm(calls: usize, callers: usize) -> usize {
        (calls / 8).max(callers)
    }

    /// The paths in the order round `round` runs them: rotated, so no path
    /// always follows the same one.
    pub fn order(&self, round: usize) -> Vec<Path> {
        let mut order = self.paths.clone();
        let by = round % order.len();
        order.rotate_left(by);
        order
    }
}

fn positive(name: &str, default: usize) -> usize {
    let value = std::env::var(name).map_or(default, |s| s.parse().expect(name));
    assert!(value > 0, "{name} must be positive");
    value
}

/// The name a choice goes by in the environment.
type Label<T> = fn(T) -> &'static str;

fn chosen<T>(name: &str, all: &[T], label: Label<T>) -> Vec<T>
where
    T: Copy,
{
    match std::env::var(name) {
        Err(_) => all.to_vec(),
        Ok(list) => list
            .split(',')
            .map(|wanted| {
                *all.iter()
                    .find(|each| label(**each) == wanted)
                    .unwrap_or_else(|| panic!("{name}: no such choice: {wanted}"))
            })
            .collect(),
    }
}

impl Settings {
    /// The stages in the order they run: `Few` first, as the count only
    /// grows.
    pub fn stages(&self) -> Vec<Stage> {
        let mut stages: Vec<_> = self
            .topics
            .iter()
            .map(|&topics| Stage {
                topics,
                operations: self
                    .operations
                    .iter()
                    .copied()
                    .filter(|&operation| topics == Topics::Full || operation != Operation::Create)
                    .collect(),
            })
            .collect();
        stages.sort_by_key(|stage| stage.topics == Topics::Full);
        stages
    }

    /// Each table of a run: an operation at a count of topics.
    pub fn series(&self) -> Vec<(Topics, Operation)> {
        self.stages()
            .into_iter()
            .flat_map(|stage| {
                let topics = stage.topics;
                stage
                    .operations
                    .into_iter()
                    .map(move |operation| (topics, operation))
            })
            .collect()
    }
}
