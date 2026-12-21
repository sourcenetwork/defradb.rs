//! The store a run backs up: users created in batches and each updated once,
//! a `@branchable` ledger, journal documents with a long history, and an
//! empty collection the contention phase writes to.

use std::sync::Arc;
use std::time::Instant;

use document::{DocID, Document, NormalValue};
use futures::StreamExt as _;
use query::mutator::DocMutator;
use rapidhash::{HashSetExt as _, RapidHashSet};

use super::node::Node;
use super::Plan;

/// Blocks a user adds: a create of four fields (a composite and four field
/// blocks) and an update of one (a composite and a field block), plus a
/// quarter of a ledger create (a composite, two field blocks and a collection
/// block).
const BLOCKS_PER_USER: usize = 5 + 2 + 1;
/// Documents one create transaction writes.
const BATCH: usize = 256;
/// Updates in flight at once.
const UPDATERS: usize = 64;

pub fn sdl(indexes: bool) -> String {
    let index = if indexes { "@index" } else { "" };
    format!(
        "type User {{ name: String {index} city: String age: Int {index} bio: String }}
         type Ledger @branchable {{ label: String amount: Int }}
         type Journal {{ title: String entry: String }}
         type Churn {{ label: String {index} count: Int }}"
    )
}

/// What the build wrote, for the restore to check against.
pub struct Built {
    pub users: usize,
    pub ledgers: usize,
    pub journals: usize,
    pub journal_updates: usize,
    pub users_s: f64,
    pub updates_s: f64,
    pub history_s: f64,
    /// Seconds each thousand updates of the first journal took, in order.
    pub history_windows_s: Vec<f64>,
}

impl Built {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "users": self.users,
            "ledgers": self.ledgers,
            "journals": self.journals,
            "journal_updates": self.journal_updates,
            "users_s": self.users_s,
            "updates_s": self.updates_s,
            "history_s": self.history_s,
            "history_first_1k_s": self.history_windows_s.first(),
            "history_last_1k_s": self.history_windows_s.last(),
        })
    }
}

pub async fn build(node: &Node, plan: &Plan) -> Built {
    node.db
        .add_collection(&defra_core::RequestContext::ambient(), &sdl(plan.indexes))
        .await
        .expect("the collections register");
    let mutator = Arc::new(db::write::autocommit::AutoCommitMutator::new(Arc::clone(
        &node.db,
    )));
    let history_blocks = plan.history_docs * (3 + 2 * plan.history);
    let users = plan.blocks.saturating_sub(history_blocks) / BLOCKS_PER_USER;
    let ledgers = users / 4;

    let start = Instant::now();
    let user = version(node, "User");
    let mut ids = Vec::with_capacity(users);
    for first in (0..users).step_by(BATCH) {
        let docs = (first..(first + BATCH).min(users))
            .map(|seq| {
                let mut doc = Document::new(user.clone());
                set(&mut doc, "name", format!("person-{seq}"));
                set(&mut doc, "city", format!("city-{}", seq % 50));
                doc.set("age", NormalValue::Int((seq % 80) as i64 + 18))
                    .unwrap();
                set(
                    &mut doc,
                    "bio",
                    format!("the first words person {seq} wrote"),
                );
                doc
            })
            .collect();
        let created = mutator.create_many("User", docs).await.expect("users");
        ids.extend(created.into_iter().map(|created| created.doc_id));
    }
    let ledger = version(node, "Ledger");
    for first in (0..ledgers).step_by(BATCH) {
        let docs = (first..(first + BATCH).min(ledgers))
            .map(|seq| {
                let mut doc = Document::new(ledger.clone());
                set(&mut doc, "label", format!("entry-{seq}"));
                doc.set("amount", NormalValue::Int(seq as i64)).unwrap();
                doc
            })
            .collect();
        mutator.create_many("Ledger", docs).await.expect("ledgers");
    }
    let users_s = start.elapsed().as_secs_f64();

    let start = Instant::now();
    futures::stream::iter(ids.into_iter().enumerate())
        .for_each_concurrent(UPDATERS, |(seq, id)| {
            let mutator = Arc::clone(&mutator);
            let user = user.clone();
            async move {
                update(
                    &*mutator,
                    "User",
                    &user,
                    id,
                    "bio",
                    format!("person {seq} wrote again"),
                )
                .await;
            }
        })
        .await;
    let updates_s = start.elapsed().as_secs_f64();

    let start = Instant::now();
    let journal = version(node, "Journal");
    let docs = (0..plan.history_docs)
        .map(|seq| {
            let mut doc = Document::new(journal.clone());
            set(&mut doc, "title", format!("journal-{seq}"));
            set(&mut doc, "entry", "day 0".into());
            doc
        })
        .collect();
    let journals = mutator
        .create_many("Journal", docs)
        .await
        .expect("journals");
    let windows =
        futures::future::join_all(journals.into_iter().enumerate().map(|(seq, created)| {
            let mutator = Arc::clone(&mutator);
            let journal = journal.clone();
            async move {
                let (mut windows, mut window) = (Vec::new(), Instant::now());
                for day in 1..=plan.history {
                    update(
                        &*mutator,
                        "Journal",
                        &journal,
                        created.doc_id.clone(),
                        "entry",
                        format!("day {day}"),
                    )
                    .await;
                    if seq == 0 && day % 1000 == 0 {
                        windows.push(window.elapsed().as_secs_f64());
                        window = Instant::now();
                    }
                    // A busy node's memtable fills and is written out far more
                    // often than these updates alone would fill it.
                    if seq == 0 && plan.flush_every > 0 && day % plan.flush_every == 0 {
                        node.store.compact().await.expect("the compaction");
                    }
                }
                windows
            }
        }))
        .await;
    let history_s = start.elapsed().as_secs_f64();
    Built {
        users,
        ledgers,
        journals: plan.history_docs,
        journal_updates: plan.history_docs * plan.history,
        users_s,
        updates_s,
        history_s,
        history_windows_s: windows.into_iter().next().unwrap_or_default(),
    }
}

fn version(node: &Node, name: &str) -> Arc<schema::CollectionVersion> {
    node.db
        .get_collection(name)
        .expect("the collection reads")
        .expect("the collection exists")
        .schema_arc()
}

fn set(doc: &mut Document, field: &str, value: String) {
    doc.set(field, NormalValue::String(value)).unwrap();
}

async fn update(
    mutator: &dyn DocMutator,
    collection: &str,
    version: &Arc<schema::CollectionVersion>,
    id: DocID,
    field: &str,
    value: String,
) {
    let mut doc = Document::with_id(id, Arc::clone(version));
    set(&mut doc, field, value);
    let mut modified = RapidHashSet::new();
    modified.insert(field.to_owned());
    mutator
        .update(collection, doc, modified)
        .await
        .expect("the update");
}
