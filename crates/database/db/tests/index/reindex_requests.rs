use super::DrainRequests;

#[test]
fn a_storm_queues_one_request_per_collection_and_a_later_request_rearms() {
    let requests = DrainRequests::default();
    for _ in 0..64 {
        requests.request_reindex("Users".to_owned());
    }
    assert_eq!(requests.take_reindexes(), ["Users"]);
    assert!(requests.take_reindexes().is_empty());
    requests.request_reindex("Users".to_owned());
    requests.request_reindex("Books".to_owned());
    let mut next = requests.take_reindexes();
    next.sort();
    assert_eq!(next, ["Books", "Users"]);
}
