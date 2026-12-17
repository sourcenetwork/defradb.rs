//! The radio of a test's nodes started with `localLinks`: an in-memory one
//! (`defra_pinc::MemoryRadio`) that stands in for a phone's Bluetooth, on
//! which every such node is a device the others can be brought in range of.
//! Local links are an embedder API, so these actions run under the
//! in-process client only.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::client_type::ClientType;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// How long `PeerPath` waits for the path it expects.
const PATH_TIMEOUT: Duration = Duration::from_secs(15);
/// How long `PeerPath` watches for no path: a link opens, proves and
/// connects in well under this on the in-memory radio.
const NO_PATH_HOLD: Duration = Duration::from_secs(3);

/// The radio place of node `name`, and its peer id.
fn on_radio(state: &State, name: &str) -> Result<(usize, String), Failure> {
    let node = state.node(name)?;
    let side = node
        .spec
        .local_links
        .as_ref()
        .map(|links| links.side)
        .ok_or_else(|| Failure::operation(format!("node {name} has no local links")))?;
    let address = node
        .peer_info()?
        .into_iter()
        .next()
        .ok_or_else(|| Failure::operation(format!("node {name} has no peer address")))?;
    Ok((side, crate::nodes::peer_id(&address).to_owned()))
}

fn in_process(state: &State, action: &str) -> Result<(), Failure> {
    match state.client_type() {
        ClientType::InProcess => Ok(()),
        client => Err(Failure::unsupported(format!(
            "{action} under {client:?}: local links are an embedder API"
        ))),
    }
}

/// The node and `target` come in range of each other: each one's radio sees
/// the other advertise its peer id, as two phones scanning do.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkInRange {
    pub target: String,
    /// Only the node sees `target`; `target` does not see it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub one_way: bool,
    /// The node's radio reports `target` lost right before it sees it,
    /// with nothing in between, so the node may take the loss and the
    /// newer sighting in one look.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lost_first: bool,
    /// `target` advertises the peer id of this node instead of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advertised_as: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for LinkInRange {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        in_process(state, Self::name())?;
        let radio = state
            .radio
            .as_ref()
            .ok_or_else(|| Failure::operation("no node has local links".to_owned()))?;
        let (me, my_id) = on_radio(state, self.common.node())?;
        let (them, their_id) = on_radio(state, &self.target)?;
        let advertised = match &self.advertised_as {
            Some(name) => on_radio(state, name)?.1,
            None => their_id,
        };
        if self.lost_first {
            radio.loses(me, them);
        }
        radio.sees(me, them, &advertised);
        if !self.one_way {
            radio.sees(them, me, &my_id);
        }
        Ok(json!({}))
    }
}

impl Action for LinkInRange {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// The node and `target` go out of range: each one's radio loses the other,
/// and every link between them closes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkOutOfRange {
    pub target: String,
    /// The links close, but the radios still see each other, so the nodes
    /// link again, as a channel that dropped while the phones stay near.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub still_seen: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for LinkOutOfRange {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        in_process(state, Self::name())?;
        let radio = state
            .radio
            .as_ref()
            .ok_or_else(|| Failure::operation("no node has local links".to_owned()))?;
        let (me, _) = on_radio(state, self.common.node())?;
        let (them, _) = on_radio(state, &self.target)?;
        if !self.still_seen {
            radio.loses(me, them);
            radio.loses(them, me);
        }
        radio.cut(me, them);
        Ok(json!({}))
    }
}

impl Action for LinkOutOfRange {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// The node's radio reports a second channel from `target` under the
/// handle of the link it has open to `target`, as a radio that reuses its
/// names would: `{"taken": bool}`. Fails with no link open to `target`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkReportedAgain {
    pub target: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for LinkReportedAgain {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        in_process(state, Self::name())?;
        let radio = state
            .radio
            .as_ref()
            .ok_or_else(|| Failure::operation("no node has local links".to_owned()))?;
        let (me, _) = on_radio(state, self.common.node())?;
        let (them, _) = on_radio(state, &self.target)?;
        let taken = radio
            .report_again(me, them)
            .ok_or_else(|| Failure::operation(format!("no link is open to {}", self.target)))?;
        Ok(json!({ "taken": taken }))
    }
}

impl Action for LinkReportedAgain {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// The next link the node's radio opens closes as soon as both ends have
/// reported it, before any byte crosses it: the node hears of the link and
/// of its close at once.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkCutNextOpen {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for LinkCutNextOpen {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        in_process(state, Self::name())?;
        let radio = state
            .radio
            .as_ref()
            .ok_or_else(|| Failure::operation("no node has local links".to_owned()))?;
        let (me, _) = on_radio(state, self.common.node())?;
        radio.cut_next_open(me);
        Ok(json!({}))
    }
}

impl Action for LinkCutNextOpen {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// The next link the node's radio is asked for cannot be opened: the radio
/// reports the open failed, as for a device out of reach.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkFailNextOpen {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for LinkFailNextOpen {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        in_process(state, Self::name())?;
        let radio = state
            .radio
            .as_ref()
            .ok_or_else(|| Failure::operation("no node has local links".to_owned()))?;
        let (me, _) = on_radio(state, self.common.node())?;
        radio.fail_next_open(me);
        Ok(json!({}))
    }
}

impl Action for LinkFailNextOpen {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// The handles of the links open between the node and `target`, as the
/// node's radio names them: `{"links": [number]}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkHandles {
    pub target: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for LinkHandles {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        in_process(state, Self::name())?;
        let radio = state
            .radio
            .as_ref()
            .ok_or_else(|| Failure::operation("no node has local links".to_owned()))?;
        let (me, _) = on_radio(state, self.common.node())?;
        let (them, _) = on_radio(state, &self.target)?;
        let links: Vec<u64> = radio
            .links_between(me, them)
            .into_iter()
            .map(|link| link.0)
            .collect();
        Ok(json!({ "links": links }))
    }
}

impl Action for LinkHandles {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// How the node's selected connection to `target` reaches it, from its peer
/// details: `{"path": "link" | "direct" | "relay" | null}`, null with no
/// connection. Waits up to 15 s for the expected path, since a link proves
/// its peer and pinc connects over it in the background. An expected null
/// path holds only if no path shows for 3 s: it is the path at the start,
/// before any link could prove, so its first sighting proves nothing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerPath {
    pub target: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for PeerPath {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        in_process(state, Self::name())?;
        let (_, target) = on_radio(state, &self.target)?;
        let node = state.node_on(self.common.node())?;
        let ops = node
            .p2p()
            .ok_or_else(|| Failure::operation("the node runs no P2P".to_owned()))?;
        let target = defra_node::TransportPeerId::new(target)
            .map_err(|error| Failure::operation(error.to_string()))?;
        let expect_none = self.expected_data == json!({ "path": null });
        let deadline = Instant::now()
            + if expect_none {
                NO_PATH_HOLD
            } else {
                PATH_TIMEOUT
            };
        loop {
            let details = state
                .block_on(ops.peer_details(&target))
                .map_err(|error| Failure::operation(error.to_string()))?;
            let path = details
                .pointer("/connection/path")
                .cloned()
                .unwrap_or(Value::Null);
            let answer = json!({ "path": path });
            let settled = if expect_none {
                answer != self.expected_data
            } else {
                answer == self.expected_data
            };
            if settled || Instant::now() >= deadline {
                return Ok(answer);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Action for PeerPath {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
