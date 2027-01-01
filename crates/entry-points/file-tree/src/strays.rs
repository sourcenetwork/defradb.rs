//! Which entries are shown apart, because no way down from the top leads to them.

use rapidhash::{HashMapExt, RapidHashMap};

/// Where one document says it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub id: String,
    /// The folder it is in, empty at the top.
    pub parent: String,
    pub folder: bool,
}

/// The IDs of the strays among `places`, in order: every entry whose parent is not
/// a folder among them, and of every ring of folders the smallest.
pub fn strays(places: &[Place]) -> Vec<String> {
    let mut folders: RapidHashMap<&str, &str> = RapidHashMap::with_capacity(places.len());
    for place in places {
        if place.folder {
            folders.insert(place.id.as_str(), place.parent.as_str());
        }
    }
    let mut found: Vec<String> = places
        .iter()
        .filter(|place| !place.parent.is_empty() && !folders.contains_key(place.parent.as_str()))
        .map(|place| place.id.clone())
        .collect();
    let mut met: RapidHashMap<&str, u32> = RapidHashMap::with_capacity(folders.len());
    let mut walk = 0u32;
    for start in folders.keys().copied() {
        if met.contains_key(start) {
            continue;
        }
        walk += 1;
        let mut path: Vec<&str> = Vec::new();
        let mut at = start;
        loop {
            if let Some(&mark) = met.get(at) {
                if mark == walk {
                    if let Some(from) = path.iter().position(|seen| *seen == at) {
                        let ring: Vec<String> =
                            path[from..].iter().map(|id| id.to_string()).collect();
                        if let Some(stray) = stray_of(&ring) {
                            found.push(stray.clone());
                        }
                    }
                }
                break;
            }
            let Some(&parent) = folders.get(at) else {
                break;
            };
            met.insert(at, walk);
            path.push(at);
            if parent.is_empty() {
                break;
            }
            at = parent;
        }
    }
    found.sort();
    found
}

/// The folders on the way up from `start`, read one at a time by the caller.
#[derive(Debug, Default)]
pub struct WayUp {
    ids: Vec<String>,
}

/// What the next folder on the way up means.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    GoOn,
    Ring,
}

impl WayUp {
    /// Adds the folder the way has come to. `Ring` when the way was there before.
    pub fn arrive(&mut self, id: &str) -> Step {
        if self.ids.iter().any(|seen| seen == id) {
            return Step::Ring;
        }
        self.ids.push(id.to_string());
        Step::GoOn
    }

    /// The folders met so far, the first one first.
    pub fn ids(&self) -> &[String] {
        &self.ids
    }

    /// The folders of the ring that arriving at `id` closed, and none if it closed none.
    pub fn ring(&self, id: &str) -> &[String] {
        match self.ids.iter().position(|seen| seen == id) {
            Some(from) => &self.ids[from..],
            None => &[],
        }
    }
}

/// The folder of `ring` that is shown apart.
pub fn stray_of(ring: &[String]) -> Option<&String> {
    ring.iter().min()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(id: &str, parent: &str) -> Place {
        Place {
            id: id.to_string(),
            parent: parent.to_string(),
            folder: true,
        }
    }

    fn file(id: &str, parent: &str) -> Place {
        Place {
            id: id.to_string(),
            parent: parent.to_string(),
            folder: false,
        }
    }

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.apart")]
    fn an_empty_tree_has_no_strays() {
        assert_eq!(strays(&[]), Vec::<String>::new());
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.apart")]
    fn a_tree_reaching_the_top_has_no_strays() {
        let places = vec![
            folder("a", ""),
            folder("b", "a"),
            file("c", "b"),
            file("d", ""),
        ];
        assert_eq!(strays(&places), Vec::<String>::new());
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.apart")]
    fn a_file_and_a_folder_in_a_missing_parent_are_strays() {
        let places = vec![file("f", "gone"), folder("F", "gone")];
        assert_eq!(strays(&places), ids(&["F", "f"]));
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.apart")]
    fn a_file_whose_parent_is_a_file_is_a_stray() {
        let places = vec![file("p", ""), file("f", "p")];
        assert_eq!(strays(&places), ids(&["f"]));
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.apart")]
    fn a_ring_of_two_shows_its_smallest_apart() {
        let places = vec![folder("b", "a"), folder("a", "b")];
        assert_eq!(strays(&places), ids(&["a"]));
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.apart")]
    fn a_ring_of_three_with_entries_below_shows_only_its_smallest_apart() {
        let places = vec![
            folder("a", "c"),
            folder("b", "a"),
            folder("c", "b"),
            folder("d", "a"),
            file("e", "d"),
        ];
        assert_eq!(strays(&places), ids(&["a"]));
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.apart")]
    fn two_rings_each_show_their_smallest_apart() {
        let places = vec![
            folder("a", "b"),
            folder("b", "a"),
            folder("c", "d"),
            folder("d", "c"),
            folder("e", "b"),
            folder("f", "d"),
        ];
        assert_eq!(strays(&places), ids(&["a", "c"]));
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.apart")]
    fn a_folder_that_is_its_own_parent_is_a_stray() {
        let places = vec![folder("x", "x"), folder("y", "")];
        assert_eq!(strays(&places), ids(&["x"]));
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.apart")]
    fn the_order_of_the_input_does_not_matter() {
        let mut places = vec![
            folder("a", "b"),
            folder("b", "a"),
            folder("c", "d"),
            folder("d", "c"),
            file("e", "c"),
            folder("f", ""),
            file("g", "f"),
            file("h", "missing"),
        ];
        let expected = ids(&["a", "c", "h"]);
        assert_eq!(strays(&places), expected);
        places.reverse();
        assert_eq!(strays(&places), expected);
        places.rotate_left(3);
        assert_eq!(strays(&places), expected);
        places.rotate_left(4);
        assert_eq!(strays(&places), expected);
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.apart")]
    fn ten_thousand_folders_in_one_chain_are_walked() {
        let mut places = Vec::new();
        for n in 0..10_000 {
            let parent = if n == 0 {
                String::new()
            } else {
                format!("f{:05}", n - 1)
            };
            places.push(folder(&format!("f{:05}", n), &parent));
        }
        assert_eq!(strays(&places), Vec::<String>::new());
        places[0].parent = "f09999".to_string();
        assert_eq!(strays(&places), ids(&["f00000"]));
    }

    fn top_within(parents: &[Option<usize>], start: usize, steps: usize) -> bool {
        let mut at = Some(start);
        for _ in 0..steps {
            match at {
                None => return true,
                Some(index) => at = parents[index],
            }
        }
        at.is_none()
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.apart")]
    fn lifting_its_strays_leaves_every_folder_reaching_the_top() {
        let count: usize = 4;
        let ids_all: Vec<String> = (0..count).map(|i| i.to_string()).collect();
        let functions = 0..(count + 1).pow(count as u32);
        for code in functions {
            let mut rest = code;
            let parents: Vec<Option<usize>> = (0..count)
                .map(|_| {
                    let digit = rest % (count + 1);
                    rest /= count + 1;
                    if digit == 0 {
                        None
                    } else {
                        Some(digit - 1)
                    }
                })
                .collect();
            let places: Vec<Place> = (0..count)
                .map(|i| {
                    let parent = match parents[i] {
                        None => String::new(),
                        Some(p) => ids_all[p].clone(),
                    };
                    folder(&ids_all[i], &parent)
                })
                .collect();
            let strays_now = strays(&places);
            let lifted: Vec<Option<usize>> = (0..count)
                .map(|i| {
                    if strays_now.iter().any(|id| id == &ids_all[i]) {
                        None
                    } else {
                        parents[i]
                    }
                })
                .collect();
            for (i, id) in ids_all.iter().enumerate() {
                assert!(
                    top_within(&lifted, i, count),
                    "code {code}: folder {i} does not reach the top"
                );
                if top_within(&parents, i, count) {
                    assert!(
                        !strays_now.contains(id),
                        "code {code}: folder {i} reached the top before"
                    );
                }
            }
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.apart")]
    fn a_way_up_that_ends_has_no_ring() {
        let mut way = WayUp::default();
        assert_eq!(way.arrive("a"), Step::GoOn);
        assert_eq!(way.arrive("b"), Step::GoOn);
        assert_eq!(way.ids(), ids(&["a", "b"]).as_slice());
        assert_eq!(way.ring("c"), &[] as &[String]);
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.apart")]
    fn a_way_up_that_comes_back_to_its_start_closes_a_ring_of_all_of_it() {
        let mut way = WayUp::default();
        assert_eq!(way.arrive("a"), Step::GoOn);
        assert_eq!(way.arrive("b"), Step::GoOn);
        assert_eq!(way.arrive("a"), Step::Ring);
        assert_eq!(way.ids(), ids(&["a", "b"]).as_slice());
        assert_eq!(way.ring("a"), ids(&["a", "b"]).as_slice());
    }

    #[test]
    #[mantra_macros::req_test("defra.tree.apart")]
    fn a_way_up_that_runs_into_a_ring_closes_only_the_ring() {
        let mut way = WayUp::default();
        assert_eq!(way.arrive("c"), Step::GoOn);
        assert_eq!(way.arrive("a"), Step::GoOn);
        assert_eq!(way.arrive("b"), Step::GoOn);
        assert_eq!(way.arrive("a"), Step::Ring);
        assert_eq!(way.ids(), ids(&["c", "a", "b"]).as_slice());
        assert_eq!(way.ring("a"), ids(&["a", "b"]).as_slice());
    }
}
