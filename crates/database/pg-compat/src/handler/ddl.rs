//! What a DDL statement declares (a reference, a primary key, an index) and
//! whose it is.
//!
//! Outside a transaction a statement publishes its changes at once, to the
//! record every session reads. Inside `BEGIN`, the changes stay with the
//! session's transaction: each is appended, as one JSON line, to the session's
//! own metadata, so the log ends with the connection and no other session can
//! reach it. `BEGIN` registers, on the transaction, a commit hook that
//! publishes the log; registered before any statement can register a hook of
//! its own, it runs first when the commit is durable, ahead of them, and
//! publishes in one swap without awaiting. `COMMIT` hands the log to the hook
//! just before it commits, and `BEGIN` registers, on the same transaction, what
//! takes the hand-over back if the transaction ends without committing, so the
//! transaction owns it however its caller ends. `ROLLBACK`, a failed block's
//! `COMMIT`, a refused commit and a session that ends never run the hook, and
//! the log goes with them: a session that ends takes its connection's metadata
//! with it.

use std::sync::Arc;

use kovan::Atom;
use pgwire::api::ClientInfo;
use pgwire::error::PgWireResult;
use rapidhash::RapidHashMap;
use storage::corekv::{OnAbort, OnCommit};

use crate::metadata::{DdlChange, DdlMetadata};

use super::{pg_error, DefraQueryHandler, TXN_ID_KEY};

/// The session metadata key holding the open transaction's staged changes.
const STAGED_DDL_KEY: &str = "staged_ddl";

/// The most one transaction may stage, as the bytes of its log: a client can
/// issue DDL that touches no storage for as long as it likes.
const MAX_STAGED_DDL_BYTES: usize = 1 << 20;

#[derive(Debug, thiserror::Error)]
enum StagedDdlError {
    #[error("a DDL change could not be recorded for its transaction: {0}")]
    Encode(serde_json::Error),
    #[error("the DDL staged in this transaction is unreadable: {0}")]
    Decode(serde_json::Error),
    #[error("a transaction may stage at most {MAX_STAGED_DDL_BYTES} bytes of DDL; roll back and declare less in each transaction")]
    TooMuch,
}

impl From<StagedDdlError> for pgwire::error::PgWireError {
    fn from(error: StagedDdlError) -> Self {
        let code = match error {
            StagedDdlError::TooMuch => "54000",
            StagedDdlError::Encode(_) | StagedDdlError::Decode(_) => "XX000",
        };
        pg_error(code, error.to_string())
    }
}

/// Append `changes` to the log of the session's open transaction.
fn stage_ddl<C>(client: &mut C, changes: &[DdlChange]) -> PgWireResult<()>
where
    C: ClientInfo,
{
    // Encode every change before the first is kept, so a failure stages none
    // of the statement.
    let lines = changes
        .iter()
        .map(|change| serde_json::to_string(change).map_err(StagedDdlError::Encode))
        .collect::<Result<Vec<_>, _>>()?;
    let held = client.metadata().get(STAGED_DDL_KEY).map_or(0, String::len);
    // The log is its lines with one newline between each pair.
    let separators = if held == 0 {
        lines.len().saturating_sub(1)
    } else {
        lines.len()
    };
    let added = lines.iter().map(String::len).sum::<usize>() + separators;
    if held + added > MAX_STAGED_DDL_BYTES {
        return Err(StagedDdlError::TooMuch.into());
    }
    let staged = client
        .metadata_mut()
        .entry(STAGED_DDL_KEY.to_owned())
        .or_default();
    for line in lines {
        if !staged.is_empty() {
            staged.push('\n');
        }
        staged.push_str(&line);
    }
    Ok(())
}

/// What a caller takes out of the record of DDL metadata: a closure over the
/// record that is read once, whose answer is `Output`.
pub(super) trait DdlRead<Output>: FnOnce(&DdlMetadata) -> Output {}

impl<Output, Read> DdlRead<Output> for Read where Read: FnOnce(&DdlMetadata) -> Output {}

/// What blocks that are committing have handed to their hooks, by transaction.
/// An entry lives from the start of a `COMMIT` until the transaction's commit
/// hook takes it, or the transaction ends without committing. The changes are
/// shared, so a change to the table copies no log.
pub(super) type HandedOverChanges = Atom<RapidHashMap<String, Arc<Vec<DdlChange>>>>;

/// Remove and return what `txn_id` handed over, in one step: whoever takes it
/// gets it, and no one else does.
fn take(handed: &HandedOverChanges, txn_id: &str) -> Option<Arc<Vec<DdlChange>>> {
    // Most commits hand over nothing: leave the table alone for them.
    if !handed.peek(|current| current.contains_key(txn_id)) {
        return None;
    }
    let mut taken = None;
    handed.rcu(|current| {
        let mut next = current.clone();
        taken = next.remove(txn_id);
        next
    });
    taken
}

/// Apply `changes` to the published record in one swap.
fn publish(record: &Atom<DdlMetadata>, changes: &[DdlChange]) {
    if changes.is_empty() {
        return;
    }
    record.rcu(|current| {
        let mut next = current.clone();
        for change in changes {
            next.apply(change);
        }
        next
    });
}

impl DefraQueryHandler {
    /// Register what a statement declared: in the open transaction's log, or,
    /// outside a transaction, in the published record at once. Nothing here
    /// waits, so the caller's session check and this registration cannot be
    /// separated by anything but the session's own end.
    pub(super) fn register_ddl<C>(&self, client: &mut C, changes: &[DdlChange]) -> PgWireResult<()>
    where
        C: ClientInfo,
    {
        if changes.is_empty() {
            return Ok(());
        }
        if !client.metadata().contains_key(TXN_ID_KEY) {
            self.publish_ddl(changes);
            return Ok(());
        }
        stage_ddl(client, changes)
    }

    /// What the open transaction has registered, oldest first: nothing
    /// outside a transaction or before its first DDL statement.
    pub(super) fn staged_ddl<C>(client: &C) -> PgWireResult<Vec<DdlChange>>
    where
        C: ClientInfo,
    {
        let metadata = client.metadata();
        let Some(staged) = metadata
            .get(TXN_ID_KEY)
            .and_then(|_| metadata.get(STAGED_DDL_KEY))
        else {
            return Ok(Vec::new());
        };
        staged
            .lines()
            .map(|line| serde_json::from_str(line).map_err(|e| StagedDdlError::Decode(e).into()))
            .collect()
    }

    /// Drop what the session's transaction registered: its end without a
    /// commit.
    pub(super) fn drop_staged_ddl<C>(client: &mut C)
    where
        C: ClientInfo,
    {
        client.metadata_mut().remove(STAGED_DDL_KEY);
    }

    /// Publish `changes` to every session, together: a reader sees all of
    /// them or none.
    pub(super) fn publish_ddl(&self, changes: &[DdlChange]) {
        publish(&self.ddl_metadata, changes);
    }

    /// The commit hook of the transaction `txn_id`, registered when it
    /// begins so that it runs first of the transaction's commit hooks, in
    /// the order they were registered. It publishes what `COMMIT` handed
    /// over, if it did, and awaits nothing.
    pub(super) fn publication(&self, txn_id: String) -> OnCommit {
        let record = Arc::clone(&self.ddl_metadata);
        let handed = Arc::clone(&self.handed_over);
        OnCommit::OrderedAsync(Box::new(move || {
            Box::pin(async move {
                if let Some(changes) = take(&handed, &txn_id) {
                    publish(&record, &changes);
                }
                Ok(())
            })
        }))
    }

    /// What runs when the transaction `txn_id` ends without committing: it
    /// takes back what `COMMIT` handed over, if it did. The transaction is
    /// what owns the hand-over, so one that still commits after its caller
    /// went away is published, and one that does not commit leaves nothing
    /// behind.
    pub(super) fn withdrawal(&self, txn_id: String) -> OnAbort {
        let handed = Arc::clone(&self.handed_over);
        OnAbort::Sync(Box::new(move || {
            take(&handed, &txn_id);
        }))
    }

    /// Take back what `COMMIT` handed to the hook of transaction `txn_id`,
    /// after the commit it was handed for failed: the transaction may have
    /// ended already, so its abort callback may never run.
    pub(super) fn take_back(&self, txn_id: &str) {
        take(&self.handed_over, txn_id);
    }

    /// Hand `changes` to the hook of transaction `txn_id`, which publishes
    /// them if the commit is durable.
    pub(super) fn hand_over(&self, txn_id: String, changes: Vec<DdlChange>) {
        let changes = Arc::new(changes);
        self.handed_over.rcu(|current| {
            let mut next = current.clone();
            next.insert(txn_id.clone(), Arc::clone(&changes));
            next
        });
    }

    /// Read the record as one session sees it: the published record, and
    /// with it the changes of the session's own open transaction, which no
    /// other session sees.
    pub(super) fn ddl_view<Output, Read>(&self, staged: &[DdlChange], read: Read) -> Output
    where
        Read: DdlRead<Output>,
    {
        if staged.is_empty() {
            return self.ddl_metadata.peek(read);
        }
        let mut view = self.ddl_metadata.peek(DdlMetadata::clone);
        for change in staged {
            view.apply(change);
        }
        read(&view)
    }
}

#[cfg(test)]
mod tests {
    use pgwire::api::DefaultClient;

    use crate::metadata::{ForeignKeyInfo, IndexInfo, PrimaryKeyInfo};

    use super::*;

    fn changes() -> Vec<DdlChange> {
        vec![
            DdlChange::PrimaryKey(PrimaryKeyInfo {
                table_name: "Users".into(),
                columns: vec!["id".into(), "name".into()],
            }),
            DdlChange::ForeignKey(ForeignKeyInfo {
                constraint_name: "posts_\"author\"\nline".into(),
                from_table: "Posts".into(),
                from_column: "author".into(),
                to_table: "Users".into(),
                to_column: "name".into(),
                on_delete_cascade: true,
                from_collection: Some("posts-1".into()),
                to_collection: None,
            }),
            DdlChange::Index(IndexInfo {
                index_name: "users_name".into(),
                table_name: "Users".into(),
                columns: vec!["name".into()],
            }),
        ]
    }

    /// Statements staged one at a time come back whole and in order, even
    /// when a name holds a quote or a line break.
    #[test]
    #[mantra_macros::req_test("defra.pg_compat.ddl_transaction")]
    fn staged_statements_come_back_in_order() {
        let mut client = DefaultClient::<()>::new(([127, 0, 0, 1], 0).into(), false);
        client
            .metadata_mut()
            .insert(TXN_ID_KEY.to_owned(), "txn".to_owned());
        let all = changes();
        for change in &all {
            stage_ddl(&mut client, std::slice::from_ref(change)).unwrap();
        }
        assert_eq!(DefraQueryHandler::staged_ddl(&client).unwrap(), all);
        DefraQueryHandler::drop_staged_ddl(&mut client);
        assert!(DefraQueryHandler::staged_ddl(&client).unwrap().is_empty());
    }

    /// A block that stages more than its bound is refused, and what it had
    /// staged stays whole until the block ends.
    #[test]
    #[mantra_macros::req_test("defra.pg_compat.ddl_transaction")]
    fn a_transaction_stages_a_bounded_amount() {
        let mut client = DefaultClient::<()>::new(([127, 0, 0, 1], 0).into(), false);
        client
            .metadata_mut()
            .insert(TXN_ID_KEY.to_owned(), "txn".to_owned());
        let index = DdlChange::Index(IndexInfo {
            index_name: "i".repeat(1024),
            table_name: "Users".into(),
            columns: vec!["name".into()],
        });
        let mut staged = 0;
        let refusal = loop {
            match stage_ddl(&mut client, std::slice::from_ref(&index)) {
                Ok(()) => staged += 1,
                Err(error) => break error,
            }
        };
        let pgwire::error::PgWireError::UserError(info) = refusal else {
            panic!("expected a user error");
        };
        assert_eq!(info.code, "54000");
        assert_eq!(
            DefraQueryHandler::staged_ddl(&client).unwrap().len(),
            staged
        );
    }

    /// A log of exactly the bound is allowed, and one byte more is not.
    #[test]
    #[mantra_macros::req_test("defra.pg_compat.ddl_transaction")]
    fn a_transaction_may_stage_exactly_the_bound() {
        let named = |length: usize| {
            DdlChange::Index(IndexInfo {
                index_name: "i".repeat(length),
                table_name: "Users".into(),
                columns: vec!["name".into()],
            })
        };
        let empty = serde_json::to_string(&named(0)).unwrap().len();
        let mut client = DefaultClient::<()>::new(([127, 0, 0, 1], 0).into(), false);
        client
            .metadata_mut()
            .insert(TXN_ID_KEY.to_owned(), "txn".to_owned());
        let over = named(MAX_STAGED_DDL_BYTES - empty + 1);
        assert!(stage_ddl(&mut client, std::slice::from_ref(&over)).is_err());
        let exact = named(MAX_STAGED_DDL_BYTES - empty);
        stage_ddl(&mut client, std::slice::from_ref(&exact)).unwrap();
        assert_eq!(
            client.metadata()[STAGED_DDL_KEY].len(),
            MAX_STAGED_DDL_BYTES
        );
        assert!(stage_ddl(&mut client, &[named(0)]).is_err());
    }
}
