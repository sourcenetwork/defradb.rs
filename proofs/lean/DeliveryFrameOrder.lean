/-!
# The order of a subscription's frames

A subscriber opens a stream. The stream checks the request once: a good
request makes it ready, a bad one sends its error and completes, and a server
already closing completes it at once. A ready stream then turns each event
into frames: a matching update is data, one filtered away is nothing, a
failed query is an error, a lost update is a resync notice, and the server
closing (or the event queue ending) completes the stream. Each update waits
on a callback (its scoped query, or whether the subscriber may see it), and
the server may close while that callback has not answered: the stream then
completes without waiting for the answer, which may never come. Whatever
happens, the subscriber must see: ready before any data, nothing but complete
after an error or a resync notice, and exactly one complete, as the last
frame.
This models `graphql` in crates/database/db/src/stream/delivery/graphql.rs and
`events` in crates/database/db/src/stream/delivery/event_bus.rs, whose
`DeliveryFrame` every transport carries; the races with closing are
`unless_closing` in crates/database/db/src/stream/closing.rs and
`proofs/tla/DeliveryFrames.tla`.

Two differences between the two streams hold here too, and stay out of the
model. The GraphQL stream makes the open check first, so a server already
closing when it polls sends complete alone (the `closing` open check); the
event-bus stream sends ready before it ever looks, so it sends ready, then
complete. The model keeps one open check, the GraphQL one, and gives the
event bus the `.good` path, whose live-stream rules are the same for both.

The frames are the ones the core sends, before any transport adapts them. The
HTTP SSE adapter drops ready and resync-required and turns the rest into
`next` and `complete` events, so a resync notice the model allows here is not
an SSE event: the adapter ends the stream and the client reopens it. A model
of what an SSE client receives is `proofs/tla/SseDelivery.tla`.
-/
namespace DeliveryFrameOrder

-- How the open check came out: good, bad, or overtaken by the server closing.
inductive Open where
  | good | bad | closing
  deriving DecidableEq

-- What the live stream meets next: an update with rows, one with no rows, a
-- failed query, a lost update, the server closing (or the queue ending), the
-- server closing while an update's callback has not answered, or the queue
-- ending with a loss recorded after its last message.
inductive Event where
  | rows | empty | failed | lost | close | closePending | endLost
  deriving DecidableEq

-- The frames a stream sends, as `DeliveryFrame` names them.
inductive Frame where
  | ready | data | error | resync | complete
  deriving DecidableEq

-- The frames a ready stream sends for its events. The events run out only
-- when the queue ends, which completes the stream like closing does.
def live : List Event → List Frame
  -- The queue ended: complete.
  | [] => [.complete]
  -- Rows are sent as data, and the stream goes on.
  | .rows :: rest => .data :: live rest
  -- No rows: nothing is sent, and the stream goes on.
  | .empty :: rest => live rest
  -- A failed query sends its error, then completes.
  | .failed :: _ => [.error, .complete]
  -- A lost update asks for a resync, then completes.
  | .lost :: _ => [.resync, .complete]
  -- The server closing completes the stream.
  | .close :: _ => [.complete]
  -- The server closing while a callback is pending completes the stream: the
  -- answer is not waited for, so nothing after it is sent.
  | .closePending :: _ => [.complete]
  -- The queue ended with a loss recorded after its last message: its end is
  -- checked like a message is, so the resync goes out, then complete.
  | .endLost :: _ => [.resync, .complete]

-- Every frame a stream sends, from its open check and its events.
def deliver : Open → List Event → List Frame
  -- A closing server completes the stream before it is ready.
  | .closing, _ => [.complete]
  -- A bad request sends its error, then completes.
  | .bad, _ => [.error, .complete]
  -- A good request says ready, then streams its events.
  | .good, events => .ready :: live events

-- What may follow ready: data any number of times, then complete alone, or
-- an error or a resync notice followed by complete.
def afterReady : List Frame → Bool
  -- Complete alone ends it.
  | [.complete] => true
  -- An error, then complete, ends it.
  | [.error, .complete] => true
  -- A resync notice, then complete, ends it.
  | [.resync, .complete] => true
  -- Data is followed by more of the same shape.
  | .data :: rest => afterReady rest
  -- Anything else is out of order.
  | _ => false

-- The only orders a subscriber may see: complete alone, an error then
-- complete, or ready followed by the shape above.
def ordered : List Frame → Bool
  -- Closed before it was ready.
  | [.complete] => true
  -- Refused at open.
  | [.error, .complete] => true
  -- Ready, then data and one ending.
  | .ready :: rest => afterReady rest
  -- Anything else is out of order.
  | _ => false

-- A ready stream's frames always have the shape that may follow ready.
theorem live_after_ready (events : List Event) : afterReady (live events) = true := by
  -- One step per event, using the shape of the rest.
  induction events with
  -- No events: complete alone.
  | nil => rfl
  -- An event: each kind keeps or ends the shape.
  | cons event rest ih =>
    cases event <;> simp [live, afterReady, ih]

-- Every stream sends its frames in an allowed order.
theorem deliver_ordered (check : Open) (events : List Event) :
    ordered (deliver check events) = true := by
  -- One case per open check.
  cases check
  -- A good request: ready, then the live shape.
  · simp [deliver, ordered, live_after_ready]
  -- A bad request: its error, then complete.
  · rfl
  -- A closing server: complete alone.
  · rfl

-- A ready stream's frames always end with complete.
theorem live_ends_complete (events : List Event) :
    (live events).getLast? = some .complete := by
  -- One step per event.
  induction events with
  -- No events: complete alone.
  | nil => rfl
  -- An event: each kind either ends with complete or adds data in front.
  | cons event rest ih =>
    cases event <;> simp [live, ih, List.getLast?_cons]

-- A ready stream sends complete exactly once.
theorem live_one_complete (events : List Event) :
    (live events).count .complete = 1 := by
  -- One step per event.
  induction events with
  -- No events: the one complete.
  | nil => rfl
  -- An event: data adds no complete, every ending adds exactly one.
  | cons event rest ih =>
    cases event <;> simp [live, ih]

-- A ready stream that meets a loss, at a message or at the queue's end,
-- sends the resync notice and never reads the loss as a plain complete.
theorem live_reports_a_loss (before after : List Event) :
    live (before ++ .lost :: after) = live (before ++ [.lost])
    ∧ live (before ++ .endLost :: after) = live (before ++ [.endLost]) := by
  -- Both events send resync then complete, so nothing after either is reached
  -- and the frames in front are the same: two inductions, one per event.
  constructor
  · -- A loss met as a message.
    induction before with
    | nil => rfl
    | cons first rest ih => cases first <;> simp [live, ih]
  · -- A loss met at the queue's end.
    induction before with
    | nil => rfl
    | cons first rest ih => cases first <;> simp [live, ih]

-- Every stream ends with complete.
theorem deliver_ends_complete (check : Open) (events : List Event) :
    (deliver check events).getLast? = some .complete := by
  -- One case per open check.
  cases check
  -- A good request: ready in front of the live frames.
  · simp [deliver, List.getLast?_cons, live_ends_complete]
  -- A bad request: its error, then complete.
  · rfl
  -- A closing server: complete alone.
  · rfl

-- Every stream sends complete exactly once: since it is also the last
-- frame, nothing ever follows it.
theorem deliver_one_complete (check : Open) (events : List Event) :
    (deliver check events).count .complete = 1 := by
  -- One case per open check.
  cases check
  -- A good request: ready adds no complete.
  · simp [deliver, live_one_complete]
  -- A bad request: its error, then complete.
  · rfl
  -- A closing server: complete alone.
  · rfl

-- Whether the server closes at this event: between updates, or while an
-- update's callback is pending.
def closes : Event → Bool
  -- Closing between updates.
  | .close => true
  -- Closing while a callback is pending.
  | .closePending => true
  -- Every other event goes on streaming or ends without closing.
  | _ => false

-- Once the server is closing, whether between updates or while a callback is
-- pending, no later event (nor the pending answer) changes what the stream
-- sends: it completes at that point.
theorem closing_ends_live (before after : List Event) (event : Event)
    (h : closes event = true) :
    live (before ++ event :: after) = live (before ++ [.close]) := by
  -- One step per event before closing.
  induction before with
  -- Closing comes first: complete alone either way.
  | nil => cases event <;> simp_all [closes, live]
  -- An earlier event: the same frames in front, or the same ending.
  | cons first rest ih =>
    cases first <;> simp [live, ih]

end DeliveryFrameOrder
