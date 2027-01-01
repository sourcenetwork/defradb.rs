# `defra.stream_protocols`: An embedder's own stream protocols over pinc

- **Parents:** ["defra"]

An application embedding a node registers stream protocols on `NodeBuilder::with_stream_protocol` (or `with_stream_protocol_with` when the handler needs the node) and opens them with `Node::open_p2p_stream`. Their streams ride the pinc connection the node already shares with each peer, under the same inbound allowlist, revocations and per-priority budgets as Defra's own protocols. The pinc pumps and deadline race stay on the endpoint thread; handler tasks run on the edge pool through bounded channels in both directions. It is an embedder API with no HTTP, CLI or Go surface, so its scenarios run under the in-process client.

# `defra.stream_protocols.registration`: Only a protocol the node can serve is registered or opened

- **Parents:** ["defra.stream_protocols"]
- **Scenarios:** ["net::stream_protocols::a_node_refuses_a_protocol_it_cannot_serve", "net::stream_protocols::opening_a_protocol_the_opener_cannot_send_fails_before_the_network", "tests::protocol_streams::the_named_connection_stream_limit_is_the_one_applied"]

A node refuses to start on a protocol whose tag is empty or longer than 64 bytes (`a tag is 1 to 64 bytes`), starts with `/defra-pinc/` (`is in Defra's reserved /defra-pinc/ namespace`), or is given twice (`is registered twice`), which is also the answer to `/defra-pinc/pieces/0.1`, the one reserved tag the node registers itself; whose request limit is above one peer's share of its priority's inbound budget (`one peer may hold at most <share> bytes`); or whose deadline is zero or longer than a day (`a deadline is more than zero and at most 86400s`). Each error starts `invalid configuration: stream protocol "<tag>"`, wrapped as `pinc peer failed to start: …`. A 64-byte tag, a limit of exactly the share and a deadline of exactly a day are accepted. Each connection applies `MAX_STREAMS_PER_CONNECTION` peer-opened streams, including Defra's own streams (100); an endpoint may hold several connections to one peer, each with its own limit. A node with no P2P transport fails to build with `stream protocols require a P2P transport`. Opening any reserved tag but that one fails before anything is sent, and so does a request larger than the protocol's limit, with its own error rather than a configuration one (`a request of <n> bytes is larger than stream protocol "<tag>" accepts (<max> bytes)`), and opening from a node without P2P fails with `P2P is not enabled for this node`.

# `defra.stream_protocols.round_trip`: A request and its reply cross between two nodes

- **Parents:** ["defra.stream_protocols"]
- **Scenarios:** ["net::stream_protocols::a_request_and_its_reply_round_trip_without_connecting_first", "net::stream_protocols::a_handler_answers_from_its_nodes_database"]

A node that never connected to the serving node opens a registered protocol at the server's address. The server's handler gets the opener's authenticated peer ID and the request, and its reply reaches the opener. A handler that runs the request as a GraphQL query through its node's request path (`Node::execute`) answers with that query's data.

# `defra.stream_protocols.read_exact`: A receive half reads an exact message length

- **Parents:** ["defra.stream_protocols"]
- **Scenarios:** ["protocol_stream::tests::read_exact_fills_across_chunks_and_reports_a_short_stream", "net::stream_protocols::read_exact_fills_across_chunks_and_rejects_a_short_stream"]

`ProtocolRecvStream::read_exact` fills its buffer across chunk boundaries. A clean end before the buffer is full fails with `unexpected end of stream after <received> of <expected> bytes`, distinct from a stream reset and from success. The receive-half documentation names `read_exact` for length-prefixed messages.

# `defra.stream_protocols.handler_thread`: A handler does not run on the pinc endpoint thread

- **Parents:** ["defra.stream_protocols"]
- **Scenarios:** ["net::stream_protocols::a_blocking_handler_does_not_stop_another_protocol", "tests::protocol_streams::a_slow_reader_only_stalls_its_own_stream", "tests::send_ahead::a_handler_write_returns_once_queued_within_its_byte_bound", "tests::send_ahead::a_handler_half_leaves_at_most_four_ops_unanswered", "tests::send_ahead::an_opener_write_waits_for_its_own_answer", "tests::send_ahead::a_queued_write_that_fails_fails_the_finish_waiting_on_it", "tests::send_ahead::a_finish_after_the_pump_failed_reports_why"]

Each handler runs as an edge-pool task, not on the endpoint thread that carries the pinc socket, connections, keepalives, topics and CAR serving. A handler that blocks synchronously stalls only its own task; another protocol on the same connection still round-trips. The bridge channels are bounded in both directions, by count and by bytes, so a handler that stops reading backpressures only its own stream through the pinc window. A handler's write returns once it is queued for the endpoint thread while at most 256 KiB of its writes are still to land, so a reply costs no wait on that thread per write; a queued write that fails is reported by the handler's next write or by its finish, which never reads as delivered. The edge records each handler poll's synchronous hold time in the `defradb.pinc.stream.handler.hold` histogram, labelled by protocol, and warns the first time a stream's handler holds its thread for 10 ms or longer in one poll.

# `defra.stream_protocols.two_way`: The connection a stream dials serves both nodes

- **Parents:** ["defra.stream_protocols"]
- **Scenarios:** ["net::stream_protocols::the_connection_a_stream_dials_serves_both_nodes"]

When `open_p2p_stream` has to dial, it dials as `connect_peer` does. Afterwards the serving node can open a protocol back to the opener by its peer ID alone, over that same connection.

# `defra.stream_protocols.admission`: A stream is admitted as Defra's own are

- **Parents:** ["defra.stream_protocols"]
- **Scenarios:** ["net::stream_protocols::a_tag_nobody_registered_is_stopped_and_the_connection_keeps_serving", "net::stream_protocols::a_peer_the_allowlist_refuses_is_served_once_allowed"]

A stream whose tag nobody registered is stopped before its request is read (`stream reset by the peer with code 2`), and the connection keeps serving registered tags. A peer the node's explicit inbound allowlist doesn't name can't open a protocol; once `allow_p2p_peer` admits it, the same request is served.

# `defra.stream_protocols.budget`: A request's room in the budget lasts as long as the request

- **Parents:** ["defra.stream_protocols"]
- **Scenarios:** ["net::stream_protocols::a_hung_handler_that_dropped_its_request_holds_no_room", "net::stream_protocols::a_handler_that_keeps_its_request_holds_its_room"]

A request's room in the peer's share of its priority's inbound budget is held by the request lent to the handler and comes back when the handler releases it or the handler's task ends. The handler borrows its stream, so neither the stream nor its request can outlive that task. Two requests, each the peer's whole share, both reach handlers that released their request and hang. While a handler keeps such a request, a second one is refused with `stream reset by the peer with code 4`. A handler can therefore hold no more than the peer's share however many streams it serves, and never longer than its deadline.

# `defra.stream_protocols.deadline`: A handler past its deadline is cut

- **Parents:** ["defra.stream_protocols"]
- **Scenarios:** ["net::stream_protocols::a_handler_past_its_deadline_is_cut_with_code_7"]

A handler still running at its protocol's deadline is dropped, and the opener's read fails with `stream reset by the peer with code 7`. A send half left unfinished, by the node or by a handler that returns, resets the stream the same way rather than finishing it.

# `defra.stream_protocols.deadline.own`: Only the protocol's deadline cuts a handler

- **Parents:** ["defra.stream_protocols.deadline"]
- **Scenarios:** ["tests::protocol_streams::a_handler_runs_past_the_edge_task_deadline_up_to_its_own"]

A handler runs until its protocol's deadline, however short the edge runtime's own task deadline: a protocol may allow a handler up to a day, and nothing cuts it sooner. testo cannot configure the edge runtime's task deadline, so a pinc test covers it.

# `defra.stream_protocols.deadline.opener`: The protocol deadline bounds the opener too

- **Parents:** ["defra.stream_protocols.deadline"]
- **Scenarios:** ["net::stream_protocols::an_opener_read_from_a_silent_peer_fails_at_the_protocol_deadline", "tests::protocol_streams::an_opener_read_and_write_fail_at_the_protocol_deadline", "tests::protocol_streams::a_reply_that_ended_before_the_deadline_reads_whole_after_it", "tests::protocol_streams::a_reply_longer_than_the_queue_reads_whole_after_the_deadline", "tests::protocol_streams::a_reset_queued_before_the_deadline_is_what_writes_and_reads_report_after_it", "tests::protocol_streams::a_send_half_finished_before_the_deadline_is_not_reset_by_it", "protocol_stream::tests::an_opener_reads_what_arrived_before_how_its_deadline_ended_it"]

The opener applies the protocol's deadline from `open_p2p_stream`, plus a scheduling margin of 100 ms. When both have passed, the opener's pumps stop the receive half and reset an unfinished send half with `RESET_CANCELLED` (code 7), and the serving handler observes the reset. A send half the opener had already finished is not reset: the handler may have read its clean end, and a later write fails with `connection closed`, as after any finish. A read first returns what had already arrived; after it, reads and an unfinished half's writes fail with the peer's reset when one had already reached the opener (a handler cut at the same deadline reads as `stream reset by the peer with code 7`), and with `stream deadline exceeded` otherwise. A reply that arrived whole before the deadline, its end included, still reads as a whole reply after it, even when the opener never finished its own half or had read none of a reply longer than its receive queue; only an unfinished half's writes then fail with `stream deadline exceeded`. A testo scenario has nothing to wait on for the opener's deadline before it reads, so pinc tests cover those cases. The deadline counts from the stream's opening, after any dial. A peer that never answers no longer holds the opener past the protocol's deadline and that margin.

# `defra.stream_protocols.deadline.blocked`: A handler stuck in synchronous code is cut at its deadline too

- **Parents:** ["defra.stream_protocols.deadline"]
- **Scenarios:** ["net::stream_protocols::a_handler_stuck_in_synchronous_code_is_cut_at_its_deadline", "tests::protocol_streams::an_upload_to_a_stuck_handler_is_stopped_at_its_deadline"]

A handler blocked in synchronous code cannot be stopped until it next yields, but its stream does not wait for it: at the deadline the node resets the stream with code 7 from its own side and stops the opener's direction with code 7, even when the handler's receive queue is full. The opener's read fails with `stream reset by the peer with code 7` then, and so does an upload it is still writing. The handler stops at its next `.await`, and the request's room returns when it does.

# `defra.stream_protocols.deadline.unread`: A handler blocked on an opener that does not read is cut too

- **Parents:** ["defra.stream_protocols.deadline"]
- **Scenarios:** ["net::stream_protocols::a_handler_flooding_an_opener_that_does_not_read_is_cut_at_its_deadline", "tests::protocol_streams::a_handler_blocked_writing_to_an_opener_that_does_not_read_is_reset_at_its_deadline"]

A handler whose write is blocked because the opener stopped reading is dropped at its deadline like any other, and the write in flight is abandoned with it: the stream is reset with code 7 at once, not after the write completes. When the opener reads again it gets only what was in flight at the deadline (the stream's window and its receive queue), then `stream reset by the peer with code 7`.

# `defra.stream_protocols.deadline.finish`: An opener's finish after a deadline cancel fails

- **Parents:** ["defra.stream_protocols.deadline"]
- **Scenarios:** ["net::stream_protocols::a_finish_after_the_handler_was_cut_at_its_deadline_fails", "net::stream_protocols::a_finish_after_the_handler_returned_holds", "tests::protocol_streams::a_finish_after_the_handler_was_cut_at_its_deadline_fails", "tests::protocol_streams::a_finish_after_the_handler_returned_holds"]

A handler that returns before reading the opener's stream to its end stops it with code 8 (`STOP_HANDLED`), and an opener's finish that meets that stop succeeds: the handler took what it needed. A stream the node cancels at the handler's deadline is stopped with code 7, with the upload half stopped before the reply half is reset, and an opener that finishes after that cancel fails with `stream reset by the peer with code 7`, so data the handler never took does not read as delivered. A stream the node cancels on a closed connection stops the upload half before resetting the reply half as well, and an opener that finishes after that cancel fails with `connection closed`. A write after a handler returned fails with `stream reset by the peer with code 8`.

# `defra.stream_protocols.open_busy`: An open refused as busy sends no request

- **Parents:** ["defra.stream_protocols"]
- **Scenarios:** ["tests::protocol_streams::an_open_refused_busy_leaves_the_peer_no_request_to_serve"]

An open that the opener's endpoint refuses for want of room for the stream's tasks fails with `busy` before anything is written: the serving peer gets no request and runs no handler for it, so a retried open runs its handler once.

# `defra.stream_protocols.revocation`: Revoking a peer cuts its open protocol streams

- **Parents:** ["defra.stream_protocols"]
- **Scenarios:** ["net::stream_protocols::denying_a_peer_cuts_its_open_streams"]

After `deny_p2p_peer`, a stream the revoked peer holds open to a hung handler ends with an error on the peer's side.

# `defra.stream_protocols.application_code`: A handler can end a stream with an application code

- **Parents:** ["defra.stream_protocols"]
- **Scenarios:** ["net::stream_protocols::a_handler_ends_a_stream_with_an_application_code", "tests::protocol_streams::a_handler_resets_a_stream_with_its_application_code", "tests::protocol_streams::a_handler_stops_an_upload_with_its_application_code", "tests::protocol_streams::reserved_and_unencodable_codes_are_refused_and_leave_the_stream_usable", "tests::protocol_streams::a_reset_abandons_a_write_blocked_on_the_stream_window"]

A handler ending a stream with `ProtocolSendStream::reset(code)` or `ProtocolRecvStream::stop(code)` gives the other side that code in `Error::StreamReset`: the opener's read sees a reply reset, and its pending write sees a stopped upload. Each call ends only the half it is called on, and a reset abandons a write still in flight rather than waiting on it. Codes below `APP_CODE_MIN` are reserved for the node and are refused with `stream code <code> is reserved; application codes start at 16`; codes above `APP_CODE_MAX` (2^63 - 1) cannot be encoded and are refused with `stream code <code> is too large; application codes end at 9223372036854775807`. A refused code sends nothing and leaves the half usable. Codes in between pass through unchanged. A second call after one that succeeded does nothing. The `StreamProtocol` documentation lists the node's codes and the range left to applications.

If cancellation wins before the pump accepts a stop, the handler does not receive a successful acknowledgement. Repeated calls still validate their codes.

# `defra.stream_protocols.shutdown`: Closing the serving node cuts its streams

- **Parents:** ["defra.stream_protocols"]
- **Scenarios:** ["net::stream_protocols::closing_the_serving_node_cuts_its_open_streams"]

When the serving node shuts down, a stream an opener holds open to a hung handler ends with an error on the opener's side.

# `defra.stream_protocols.stream_limit`: A protocol bounds the streams one peer may open

- **Parents:** ["defra.stream_protocols"]
- **Scenarios:** ["net::stream_protocols::a_peer_cannot_open_more_streams_than_the_protocol_allows", "tests::protocol_streams::a_protocol_limit_resets_excess_streams_busy_before_the_handler", "tests::stream_protocols::a_zero_stream_limit_is_refused"]

Each protocol declares `max_streams_per_peer`, which defaults to `DEFAULT_MAX_STREAMS_PER_PEER` and must be at least one; zero is refused at registration with `allows no concurrent streams per peer; the limit is at least 1`. A peer may hold at most that many streams of one protocol open at once. A stream past the limit is reset with `stream reset by the peer with code 4` before its handler runs, and its slot is freed once the handler returns. The node does not budget reply bytes; with this per-peer stream limit and the protocol's own reply bound, an application bounds the reply memory a peer can hold until the deadline.

# `defra.stream_protocols.handler_context`: A handler gets its node and local peer ID without a cell

- **Parents:** ["defra.stream_protocols"]
- **Scenarios:** ["net::stream_protocols::a_handler_gets_its_node_and_local_peer_id", "stream_protocols::tests::a_pending_handler_resets_before_install_and_serves_afterwards", "stream_protocols::stream_context_names_the_node_and_its_handler_is_freed_with_the_node", "stream_protocols::a_node_given_an_edge_frees_its_handler_when_dropped", "stream_protocols::the_context_refuses_once_the_node_shuts_down", "stream_protocols::a_held_handle_refuses_once_the_node_is_dropped"]

Dropping the node marks it stopped before tearing down its network or database fields. Keeping a clone of `Node::p2p_system()` does not keep the node's handler running after node drop. A handler forwarding an authenticated peer's request must set `QueryRequest::identity`; the context alone does not select the caller.

`NodeBuilder::with_stream_protocol_with(protocol, make)` builds the handler inside `build`, after the node is assembled, and gives `make` a `StreamContext`. The context holds a `NodeHandle` weakly, so `StreamContext::node` returns a handle to the node's request path while it is alive and `None` once shutdown starts or the node is dropped; `NodeHandle::execute` and `NodeHandle::execute_request` run queries through that path, as the node unless the request names an identity, and `StreamContext::local_peer_id` names the serving node and matches `InboundStream::local` and the peer ID an opener dials. A handle taken before the node shuts down or is dropped reports `is_shutdown` and answers every request with `the node is shutting down` from then on. A handler needs no caller-filled cell. A stream whose handler task runs before the handler is installed is reset, its upload stopped as cancelled first, so the opener's finish fails rather than reading as handled; one that runs after is served. The endpoint owns the handler and a handler must not retain an `Arc<Node>`: the node owns the endpoint that owns the handler, so a strong handle forms a cycle. Dropping a correctly built node frees its handler, on a runtime the node started and on one given with `with_edge`.
