use super::Settlements;

#[test]
fn requests_rearm_the_owner_without_starting_a_second_rebuild() {
    let requests = Settlements::default();
    let mut owner = requests.request("Users").unwrap();
    owner.begin();
    for _ in 0..64 {
        assert!(requests.request("Users").is_none());
    }
    assert!(!owner.finish());
    owner.begin();
    assert!(owner.finish());
    let next = requests.request("Users").unwrap();
    drop(owner);
    assert!(requests.request("Users").is_none());
    drop(next);
    assert!(requests.request("Users").is_some());
}

#[test]
fn failure_or_cancellation_releases_only_its_collection() {
    let requests = Settlements::default();
    let first = requests.request("Users").unwrap();
    let other = requests.request("Books").unwrap();
    assert!(requests.request("Users").is_none());
    drop(first);
    assert!(requests.request("Users").is_some());
    assert!(requests.request("Books").is_none());
    drop(other);
}
