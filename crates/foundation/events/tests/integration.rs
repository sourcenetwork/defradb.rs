#[cfg(feature = "channel")]
#[path = "integration/channel_bus_tests.rs"]
mod channel_bus_tests;
#[cfg(feature = "channel")]
#[path = "integration/document_changes.rs"]
mod document_changes;
#[path = "integration/event_tests.rs"]
mod event_tests;
#[cfg(feature = "channel")]
#[path = "integration/idle_subscriber_memory.rs"]
mod idle_subscriber_memory;
#[cfg(feature = "channel")]
#[path = "integration/replicator_completion.rs"]
mod replicator_completion;
