# `defra.txn.iterator_close`: Closed iterators no longer keep transactions open

- **Parents:** ["defra.txn"]
- **Scenarios:** ["txn::iterator_close::only_open_iterators_prevent_commit"]

Closing a Regolith iterator releases its scan, even if the caller retains the closed iterator. Closing twice is safe. The iterator becomes invalid. `next` and `next_page` report `iterator error: iterator is closed`, `seek` reports `iterator error: seek on a closed iterator`, and `reset` reports `iterator error: reset on a closed iterator`.

Closing or dropping every iterator lets the transaction commit and run its commit callbacks once. If even one other iterator is still open, commit fails with `cannot commit while an iterator opened from this transaction is still open`. No staged value is published; only the abort callbacks run, once.
