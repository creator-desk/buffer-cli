//! A Buffer on 127.0.0.1 that answers as docs/api.md says the real one
//! does: the GraphQL operations bfr sends (told apart by their operation
//! name) at `/`, and the tus upload service at `/uploads`. Invented
//! throughout: the answers are `tests/fixtures/buffer`.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

/// The key the stub accepts.
pub const KEY: &str = "synthetic-key";
pub const ORG: &str = "000000000000000000000b01";
pub const TIKTOK: &str = "000000000000000000000c01";
pub const INSTAGRAM: &str = "000000000000000000000c02";
pub const POST: &str = "000000000000000000000d01";
pub const ASSET: &str = "000000000000000000000e01";

pub fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/buffer/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

/// What it waits on, and what runs meanwhile.
pub type During = (&'static str, Box<dyn FnOnce() + Send>);

#[derive(Default)]
pub struct State {
    /// Every request: method, path, query, headers and body.
    pub requests: Vec<Req>,
    /// `account` answers two organizations.
    pub two_orgs: bool,
    /// The next request answers 429 with `Retry-After: 0`.
    pub throttle_once: bool,
    /// Every GraphQL request answers 429 for the 15-minute window.
    pub rate_limited: bool,
    /// `createPost` answers: "ok" (default), "invalid", "limit", "502".
    pub create: String,
    /// Every request of this GraphQL operation is refused (HTTP 403).
    pub refused: Option<&'static str>,
    /// The TikTok channel's queue is paused.
    pub paused: bool,
    /// Bytes received by the upload in parts.
    pub tus_received: u64,
    pub tus_length: u64,
    /// Run once while the first request of this GraphQL operation, or
    /// "upload", waits for its answer: another bfr at that moment.
    pub during: Option<During>,
}

pub struct Stub {
    pub root: String,
    pub state: Arc<Mutex<State>>,
}

impl Stub {
    pub fn start() -> Stub {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let root = format!("http://127.0.0.1:{port}");
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let shared = shared.clone();
                std::thread::spawn(move || handle(stream, &shared));
            }
        });
        Stub { root, state }
    }

    pub fn set(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.state.lock().unwrap());
    }

    pub fn requests(&self) -> Vec<Req> {
        self.state.lock().unwrap().requests.clone()
    }

    /// The GraphQL requests of operation `name`.
    pub fn ops(&self, name: &str) -> Vec<Req> {
        self.requests()
            .into_iter()
            .filter(|r| r.operation().as_deref() == Some(name))
            .collect()
    }

    pub fn uploads(&self) -> Vec<Req> {
        self.requests()
            .into_iter()
            .filter(|r| r.path.starts_with("/uploads"))
            .collect()
    }
}

#[derive(Clone, Debug)]
pub struct Req {
    pub method: String,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Req {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    /// The GraphQL operation's name: the word after `query`/`mutation`.
    pub fn operation(&self) -> Option<String> {
        let q = self.json()["query"].as_str()?.to_string();
        let mut words = q
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|w| !w.is_empty());
        match (words.next(), words.next()) {
            (Some("query" | "mutation"), Some(name)) => Some(name.to_string()),
            _ => None,
        }
    }

    pub fn variables(&self) -> Value {
        self.json()["variables"].clone()
    }
}

pub fn decode(s: &str) -> String {
    s.to_string()
}

fn read_req(stream: &mut TcpStream) -> Option<Req> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        reader.read_line(&mut h).ok()?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((n, v)) = h.split_once(':') {
            headers.push((n.trim().to_string(), v.trim().to_string()));
        }
    }
    let len: usize = headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; len];
    reader.read_exact(&mut body).ok()?;
    let (path, qs) = target.split_once('?').unwrap_or((&target, ""));
    let query = qs
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(n, v)| (n.to_string(), decode(v)))
        .collect();
    Some(Req {
        method,
        path: path.to_string(),
        query,
        headers,
        body,
    })
}

struct Answer {
    status: u16,
    body: String,
    headers: Vec<(&'static str, String)>,
}

fn answer(status: u16, body: impl Into<String>) -> Answer {
    Answer {
        status,
        body: body.into(),
        headers: Vec::new(),
    }
}

fn handle(mut stream: TcpStream, state: &Arc<Mutex<State>>) {
    let Some(req) = read_req(&mut stream) else {
        return;
    };
    let mut logged = req.clone();
    if logged.body.len() > 4096 {
        // An upload's bytes are counted, not kept.
        logged.body.clear();
    }
    state.lock().unwrap().requests.push(logged);
    let what = if req.path.starts_with("/uploads") {
        Some("upload".to_string())
    } else {
        req.operation()
    };
    let during = {
        let mut s = state.lock().unwrap();
        match &s.during {
            Some((on, _)) if Some(*on) == what.as_deref() => s.during.take(),
            _ => None,
        }
    };
    if let Some((_, run)) = during {
        run();
    }
    let a = route(&req, state);
    let mut head = format!(
        "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        a.status,
        a.body.len()
    );
    for (n, v) in &a.headers {
        head.push_str(&format!("{n}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(a.body.as_bytes());
}

fn limits(mut a: Answer) -> Answer {
    a.headers.push((
        "RateLimit",
        r#""15m"; r=148; t=897, "24h"; r=598; t=86397, "30d"; r=1998; t=696980"#.into(),
    ));
    a.headers.push((
        "RateLimit-Policy",
        r#""15m"; q=150; w=900; pk=:AAAA:, "24h"; q=600; w=86400; pk=:AAAA:, "30d"; q=2000; w=2592000; pk=:AAAA:"#.into(),
    ));
    a
}

fn route(req: &Req, state: &Arc<Mutex<State>>) -> Answer {
    {
        let mut s = state.lock().unwrap();
        if s.throttle_once {
            s.throttle_once = false;
            let mut a = answer(429, fixture("error-rate-limit.json"));
            a.headers.push(("Retry-After", "0".into()));
            return a;
        }
    }
    if req.header("Authorization") != Some(&format!("Bearer {KEY}")) {
        if req.path.starts_with("/uploads") {
            return answer(401, "Unauthorized");
        }
        // Buffer answers a bad key with HTTP 401 (seen 2026-12-11).
        return answer(401, fixture("error-unauthorized.json"));
    }
    if req.path.starts_with("/uploads") {
        return upload(req, state);
    }
    if req.method != "POST" || req.path != "/" {
        return answer(404, "");
    }
    if state.lock().unwrap().rate_limited {
        let mut a = answer(429, fixture("error-rate-limit.json"));
        a.headers.push(("Retry-After", "753".into()));
        a.headers.push(("RateLimit", r#""15m"; r=0; t=753"#.into()));
        return a;
    }
    limits(graphql(req, state))
}

fn graphql(req: &Req, state: &Arc<Mutex<State>>) -> Answer {
    let vars = req.variables();
    let op = req.operation().unwrap_or_default();
    let not_found = || answer(200, fixture("error-not-found.json"));
    if state.lock().unwrap().refused == Some(op.as_str()) {
        return answer(403, "");
    }
    match op.as_str() {
        "Account" | "Limits" => {
            let two = state.lock().unwrap().two_orgs;
            answer(
                200,
                fixture(if two {
                    "account-two-organizations.json"
                } else {
                    "account.json"
                }),
            )
        }
        "Channels" if vars["org"] == ORG => {
            let mut v: Value = serde_json::from_str(&fixture("channels.json")).unwrap();
            if state.lock().unwrap().paused {
                v["data"]["channels"][0]["isQueuePaused"] = true.into();
            }
            answer(200, v.to_string())
        }
        "Channels" => answer(200, r#"{"data":{"channels":[]}}"#),
        "Channel" => match vars["id"].as_str() {
            Some(TIKTOK) => {
                let mut v: Value = serde_json::from_str(&fixture("channel-tiktok.json")).unwrap();
                if state.lock().unwrap().paused {
                    v["data"]["channel"]["isQueuePaused"] = true.into();
                }
                answer(200, v.to_string())
            }
            Some(INSTAGRAM) => answer(200, fixture("channel-instagram-profile.json")),
            _ => not_found(),
        },
        "Post" => match vars["id"].as_str() {
            Some(POST) => answer(200, fixture("post-sent.json")),
            _ => not_found(),
        },
        "Posts" if vars["org"] == ORG => answer(200, fixture("posts-page.json")),
        "Posts" => answer(200, r#"{"data":{"posts":{"edges":[],"pageInfo":{"hasNextPage":false,"endCursor":null}}}}"#),
        "CreatePost" => {
            let input = &vars["input"];
            let ok = input["schedulingType"] == "automatic"
                && input["channelId"] == TIKTOK
                && input["assets"][0]["video"]["id"] == ASSET;
            if !ok {
                return answer(
                    200,
                    json!({"data":{"createPost":{"__typename":"InvalidInputError","message":"unexpected input"}}}).to_string(),
                );
            }
            let how = state.lock().unwrap().create.clone();
            match how.as_str() {
                "invalid" => answer(200, fixture("create-post-invalid.json")),
                "limit" => answer(200, fixture("create-post-limit.json")),
                "502" => answer(502, "<html>Bad Gateway</html>"),
                _ if input["mode"] == "customScheduled" => {
                    let mut v: Value =
                        serde_json::from_str(&fixture("create-post.json")).unwrap();
                    v["data"]["createPost"]["post"]["dueAt"] = input["dueAt"].clone();
                    answer(200, v.to_string())
                }
                _ => answer(200, fixture("create-post-queued.json")),
            }
        }
        "DeletePost" => match vars["id"].as_str() {
            Some(POST) => answer(200, fixture("delete-post.json")),
            _ => not_found(),
        },
        "Assets" => answer(200, fixture("assets.json")),
        _ => answer(
            200,
            json!({"errors":[{"message":format!("Cannot query `{op}`"),"extensions":{"code":"GRAPHQL_VALIDATION_FAILED"}}]}).to_string(),
        ),
    }
}

/// The tus service: a whole file in the POST that creates the upload, or a
/// POST with no body and then PATCHes.
fn upload(req: &Req, state: &Arc<Mutex<State>>) -> Answer {
    if req.header("Tus-Resumable") != Some("1.0.0") {
        return answer(412, "Tus-Resumable header missing");
    }
    let length: u64 = req
        .header("Upload-Length")
        .and_then(|l| l.parse().ok())
        .unwrap_or(0);
    match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/uploads") => {
            let meta = req.header("Upload-Metadata").unwrap_or("");
            if !meta.contains("filename ") || !meta.contains("organizationId ") {
                return answer(
                    400,
                    r#"{"error":"filename and organizationId are required"}"#,
                );
            }
            if req.body.is_empty() {
                let mut s = state.lock().unwrap();
                s.tus_length = length;
                s.tus_received = 0;
                let mut a = answer(201, "");
                a.headers
                    .push(("Location", "/uploads/00000000000000000000f001".into()));
                return a;
            }
            if req.body.len() as u64 != length {
                return answer(400, r#"{"error":"Upload-Length does not match the body"}"#);
            }
            answer(201, fixture("upload-video.json"))
        }
        ("PATCH", "/uploads/00000000000000000000f001") => {
            let offset: u64 = req
                .header("Upload-Offset")
                .and_then(|l| l.parse().ok())
                .unwrap_or(u64::MAX);
            let mut s = state.lock().unwrap();
            if offset != s.tus_received {
                return answer(409, "Upload-Offset does not match");
            }
            s.tus_received += req.body.len() as u64;
            if s.tus_received >= s.tus_length {
                answer(200, fixture("upload-video.json"))
            } else {
                answer(204, "")
            }
        }
        _ => answer(404, ""),
    }
}
