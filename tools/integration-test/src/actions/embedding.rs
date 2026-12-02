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
const MODEL_CAPTURE: &str = "embeddingModel";
/// The same model as [`EMBEDDING_CAPTURE`], asked in Ollama's form:
/// `provider: "ollama", model: "...", url: "..."`.
pub const OLLAMA_CAPTURE: &str = "ollamaEmbedding";
const SEEN_CAPTURE: &str = "embeddingSeen";

/// What the model answers for `text`: how often each of [`EMBEDDING_WORDS`]
/// occurs in it.
pub fn embedding_of(text: &str) -> Vec<f64> {
    EMBEDDING_WORDS
        .iter()
        .map(|word| text.matches(word).count() as f64)
        .collect()
}

/// An OpenAI-compatible model on a local port that records every text it
/// embeds under the model name it was asked with.
struct Model {
    url: String,
    embedded: Atom<Vec<(String, String)>>,
    limits: Atom<Vec<(String, u32)>>,
    /// The model names that answer every request with a server error.
    failing: Atom<Vec<String>>,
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
            limits: Atom::new(Vec::new()),
            failing: Atom::new(Vec::new()),
            runs: AtomicU64::new(0),
        }
    })
}

fn answer(mut stream: TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone the stream"));
    let mut length = 0;
    let mut line = String::new();
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }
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
    let mut request_parts = request_line.split_whitespace();
    let method = request_parts.next().unwrap_or_default();
    let path = request_parts.next().unwrap_or_default();
    if method == "GET" {
        if let Some(name) = path.strip_prefix("/models/") {
            if let Some((_, limit)) = model()
                .limits
                .load_clone()
                .into_iter()
                .find(|(model, _)| model == name)
            {
                let body = json!({ "max_input_tokens": limit }).to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                return;
            }
        }
        let _ = write!(
            stream,
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        return;
    }
    if method == "POST" && path == "/show" {
        let request: Value = serde_json::from_slice(&body).unwrap_or_default();
        let name = request["model"].as_str().unwrap_or_default();
        let body = match model()
            .limits
            .load_clone()
            .into_iter()
            .find(|(model, _)| model == name)
        {
            Some((_, limit)) => json!({ "model_info": { "mock.context_length": limit } }),
            None => json!({ "model_info": {} }),
        }
        .to_string();
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        return;
    }
    if method != "POST" || path != "/embeddings" {
        let _ = write!(
            stream,
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        return;
    }
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let name = request["model"].as_str().unwrap_or_default().to_owned();
    // Ollama's form asks for one `prompt`; the OpenAI form for `input`.
    let prompt = request["prompt"].as_str();
    let texts: Vec<String> = match (prompt, &request["input"]) {
        (Some(text), _) => vec![text.to_owned()],
        (None, Value::String(text)) => vec![text.clone()],
        (None, other) => serde_json::from_value(other.clone()).unwrap_or_default(),
    };
    if model().failing.load_clone().contains(&name) {
        let _ = write!(
            stream,
            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        return;
    }
    model().embedded.rcu(|embedded| {
        let mut embedded = embedded.clone();
        embedded.extend(texts.iter().map(|text| (name.clone(), text.clone())));
        embedded
    });
    let data: Vec<Value> = texts
        .iter()
        .enumerate()
        .map(|(index, text)| json!({ "index": index, "embedding": embedding_of(text) }))
        .collect();
    let body = match prompt {
        // Ollama's answer is normalized, so it may not be all zeros.
        Some(text) => json!({ "embedding": [1.0, text.len() as f64] }),
        None => json!({ "data": data }),
    }
    .to_string();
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
    pub max_input_tokens: Option<u32>,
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
            state.captures.insert(
                OLLAMA_CAPTURE.to_owned(),
                json!(format!(
                    r#"provider: "ollama", model: "{name}", url: "{}""#,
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
        if let Some(limit) = self.max_input_tokens {
            model.limits.rcu(|limits| {
                let mut limits: Vec<(String, u32)> = limits
                    .iter()
                    .filter(|(seen, _)| *seen != name)
                    .cloned()
                    .collect();
                limits.push((name.clone(), limit));
                limits
            });
        }
        let seen = state.captures[SEEN_CAPTURE].as_u64().unwrap_or(0) as usize;
        let texts: Vec<String> = model
            .embedded
            .load_clone()
            .into_iter()
            .filter(|(model, _)| *model == name)
            .map(|(_, text)| text)
            .collect();
        state
            .captures
            .insert(SEEN_CAPTURE.to_owned(), json!(texts.len()));
        Ok(json!({ "embedded": texts[seen.min(texts.len())..] }))
    }
}

impl Action for EmbeddingModel {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
