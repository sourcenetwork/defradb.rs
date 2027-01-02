use db::index::vector::engine::diskann::{codec, CodeCaches, Version, TRAIN_THRESHOLD};

use super::*;

const DISKANN: &str = r#"type Item {
    vector: [Float32!] @index(name: "target_idx", vector: {dimensions: 4,
        diskann: {metric: COSINE, R: 8, lBuild: 16, lSearch: 32, m: 2, residentCodes: true}})
}"#;

fn vector(mut seed: u64) -> [f32; 4] {
    let mut result = [0.0; 4];
    for value in &mut result {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        *value = (seed as u32 as f32 / u32::MAX as f32) * 2.0 - 1.0;
    }
    result
}

async fn train(fixture: &Fixture, epoch: u32) {
    let txn = fixture.db.new_txn(false).await.unwrap();
    {
        let mut data = txn.datastore().unwrap();
        for id in 1..=TRAIN_THRESHOLD {
            fixture
                .index
                .save(
                    &mut data,
                    id,
                    &values(vector(id + 1 + u64::from(epoch) * 10000)),
                )
                .await
                .unwrap();
        }
        let build = KvNodeStore::new(&mut data, fixture.collection, fixture.id, epoch);
        assert!(
            build.get_aux(codec::TRAINED, b"").await.unwrap().is_some(),
            "the stale-plan fixture must be trained"
        );
    }
    txn.commit().await.unwrap();
}

pub(super) async fn check() {
    let mut fixture = Fixture::memory(DISKANN).await;
    let caches = Arc::new(CodeCaches::default());
    fixture.index = fixture.index.with_code_caches(&caches);
    train(&fixture, 0).await;
    fixture.save(9000, [0.0, 1.0, 0.0, 0.0]).await;
    assert_eq!(fixture.nearest([0.0, 1.0, 0.0, 0.0]).await, 9000);
    let cache = caches.get(fixture.collection, fixture.id);
    let old_tag = cache.pending.load().tag().unwrap();
    assert_eq!(old_tag.version.epoch, 0);
    assert!(cache.get_at(NodeId(1), Some(old_tag.version)).is_some());

    let old_snapshot = fixture.db.new_txn(true).await.unwrap();
    let plan = fixture
        .index
        .merge_plan(&mut old_snapshot.datastore().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(plan.epoch, 0);
    assert!(plan.through > 0);
    fixture.switch().await;
    train(&fixture, 1).await;
    fixture.save(9001, [1.0, 0.0, 0.0, 0.0]).await;
    assert_eq!(
        cache.pending.load().tag(),
        Some(old_tag),
        "no reset may mask the epoch collision"
    );
    let other_epoch = Version {
        epoch: 1,
        ..old_tag.version
    };
    assert!(
        cache.get_at(NodeId(1), Some(other_epoch)).is_none(),
        "loaded codes cannot cross epochs"
    );
    assert_eq!(fixture.nearest([1.0, 0.0, 0.0, 0.0]).await, 9001);
    let new_tag = cache.pending.load().tag().unwrap();
    assert_eq!(new_tag.version.epoch, 1);
    assert_eq!(new_tag.version.generation, old_tag.version.generation);
    assert_eq!(new_tag.position, old_tag.position);
    assert!(cache.get_at(NodeId(1), Some(new_tag.version)).is_some());
    assert!(cache.get_at(NodeId(1), Some(old_tag.version)).is_none());

    let before = (fixture.graph(1).await, fixture.pending(1).await);
    assert!(!before.1.is_empty());
    let txn = fixture.db.new_txn(false).await.unwrap();
    fixture
        .index
        .merge(&mut txn.datastore().unwrap(), plan)
        .await
        .unwrap();
    txn.commit().await.unwrap();
    assert_eq!(
        (fixture.graph(1).await, fixture.pending(1).await),
        before,
        "a stale plan must not truncate a trained new build's log"
    );
    while !fixture.page(32).await {}
    let hits = fixture
        .index
        .search(
            &mut old_snapshot.datastore().unwrap(),
            &[0.0, 1.0, 0.0, 0.0],
            1,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        hits[0].id,
        NodeId(9000),
        "old snapshots still read their own epoch after cleanup"
    );
    old_snapshot.discard().unwrap();
    assert_eq!(fixture.nearest([1.0, 0.0, 0.0, 0.0]).await, 9001);
}
