//! A local embedding model for tests, and the action that reads what it embedded.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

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
/// its model but takes its URL from the node.
pub const MODEL_CAPTURE: &str = "embeddingModel";
/// The path under which the model answers every vector moved by the number
/// after it in each dimension, as another model would answer the same text.
const SHIFT_PATH: &str = "/shift/";
/// The same model as [`EMBEDDING_CAPTURE`], asked in Ollama's form:
/// `provider: "ollama", model: "...", url: "..."`.
pub const OLLAMA_CAPTURE: &str = "ollamaEmbedding";
/// The capture an `@embedding` directive takes the arguments of a model from
/// that takes every request and answers none.
pub const HANGING_CAPTURE: &str = "embeddingHanging";
const HANG_PATH: &str = "/hang";
const SEEN_CAPTURE: &str = "embeddingSeen";
const REFUSED_CAPTURE: &str = "embeddingRefused";

/// The longest a held request waits for its release, and a step for a request.
const HOLD_TIMEOUT: Duration = Duration::from_secs(60);
const HOLD_POLL: Duration = Duration::from_millis(2);

/// What the model answers for `text`: how often each of [`EMBEDDING_WORDS`]
/// occurs in it.
pub fn embedding_of(text: &str) -> Vec<f64> {
    EMBEDDING_WORDS
        .iter()
        .map(|word| text.matches(word).count() as f64)
        .collect()
}

/// What one call to the model does, by the place of that call in the
/// model's `outcomes`: answer, fail, or answer late.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    /// Answers with a vector for each text it was asked for.
    Ok,
    /// Answers 500 and records nothing, as a provider whose call failed. The
    /// client retries a 500 up to its attempts, so a call that must fail
    /// takes that many `Fail` entries in a row.
    Fail,
    /// Answers only after this many milliseconds.
    Delay(u64),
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
    /// The texts the model refused as too long, by model name.
    refused: Atom<Vec<(String, String)>>,
    /// Per model name: the most characters a text may take, whether the model
    /// reports that limit in its metadata, and whether it names that limit in a refusal.
    limits: Atom<Vec<(String, u32, bool, bool)>>,
    /// The model names that answer every request with a server error.
    failing: Atom<Vec<String>>,
    /// The model names that hold back every answer.
    holding: Atom<Vec<String>>,
    /// The requests held back now, by the model name each asks.
    held: Atom<Vec<String>>,
    /// Texts a model refuses with 400, and texts it answers with a vector of
    /// two dimensions: model names with a part of the text.
    marked_refused: Atom<Vec<(String, String)>>,
    short: Atom<Vec<(String, String)>>,
    /// How many texts each answered request asked for.
    requests: Atom<Vec<(String, usize)>>,
    /// How many texts each request a scripted `Fail` answered 500 to asked for.
    failed_requests: Atom<Vec<(String, usize)>>,
    /// The model names that answer each request only after this many ms.
    delays: Atom<Vec<(String, u64)>>,
    /// Each model name's calls, scripted by the place of the call in them.
    outcomes: Atom<Vec<(String, Vec<Outcome>)>>,
    /// How many calls each model name has taken.
    calls: Atom<Vec<(String, usize)>>,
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
            refused: Atom::new(Vec::new()),
            limits: Atom::new(Vec::new()),
            failing: Atom::new(Vec::new()),
            holding: Atom::new(Vec::new()),
            held: Atom::new(Vec::new()),
            marked_refused: Atom::new(Vec::new()),
            short: Atom::new(Vec::new()),
            requests: Atom::new(Vec::new()),
            failed_requests: Atom::new(Vec::new()),
            delays: Atom::new(Vec::new()),
            outcomes: Atom::new(Vec::new()),
            calls: Atom::new(Vec::new()),
            runs: AtomicU64::new(0),
        }
    })
}

/// Waits while the model `name` holds back its answers.
fn hold(name: &str) {
    let model = model();
    let holding = || model.holding.load_clone().iter().any(|n| n == name);
    if !holding() {
        return;
    }
    let start = Instant::now();
    model.held.rcu(|held| {
        let mut held = held.clone();
        held.push(name.to_owned());
        held
    });
    while holding() && start.elapsed() < HOLD_TIMEOUT {
        std::thread::sleep(HOLD_POLL);
    }
    model.held.rcu(|held| {
        let mut held = held.clone();
        if let Some(at) = held.iter().position(|n| n == name) {
            held.swap_remove(at);
        }
        held
    });
}

/// What the call `name` is taking now does: its scripted outcome at the
/// place of that call, `Ok` once the script runs out.
fn outcome(name: &str) -> Outcome {
    let model = model();
    let mut taken = 0;
    model.calls.rcu(|calls| {
        let mut calls = calls.clone();
        match calls.iter_mut().find(|(called, _)| called == name) {
            Some((_, count)) => {
                *count += 1;
                taken = *count;
            }
            None => {
                calls.push((name.to_owned(), 1));
                taken = 1;
            }
        }
        calls
    });
    model
        .outcomes
        .load_clone()
        .iter()
        .find(|(scripted, _)| scripted == name)
        .map_or(Outcome::Ok, |(_, script)| scripted_outcome(script, taken))
}

/// What the `taken`th call after the script was installed does, counting from
/// one: its entry, and `Ok` for every call past the end.
fn scripted_outcome(script: &[Outcome], taken: usize) -> Outcome {
    script
        .get(taken.saturating_sub(1))
        .copied()
        .unwrap_or(Outcome::Ok)
}

/// Answers `status` with a body that repeats what it was sent, as some
/// providers do.
fn refuse(stream: &mut TcpStream, status: &str, texts: &[String], key: &str) {
    let body = json!({ "error": format!("cannot embed {texts:?} for {key}") }).to_string();
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// Whether `texts` holds a text with a part `marked` names for the model.
fn is_marked(marked: &Atom<Vec<(String, String)>>, name: &str, texts: &[String]) -> bool {
    marked
        .load_clone()
        .iter()
        .any(|(model, part)| model == name && texts.iter().any(|text| text.contains(part)))
}

fn answer(mut stream: TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone the stream"));
    let mut length = 0;
    let mut line = String::new();
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }
    let shift = request_line
        .split_whitespace()
        .nth(1)
        .and_then(|path| path.strip_prefix(SHIFT_PATH))
        .and_then(|rest| rest.split('/').next())
        .and_then(|shift| shift.parse::<f64>().ok())
        .unwrap_or(0.0);
    let mut key = String::new();
    while reader.read_line(&mut line).is_ok_and(|read| read > 0) {
        let header = line.trim().to_ascii_lowercase();
        if header.is_empty() {
            break;
        }
        if let Some(value) = header.strip_prefix("authorization:") {
            key = value.trim().to_owned();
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
    // A shifted model answers under `/shift/<n>`, then the provider's own path.
    let path = path
        .strip_prefix(SHIFT_PATH)
        .and_then(|rest| rest.find('/').map(|at| &rest[at..]))
        .unwrap_or(path);
    let hangs = path.starts_with(HANG_PATH);
    if method == "GET" {
        if let Some(name) = path.strip_prefix("/models/") {
            if let Some((_, limit, _, _)) = model()
                .limits
                .load_clone()
                .into_iter()
                .find(|(model, _, reported, _)| model == name && *reported)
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
            .find(|(model, _, reported, _)| model == name && *reported)
        {
            Some((_, limit, _, _)) => json!({ "model_info": { "mock.context_length": limit } }),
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
    if method != "POST" || (path != "/embeddings" && !hangs) {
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
    if hangs {
        std::thread::sleep(HOLD_TIMEOUT);
        return;
    }
    let scripted = outcome(&name);
    if scripted == Outcome::Fail {
        model().failed_requests.rcu(|failed| {
            let mut failed = failed.clone();
            failed.push((name.clone(), texts.len()));
            failed
        });
        refuse(&mut stream, "500 Internal Server Error", &texts, &key);
        return;
    }
    let rejects = model()
        .reject_text
        .load_clone()
        .iter()
        .any(|(target, needle)| *target == name && texts.iter().any(|text| text.contains(needle)));
    if rejects || model().failing.load_clone().contains(&name) {
        refuse(&mut stream, "500 Internal Server Error", &texts, &key);
        return;
    }
    hold(&name);
    if is_marked(&model().marked_refused, &name, &texts) {
        refuse(&mut stream, "400 Bad Request", &texts, &key);
        return;
    }
    let limit = model()
        .limits
        .load_clone()
        .into_iter()
        .find(|(model, _, _, _)| *model == name);
    if let Some((_, limit, reported, names_limit)) = limit {
        let over: Vec<String> = texts
            .iter()
            .filter(|text| text.chars().count() > limit as usize)
            .cloned()
            .collect();
        if !over.is_empty() {
            model().refused.rcu(|refused| {
                let mut refused = refused.clone();
                refused.extend(over.iter().map(|text| (name.clone(), text.clone())));
                refused
            });
            let longest = over
                .iter()
                .map(|text| text.chars().count())
                .max()
                .unwrap_or_default();
            let (status, body) = match (prompt, reported, names_limit) {
                (Some(_), _, _) => (
                    "500 Internal Server Error",
                    json!({ "error": "the input length exceeds the context length" }),
                ),
                (None, _, true) => (
                    "400 Bad Request",
                    json!({ "error": { "message": format!(
                        "This model's maximum context length is {} tokens, however you requested {longest} tokens",
                        decimal_with_commas(limit)
                    ) } }),
                ),
                (None, _, false) => (
                    "400 Bad Request",
                    json!({ "error": { "message": "input too long" } }),
                ),
            };
            let body = body.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            return;
        }
    }
    model().requests.rcu(|requests| {
        let mut requests = requests.clone();
        requests.push((name.clone(), texts.len()));
        requests
    });
    model().embedded.rcu(|embedded| {
        let mut embedded = embedded.clone();
        embedded.push((name.clone(), texts.clone()));
        embedded
    });
    let data: Vec<Value> = texts
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let mut embedding: Vec<f64> = embedding_of(text).iter().map(|v| v + shift).collect();
            if is_marked(&model().short, &name, std::slice::from_ref(text)) {
                embedding.truncate(2);
            }
            json!({ "index": index, "embedding": embedding })
        })
        .collect();
    let scripted = match scripted {
        Outcome::Delay(ms) => Some(ms),
        _ => None,
    };
    let delayed = scripted.or_else(|| {
        model()
            .delays
            .load_clone()
            .iter()
            .find(|(delayed, _)| *delayed == name)
            .map(|(_, ms)| *ms)
    });
    if let Some(ms) = delayed {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    let body = match prompt {
        Some(text) => {
            // Ollama's answer is normalized, so it may not be all zeros: a
            // text naming neither word answers its length instead.
            let counted = prompt_embedding_of(text);
            let embedding: Vec<f64> = if counted.iter().all(|v| *v == 0.0) {
                vec![1.0, text.len() as f64]
            } else {
                counted.iter().map(|v| v + shift).collect()
            };
            json!({ "embedding": embedding })
        }
        None => json!({ "data": data }),
    }
    .to_string();
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn decimal_with_commas(value: u32) -> String {
    let digits = value.to_string();
    let mut formatted = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            formatted.push(',');
        }
        formatted.push(digit);
    }
    formatted
}

/// The test's embedding model. Returns `{"embedded": [...]}`, the texts it
/// embedded for this run since the last call, and `"refused": [...]`, the
/// texts it refused as too long since the last call, when there are any.
/// `failing` makes it answer 500, `holding` makes it hold back its answers,
/// `refuses` makes it answer 400 to a request with that part of a text, and
/// `shortens` answers a text with that part with two dimensions; an empty
/// part ends that. `awaits_request` waits until a request is held back, and
/// `counts_requests` adds how many texts each answered request of the run
/// asked for under `requests`, and each request a scripted `fail` answered
/// 500 to under `failedRequests`. `maxInputTokens` makes it refuse a text of
/// more tokens, a token being a character, naming the limit, and report the
/// limit in its metadata;
/// `unreportedLimit` refuses the same way but reports no metadata limit;
/// `refusalNamesLimit` makes that refusal name the limit. `outcomes` scripts
/// the run's requests one by one, in arrival order: entry `n` decides what the
/// `n`th request after the script was installed does (entry 0 is the first),
/// and every request past the end of the script answers. A `fail` entry throws
/// the request away and answers none of its texts, so it is asked for them
/// again, and three of them in a row end one request's attempts only when that
/// request is the only one in flight; a `delay` entry answers its request that
/// many milliseconds late.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingModel {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outcomes: Vec<Outcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failing: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holding: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refuses: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortens: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub awaits_request: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub counts_requests: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_input_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unreported_limit: Option<u32>,
    /// Whether `unreportedLimit` names its limit in the refusal, with
    /// thousands separated by commas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal_names_limit: Option<bool>,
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
            state.captures.insert(
                HANGING_CAPTURE.to_owned(),
                json!(format!(
                    r#"provider: "openai", model: "{name}", url: "{}{HANG_PATH}""#,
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
        for (names, set) in [
            (&model.failing, self.failing),
            (&model.holding, self.holding),
        ] {
            let Some(set) = set else { continue };
            names.rcu(|names| {
                let mut names: Vec<String> =
                    names.iter().filter(|n| **n != name).cloned().collect();
                if set {
                    names.push(name.clone());
                }
                names
            });
        }
        let limit = match (self.max_input_tokens, self.unreported_limit) {
            (Some(limit), _) => Some((limit, true, true)),
            (None, Some(limit)) => Some((limit, false, self.refusal_names_limit.unwrap_or(false))),
            (None, None) => None,
        };
        if let Some((limit, reported, names_limit)) = limit {
            model.limits.rcu(|limits| {
                let mut limits: Vec<(String, u32, bool, bool)> = limits
                    .iter()
                    .filter(|(seen, _, _, _)| *seen != name)
                    .cloned()
                    .collect();
                limits.push((name.clone(), limit, reported, names_limit));
                limits
            });
        }
        if let Some(ms) = self.delay_ms {
            model.delays.rcu(|rules| {
                let mut rules = rules.clone();
                rules.push((name.clone(), ms));
                rules
            });
        }
        if !self.outcomes.is_empty() {
            model.outcomes.rcu(|scripts| {
                let mut scripts = scripts.clone();
                scripts.retain(|(scripted, _)| *scripted != name);
                scripts.push((name.clone(), self.outcomes.clone()));
                scripts
            });
            // The script counts from its own install, not from the run's start.
            model.calls.rcu(|calls| {
                let mut calls = calls.clone();
                calls.retain(|(called, _)| *called != name);
                calls.push((name.clone(), 0));
                calls
            });
        }
        if let Some(needle) = &self.reject_text {
            model.reject_text.rcu(|rules| {
                let mut rules = rules.clone();
                rules.push((name.clone(), needle.clone()));
                rules
            });
        }
        for (marked, part) in [
            (&model.marked_refused, &self.refuses),
            (&model.short, &self.shortens),
        ] {
            let Some(part) = part else { continue };
            marked.rcu(|marked| {
                let mut marked = marked.clone();
                match part.is_empty() {
                    true => marked.retain(|(model, _)| *model != name),
                    false => marked.push((name.clone(), part.clone())),
                }
                marked
            });
        }
        if self.awaits_request {
            let start = Instant::now();
            while !model.held.load_clone().contains(&name) {
                if start.elapsed() >= HOLD_TIMEOUT {
                    return Err(Failure::operation(format!(
                        "no request reached the model within {HOLD_TIMEOUT:?}"
                    )));
                }
                std::thread::sleep(HOLD_POLL);
            }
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
        let refused: Vec<String> = model
            .refused
            .load_clone()
            .into_iter()
            .filter(|(model, _)| *model == name)
            .map(|(_, text)| text)
            .collect();
        let refused_seen = state
            .captures
            .get(REFUSED_CAPTURE)
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        state
            .captures
            .insert(REFUSED_CAPTURE.to_owned(), json!(refused.len()));
        let refused = &refused[refused_seen.min(refused.len())..];
        let mut result = match refused {
            [] => json!({ "embedded": texts }),
            refused => json!({ "embedded": texts, "refused": refused }),
        };
        if self.counts_requests {
            let mut requests: Vec<usize> = model
                .requests
                .load_clone()
                .into_iter()
                .filter(|(model, _)| *model == name)
                .map(|(_, texts)| texts)
                .collect();
            requests.sort_unstable_by(|a, b| b.cmp(a));
            result["requests"] = json!(requests);
            let mut failed: Vec<usize> = model
                .failed_requests
                .load_clone()
                .into_iter()
                .filter(|(model, _)| *model == name)
                .map(|(_, texts)| texts)
                .collect();
            failed.sort_unstable_by(|a, b| b.cmp(a));
            result["failedRequests"] = json!(failed);
        }
        Ok(result)
    }
}

impl Action for EmbeddingModel {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

#[cfg(test)]
mod tests {
    use super::{scripted_outcome, Outcome};

    #[test]
    fn a_script_decides_its_calls_in_order_and_answers_the_ones_after_them() {
        let script = [Outcome::Fail, Outcome::Delay(5)];
        assert_eq!(scripted_outcome(&script, 1), Outcome::Fail);
        assert_eq!(scripted_outcome(&script, 2), Outcome::Delay(5));
        assert_eq!(scripted_outcome(&script, 3), Outcome::Ok);
        assert_eq!(scripted_outcome(&[], 1), Outcome::Ok);
    }
}
