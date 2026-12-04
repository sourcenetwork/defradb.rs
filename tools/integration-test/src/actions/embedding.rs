//! A local embedding model for tests, and the action that reads what it embedded.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};

use regolith::sync::{Atom, OnceCell};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// The capture an `@embedding` directive takes its arguments from:
/// `provider: "openai", model: "...", url: "..."`.
pub const EMBEDDING_CAPTURE: &str = "embedding";
/// The words the model's vectors count, one dimension each.
pub const EMBEDDING_WORDS: [&str; 3] = ["rivers", "engines", "music"];
/// The capture holding the test model's name, for an `@embedding` that names
/// its model or replaces it in a switch.
pub const MODEL_CAPTURE: &str = "embeddingModel";
/// The path under which the model answers every vector moved by the number
/// after it in each dimension, as another model would answer the same text.
const SHIFT_PATH: &str = "/shift/";
const SEEN_CAPTURE: &str = "embeddingSeen";

/// What the model answers for `text`: how often each of [`EMBEDDING_WORDS`]
/// occurs in it.
pub fn embedding_of(text: &str) -> Vec<f64> {
    EMBEDDING_WORDS
        .iter()
        .map(|word| text.matches(word).count() as f64)
        .collect()
}

/// What the Ollama `prompt` endpoint answers for `text`: 2-dimensional vector
/// counting `rivers` and `music`, so switches from OpenAI (3d) to Ollama (2d)
/// exercise both provider and dimension changes.
pub fn prompt_embedding_of(text: &str) -> Vec<f64> {
    ["rivers", "music"]
        .iter()
        .map(|word| text.matches(word).count() as f64)
        .collect()
}

/// The URL of the test model that answers each vector moved by `shift`, for
/// a node whose `@embedding` gives no URL of its own.
pub fn shifted_model_url(shift: u32) -> String {
    format!("{}{SHIFT_PATH}{shift}", model().url)
}

/// An OpenAI-compatible model on a local port that records every text it
/// embeds under the model name it was asked with.
struct Model {
    url: String,
    embedded: Atom<Vec<(String, Vec<String>)>>,
    reject_text: Atom<Vec<(String, String)>>,
    /// The model names that answer every request with a server error.
    failing: Atom<Vec<String>>,
    /// The model names that answer each request only after this many ms.
    delays: Atom<Vec<(String, u64)>>,
    runs: AtomicU64,
}

fn model() -> &'static Model {
    static MODEL: OnceCell<Model> = OnceCell::new();
    // Two tests racing here bind two ports; every caller gets the winner's.
    MODEL.get_or_init_racy(|| {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the embedding model");
        let url = format!("http://{}", listener.local_addr().expect("model address"));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || answer(stream));
            }
        });
        Model {
            url,
            embedded: Atom::new(Vec::new()),
            reject_text: Atom::new(Vec::new()),
            failing: Atom::new(Vec::new()),
            delays: Atom::new(Vec::new()),
            runs: AtomicU64::new(0),
        }
    })
}

fn answer(mut stream: TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone the stream"));
    let mut length = 0;
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let shift = line
        .split_whitespace()
        .nth(1)
        .and_then(|path| path.strip_prefix(SHIFT_PATH))
        .and_then(|rest| rest.split('/').next())
        .and_then(|shift| shift.parse::<f64>().ok())
        .unwrap_or(0.0);
    line.clear();
    while reader.read_line(&mut line).is_ok_and(|read| read > 0) {
        let header = line.trim().to_ascii_lowercase();
        if header.is_empty() {
            break;
        }
        if let Some(value) = header.strip_prefix("content-length:") {
            length = value.trim().parse().unwrap_or(0);
        }
        line.clear();
    }
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let name = request["model"].as_str().unwrap_or_default().to_owned();
    let is_ollama_prompt = request.get("prompt").is_some();
    let texts: Vec<String> = if let Some(prompt) = request["prompt"].as_str() {
        vec![prompt.to_owned()]
    } else {
        match &request["input"] {
            Value::String(text) => vec![text.clone()],
            other => serde_json::from_value(other.clone()).unwrap_or_default(),
        }
    };
    if model().failing.load_clone().contains(&name)
        || model()
            .reject_text
            .load_clone()
            .iter()
            .any(|(target, needle)| {
                *target == name && texts.iter().any(|text| text.contains(needle))
            })
    {
        let _ = write!(
            stream,
            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        return;
    }
    model().embedded.rcu(|embedded| {
        let mut embedded = embedded.clone();
        embedded.push((name.clone(), texts.clone()));
        embedded
    });
    if let Some((_, ms)) = model()
        .delays
        .load_clone()
        .iter()
        .find(|(delayed, _)| *delayed == name)
    {
        std::thread::sleep(std::time::Duration::from_millis(*ms));
    }
    let body = if is_ollama_prompt {
        let embedding: Vec<f64> = prompt_embedding_of(texts.first().map_or("", String::as_str))
            .iter()
            .map(|v| v + shift)
            .collect();
        json!({ "embedding": embedding }).to_string()
    } else {
        let data: Vec<Value> = texts
            .iter()
            .enumerate()
            .map(|(index, text)| {
                let embedding: Vec<f64> = embedding_of(text).iter().map(|v| v + shift).collect();
                json!({ "index": index, "embedding": embedding })
            })
            .collect();
        json!({ "data": data }).to_string()
    };
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// The test's embedding model. Returns `{"embedded": [...]}`, the texts it
/// embedded for this run since the last call. `failing` makes it answer 500.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingModel {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failing: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reject_text: Option<String>,
    /// Answer each request of this model only after this many milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_max_batch: Option<usize>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for EmbeddingModel {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run_mut(&self, state: &mut State) -> Result<Value, Failure> {
        self.common.plain(Self::name())?;
        let model = model();
        if !state.captures.contains_key(EMBEDDING_CAPTURE) {
            // A model per run, so another run's cached vectors never hide a call.
            let name = format!("test-model-{}", model.runs.fetch_add(1, Ordering::Relaxed));
            state.captures.insert(
                EMBEDDING_CAPTURE.to_owned(),
                json!(format!(
                    r#"provider: "openai", model: "{name}", url: "{}""#,
                    model.url
                )),
            );
            state.captures.insert(MODEL_CAPTURE.to_owned(), json!(name));
            state.captures.insert(SEEN_CAPTURE.to_owned(), json!(0));
        }
        let name = state.captures[MODEL_CAPTURE]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if let Some(failing) = self.failing {
            model.failing.rcu(|names| {
                let mut names: Vec<String> =
                    names.iter().filter(|n| **n != name).cloned().collect();
                if failing {
                    names.push(name.clone());
                }
                names
            });
        }
        if let Some(ms) = self.delay_ms {
            model.delays.rcu(|rules| {
                let mut rules = rules.clone();
                rules.push((name.clone(), ms));
                rules
            });
        }
        if let Some(needle) = &self.reject_text {
            model.reject_text.rcu(|rules| {
                let mut rules = rules.clone();
                rules.push((name.clone(), needle.clone()));
                rules
            });
        }
        let seen = state.captures[SEEN_CAPTURE].as_u64().unwrap_or(0) as usize;
        let batches: Vec<Vec<String>> = model
            .embedded
            .load_clone()
            .into_iter()
            .filter(|(model, _)| *model == name)
            .map(|(_, batch)| batch)
            .collect();
        let new_batches = &batches[seen.min(batches.len())..];
        if let Some(expected) = self.expected_max_batch {
            let actual = new_batches.iter().map(Vec::len).max().unwrap_or_default();
            if actual != expected {
                return Err(Failure::operation(format!(
                    "largest embedding batch had {actual} texts, expected {expected}"
                )));
            }
        }
        let texts: Vec<&String> = new_batches.iter().flatten().collect();
        state
            .captures
            .insert(SEEN_CAPTURE.to_owned(), json!(batches.len()));
        Ok(json!({ "embedded": texts }))
    }
}

impl Action for EmbeddingModel {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
