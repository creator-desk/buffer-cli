//! Buffer's GraphQL API with the API key: one POST per operation, retried on
//! Buffer's transient answers, and its errors mapped onto the family's exit
//! codes.
//!
//! Buffer answers HTTP 200 for most failures and puts them in the body: an
//! `errors` array with `extensions.code` for a refused key, a missing
//! resource or a server fault, and a typed `MutationError` inside `data` for
//! input it refuses. A rate limit is an HTTP 429 with `Retry-After`.
//!
//! Written against `pk_cli_core::transport::Transport`, so the unit tests
//! drive it with an in-memory transport and the binary with
//! `pk_cli_http::BlockingTransport`, which follows no redirect: the key
//! never travels to another host.

use std::cell::RefCell;
use std::time::Duration;

use pk_cli_core::transport::{HttpRequest, HttpResponse, Transport};
use pk_cli_core::{block_on, CliError, Reason};
use pk_cli_secrets::Secret;
use serde_json::{json, Value};

use crate::BIN;

/// Buffer's GraphQL endpoint.
pub const API_ROOT: &str = "https://api.buffer.com";

/// How many times one request is tried on a 429 or a server fault.
const ATTEMPTS: u32 = 3;

/// The longest wait between tries. Buffer's 15-minute window can ask for up
/// to 900 seconds; a wait that long is reported instead, so a scheduler can
/// decide.
pub const MAX_WAIT: Duration = Duration::from_secs(60);

/// The reason a rate-limited request carries in `--json`.
pub const RATE_LIMITED: Reason = Reason::Provider("rate_limited");

/// The reason of an error after which a change may or may not have been
/// made.
pub const OUTCOME_UNKNOWN: Reason = Reason::Provider("outcome_unknown");

/// The reason of a refusal because this video was already sent to this
/// channel, by any history beside the config.
pub const ALREADY_POSTED: Reason = Reason::Provider("already_posted");

/// The reason a refusal for Buffer's plan limits carries (queued posts per
/// channel on the free plan).
pub const LIMIT_REACHED: Reason = Reason::Provider("limit_reached");

/// Buffer refused the key: wrong, revoked or expired.
pub fn login_remedy() -> String {
    let bfr = crate::bfr();
    format!(
        "create a key at https://publish.buffer.com/settings/api and pipe it into `{bfr} auth \
         login --stdin`"
    )
}

/// Whether a request may be sent again after a server fault. A mutation is
/// not: Buffer may have carried it out before failing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Retry {
    Query,
    Mutation,
}

/// What Buffer's `RateLimit` headers said on the last answer: one entry per
/// window (`15m`, `24h`, `30d`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RateLimits {
    pub windows: Vec<Window>,
    pub credits: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub name: String,
    pub remaining: Option<u64>,
    pub resets_in: Option<u64>,
    pub quota: Option<u64>,
}

impl RateLimits {
    /// Read from a response's headers. A repeated header arrives as one
    /// value with its entries joined by `, `.
    pub fn from_response(resp: &HttpResponse) -> Option<RateLimits> {
        let live = resp.header_value("ratelimit")?;
        let mut windows: Vec<Window> = split_policies(live)
            .into_iter()
            .filter_map(|p| {
                let name = policy_name(p)?;
                Some(Window {
                    name,
                    remaining: policy_field(p, "r"),
                    resets_in: policy_field(p, "t"),
                    quota: None,
                })
            })
            .collect();
        if let Some(policies) = resp.header_value("ratelimit-policy") {
            for p in split_policies(policies) {
                if let (Some(name), Some(q)) = (policy_name(p), policy_field(p, "q")) {
                    if let Some(w) = windows.iter_mut().find(|w| w.name == name) {
                        w.quota = Some(q);
                    }
                }
            }
        }
        let credits = resp
            .header_value("buffer-ratelimit-credits")
            .and_then(|c| c.trim().parse().ok());
        Some(RateLimits { windows, credits })
    }

    pub fn to_json(&self) -> Value {
        let windows: Vec<Value> = self
            .windows
            .iter()
            .map(|w| {
                json!({
                    "window": w.name,
                    "remaining": w.remaining,
                    "quota": w.quota,
                    "resets_in_secs": w.resets_in,
                })
            })
            .collect();
        let mut v = json!({ "windows": windows });
        if let Some(c) = self.credits {
            v["credits"] = c.into();
        }
        v
    }
}

/// `"15m"; r=98; t=897, "24h"; r=598; t=86397` into its policies: split at
/// each comma followed by a quoted name.
fn split_policies(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let b = s.as_bytes();
    for (i, c) in b.iter().enumerate() {
        if *c == b',' && s[i + 1..].trim_start().starts_with('"') {
            out.push(s[start..i].trim());
            start = i + 1;
        }
    }
    out.push(s[start..].trim());
    out.into_iter().filter(|p| !p.is_empty()).collect()
}

fn policy_name(p: &str) -> Option<String> {
    let rest = p.trim().strip_prefix('"')?;
    Some(rest.split('"').next()?.to_string())
}

fn policy_field(p: &str, field: &str) -> Option<u64> {
    p.split(';').skip(1).find_map(|kv| {
        let (k, v) = kv.trim().split_once('=')?;
        (k.trim() == field).then(|| v.trim().parse().ok()).flatten()
    })
}

/// Buffer's API as one key.
pub struct Client<'a, T: Transport> {
    transport: &'a T,
    root: String,
    key: Secret,
    /// How a wait between tries is spent; the tests pass one that returns.
    pub sleep: fn(Duration),
    verbose: bool,
    /// The rate limits Buffer reported on the last answer.
    pub limits: RefCell<Option<RateLimits>>,
}

impl<'a, T: Transport> Client<'a, T> {
    pub fn new(transport: &'a T, root: impl Into<String>, key: Secret) -> Self {
        Client {
            transport,
            root: root.into(),
            key,
            sleep: std::thread::sleep,
            verbose: false,
            limits: RefCell::new(None),
        }
    }

    pub fn verbose(mut self, on: bool) -> Self {
        self.verbose = on;
        self
    }

    pub fn is_verbose(&self) -> bool {
        self.verbose
    }

    pub fn transport(&self) -> &'a T {
        self.transport
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    /// `Authorization: Bearer <key>` on a request this client builds.
    pub fn authorize(&self, req: HttpRequest) -> HttpRequest {
        req.header("Authorization", format!("Bearer {}", self.key.expose()))
            .user_agent(BIN, env!("CARGO_PKG_VERSION"))
    }

    /// One GraphQL operation, retried on a 429 Buffer asks to wait out
    /// briefly, and for a query on a server fault. Answers the raw response
    /// whatever its status; only a request that never got an answer is an
    /// error here.
    pub fn send_raw(
        &self,
        query: &str,
        variables: &Value,
        retry: Retry,
    ) -> Result<HttpResponse, CliError> {
        let body = json!({ "query": query, "variables": variables }).to_string();
        let mut attempt = 0;
        loop {
            attempt += 1;
            let req = self
                .authorize(HttpRequest::new("POST", self.root.clone()))
                .header("Content-Type", "application/json")
                .header("Accept", "application/json")
                .body(body.clone());
            pk_cli_core::transport::require_secure_url(&req.url)?;
            if self.verbose {
                eprintln!("POST {} ({})", self.root, operation_name(query));
            }
            let resp = match block_on(self.transport.send(req)) {
                Ok(r) => r,
                Err(e) if retry == Retry::Mutation => {
                    return Err(unknown_outcome(e.message()));
                }
                Err(e) => return Err(e),
            };
            if let Some(l) = RateLimits::from_response(&resp) {
                if self.verbose {
                    let left: Vec<String> = l
                        .windows
                        .iter()
                        .filter_map(|w| w.remaining.map(|r| format!("{} {r}", w.name)))
                        .collect();
                    eprintln!("Buffer requests left: {}", left.join(", "));
                }
                *self.limits.borrow_mut() = Some(l);
            }
            let transient = match resp.status {
                429 => true,
                500 | 502 | 503 | 504 => retry == Retry::Query,
                200 => retry == Retry::Query && error_code(&resp) == Some("UNEXPECTED"),
                _ => false,
            };
            if !transient || attempt >= ATTEMPTS {
                return Ok(resp);
            }
            let wait = resp
                .retry_after(crate::now() as i64)
                .unwrap_or(Duration::from_secs(1 << attempt));
            if wait > MAX_WAIT {
                return Ok(resp);
            }
            if self.verbose {
                eprintln!(
                    "Buffer answered {}; trying again in {}s",
                    resp.status,
                    wait.as_secs()
                );
            }
            (self.sleep)(wait);
        }
    }

    /// A query's `data`, or the error Buffer answered with.
    pub fn query(&self, query: &str, variables: Value) -> Result<Value, CliError> {
        let resp = self.send_raw(query, &variables, Retry::Query)?;
        data(&resp)
    }

    /// A mutation's `data`. A server fault is not retried: the mutation may
    /// have run.
    pub fn mutate(&self, query: &str, variables: Value) -> Result<Value, CliError> {
        let resp = self.send_raw(query, &variables, Retry::Mutation)?;
        match data(&resp) {
            Err(e)
                if resp.status >= 500
                    || (resp.status == 200 && error_code(&resp) == Some("UNEXPECTED")) =>
            {
                Err(unknown_outcome(e.message()))
            }
            other => other,
        }
    }
}

/// The name after `query`/`mutation`, for `--verbose`: never the variables,
/// which hold captions and ids.
fn operation_name(query: &str) -> String {
    let mut words = query.split(|c: char| !c.is_alphanumeric() && c != '_');
    let words: Vec<&str> = words.by_ref().filter(|w| !w.is_empty()).take(2).collect();
    match words.as_slice() {
        [kind @ ("query" | "mutation"), name] => format!("{kind} {name}"),
        [first, ..] => first.to_string(),
        [] => "operation".into(),
    }
}

fn unknown_outcome(detail: &str) -> CliError {
    let bfr = crate::bfr();
    CliError::Upstream(format!(
        "Buffer did not confirm the change ({detail}); it may or may not have been made"
    ))
    .with_remedy(format!(
        "look before sending it again: `{bfr} posts list --channel <CHANNEL>` shows the queue, \
         and `{bfr} posts get --video <FILE>` finds a post by its video"
    ))
    .because(OUTCOME_UNKNOWN)
}

fn error_code(resp: &HttpResponse) -> Option<&'static str> {
    let v: Value = serde_json::from_str(&resp.body).ok()?;
    let code = v["errors"][0]["extensions"]["code"].as_str()?;
    [
        "UNAUTHORIZED",
        "FORBIDDEN",
        "NOT_FOUND",
        "UNEXPECTED",
        "RATE_LIMIT_EXCEEDED",
    ]
    .into_iter()
    .find(|c| *c == code)
}

/// A response's `data`, or its error mapped. Buffer can answer `errors`
/// alongside data that is still whole (a warning); that data is kept.
pub fn data(resp: &HttpResponse) -> Result<Value, CliError> {
    let v: Value = match serde_json::from_str(&resp.body) {
        Ok(v) => v,
        Err(_) if resp.status == 200 => {
            return Err(CliError::Upstream(
                "Buffer answered with a body that is not JSON".into(),
            ))
        }
        Err(_) => return Err(api_error(resp)),
    };
    if resp.status != 200 {
        return Err(api_error(resp));
    }
    let errors = v["errors"].as_array().filter(|e| !e.is_empty());
    let data = &v["data"];
    let whole = data
        .as_object()
        .is_some_and(|o| !o.is_empty() && o.values().all(|x| !x.is_null()));
    match errors {
        Some(_) if !whole => Err(api_error(resp)),
        _ if data.is_null() => Err(CliError::Upstream(
            "Buffer answered without data or errors".into(),
        )),
        _ => Ok(data.clone()),
    }
}

/// Control characters dropped and the length bounded: Buffer's words,
/// printed after ours.
pub fn printable(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect()
}

/// An error answer (an `errors` array, or an HTTP error status), mapped onto
/// the family's exit codes.
pub fn api_error(resp: &HttpResponse) -> CliError {
    let v: Value = serde_json::from_str(&resp.body).unwrap_or(Value::Null);
    let first = &v["errors"][0];
    let code = first["extensions"]["code"].as_str().map(str::to_string);
    let message = first["message"]
        .as_str()
        .or_else(|| v["error"].as_str())
        .or_else(|| v["message"].as_str())
        .map(|m| printable(m, 300));
    let status = resp.status;
    let said = match (&code, &message) {
        (Some(c), Some(m)) => format!(" ({c}: {m})"),
        (Some(c), None) => format!(" ({c})"),
        (None, Some(m)) => format!(" ({m})"),
        (None, None) => String::new(),
    };
    let what = if status == 200 {
        format!("Buffer refused the request{said}")
    } else {
        format!("Buffer answered {status}{said}")
    };
    // The HTTP status decides when it says more than the code: Buffer
    // answers a bad key with 401 and `UNAUTHENTICATED`, a code its docs do
    // not list.
    let code = match status {
        401 => "UNAUTHORIZED",
        403 => "FORBIDDEN",
        429 => "RATE_LIMIT_EXCEEDED",
        _ => code
            .as_deref()
            .unwrap_or(if status == 404 { "NOT_FOUND" } else { "" }),
    };
    match code {
        "UNAUTHORIZED" | "UNAUTHENTICATED" => CliError::Auth(what)
            .because(Reason::CredentialRefused)
            .with_remedy(login_remedy()),
        "FORBIDDEN" => CliError::Auth(what).because(Reason::Forbidden).with_remedy(
            "the key cannot reach this: check the id belongs to one of your organizations, \
                 and that the key has the scope (account:read, posts:read, posts:write, \
                 assets:read, assets:write)",
        ),
        "NOT_FOUND" => CliError::NotFound(what),
        "RATE_LIMIT_EXCEEDED" => rate_limited(resp, &v),
        "BAD_USER_INPUT" => CliError::Usage(what).because(Reason::BadRequest),
        "GRAPHQL_VALIDATION_FAILED" | "GRAPHQL_PARSE_FAILED" => {
            CliError::Upstream(what).because(Reason::BadRequest)
        }
        _ => CliError::Upstream(what),
    }
}

/// A 429: which window ran out, and when it resets.
fn rate_limited(resp: &HttpResponse, body: &Value) -> CliError {
    let window = body["errors"][0]["extensions"]["window"]
        .as_str()
        .map(str::to_string)
        .or_else(|| {
            RateLimits::from_response(resp).and_then(|l| {
                l.windows
                    .into_iter()
                    .find(|w| w.remaining == Some(0))
                    .map(|w| w.name)
            })
        });
    let wait = resp.retry_after(crate::now() as i64);
    let which = match window.as_deref() {
        Some("15m") => "the 15-minute request limit".to_string(),
        Some("24h") => "the 24-hour request limit".to_string(),
        Some("30d") => "the 30-day request limit".to_string(),
        Some(w) => format!("the {} request limit", printable(w, 10)),
        None => "a request limit".to_string(),
    };
    let mut e = CliError::Upstream(format!("Buffer's rate limit: {which} is used up"))
        .because(RATE_LIMITED);
    e = match wait {
        Some(w) => e.with_remedy(format!(
            "try again in {}s; every key and MCP connection on the account shares the limit",
            w.as_secs()
        )),
        None => e.with_remedy(format!(
            "try again later; every key and MCP connection on the account shares the limit \
             (`{} limits` shows what is left)",
            crate::bfr()
        )),
    };
    e
}

/// A typed mutation error inside `data` (`InvalidInputError`,
/// `LimitReachedError`, ...), mapped: Buffer refusing the input is exit 2,
/// a plan limit names itself, the rest follow their type.
pub fn mutation_error(payload: &Value) -> Option<CliError> {
    let message = payload["message"].as_str()?;
    let typename = payload["__typename"].as_str().unwrap_or("MutationError");
    let what = format!(
        "Buffer refused it ({typename}: {})",
        printable(message, 400)
    );
    Some(match typename {
        "NotFoundError" => CliError::NotFound(what),
        "UnauthorizedError" => CliError::Auth(what).because(Reason::Forbidden),
        "LimitReachedError" => {
            CliError::Upstream(what)
                .because(LIMIT_REACHED)
                .with_remedy(format!(
            "Buffer's plan limit: the free plan queues 10 posts per channel; wait for one to \
             go out, or delete one (`{} posts delete <ID>`)",
            crate::bfr()
        ))
        }
        "UnexpectedError" | "RestProxyError" => CliError::Upstream(what),
        _ => CliError::Usage(what).because(Reason::BadRequest),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers each request with the next canned response and records what
    /// was sent.
    pub(crate) struct Canned {
        answers: RefCell<Vec<HttpResponse>>,
        pub sent: RefCell<Vec<HttpRequest>>,
    }

    impl Canned {
        pub fn new(answers: Vec<HttpResponse>) -> Self {
            Canned {
                answers: RefCell::new(answers.into_iter().rev().collect()),
                sent: RefCell::new(Vec::new()),
            }
        }
    }

    impl Transport for Canned {
        async fn send(&self, request: HttpRequest) -> Result<HttpResponse, CliError> {
            self.sent.borrow_mut().push(request);
            Ok(self
                .answers
                .borrow_mut()
                .pop()
                .expect("a canned answer for every request"))
        }
    }

    fn client(t: &Canned) -> Client<'_, Canned> {
        let mut c = Client::new(t, "https://api.example", Secret::new("synthetic-key"));
        c.sleep = |_| {};
        c
    }

    #[test]
    fn the_key_goes_as_a_bearer_header_and_the_query_in_the_body() {
        let t = Canned::new(vec![HttpResponse::new(
            200,
            r#"{"data":{"account":{"id":"a1"}}}"#,
        )]);
        let v = client(&t)
            .query("query Me { account { id } }", json!({}))
            .unwrap();
        assert_eq!(v["account"]["id"], "a1");
        let sent = t.sent.borrow();
        assert_eq!(sent[0].method, "POST");
        assert_eq!(sent[0].url, "https://api.example");
        assert_eq!(
            sent[0].header_value("Authorization"),
            Some("Bearer synthetic-key")
        );
        let body: Value = serde_json::from_str(sent[0].body.as_deref().unwrap()).unwrap();
        assert_eq!(body["query"], "query Me { account { id } }");
    }

    #[test]
    fn rate_limit_headers_are_read() {
        let resp = HttpResponse::new(200, "{}")
            .header(
                "ratelimit",
                r#""15m"; r=98; t=897, "24h"; r=598; t=86397, "30d"; r=969; t=696980"#,
            )
            .header(
                "ratelimit-policy",
                r#""15m"; q=150; w=900; pk=:AAAA:, "24h"; q=600; w=86400; pk=:AAAA:, "30d"; q=1000; w=2592000; pk=:AAAA:"#,
            );
        let l = RateLimits::from_response(&resp).unwrap();
        assert_eq!(l.windows.len(), 3);
        assert_eq!(l.windows[0].name, "15m");
        assert_eq!(l.windows[0].remaining, Some(98));
        assert_eq!(l.windows[0].quota, Some(150));
        assert_eq!(l.windows[2].quota, Some(1000));
        assert_eq!(l.windows[1].resets_in, Some(86397));
    }

    #[test]
    fn a_long_rate_limit_is_reported_and_named() {
        let t = Canned::new(vec![HttpResponse::new(
            429,
            r#"{"errors":[{"message":"Too many requests from this client. Please try again later.","extensions":{"code":"RATE_LIMIT_EXCEEDED","window":"15m"}}]}"#,
        )
        .header("Retry-After", "753")]);
        let e = client(&t)
            .query("query Q { account { id } }", json!({}))
            .unwrap_err();
        assert_eq!(e.exit_code(), 5);
        assert_eq!(e.reason(), Some(RATE_LIMITED));
        assert!(e.message().contains("15-minute"), "{}", e.message());
        assert!(e.remedy().unwrap().contains("753s"));
        assert_eq!(t.sent.borrow().len(), 1, "a 753s wait is not waited");
    }

    #[test]
    fn a_short_rate_limit_is_waited_out_even_for_a_mutation() {
        let t = Canned::new(vec![
            HttpResponse::new(429, "").header("Retry-After", "2"),
            HttpResponse::new(200, r#"{"data":{"createPost":{"post":{"id":"p1"}}}}"#),
        ]);
        let v = client(&t).mutate("mutation M { x }", json!({})).unwrap();
        assert_eq!(v["createPost"]["post"]["id"], "p1");
        assert_eq!(t.sent.borrow().len(), 2);
    }

    #[test]
    fn a_server_fault_is_retried_for_a_query_but_not_a_mutation() {
        let t = Canned::new(vec![
            HttpResponse::new(502, ""),
            HttpResponse::new(200, r#"{"data":{"account":{"id":"a1"}}}"#),
        ]);
        client(&t)
            .query("query Q { account { id } }", json!({}))
            .unwrap();
        assert_eq!(t.sent.borrow().len(), 2);

        let t = Canned::new(vec![HttpResponse::new(502, "")]);
        let e = client(&t)
            .mutate("mutation M { x }", json!({}))
            .unwrap_err();
        assert_eq!(e.exit_code(), 5);
        assert!(e.message().contains("may or may not"), "{}", e.message());
        assert_eq!(t.sent.borrow().len(), 1);
    }

    #[test]
    fn graphql_error_codes_map_onto_exit_codes() {
        let err = |code: &str| {
            api_error(&HttpResponse::new(
                200,
                format!(
                    r#"{{"data":null,"errors":[{{"message":"m","extensions":{{"code":"{code}"}}}}]}}"#
                ),
            ))
        };
        assert_eq!(err("UNAUTHORIZED").exit_code(), 3);
        assert_eq!(
            err("UNAUTHORIZED").reason(),
            Some(Reason::CredentialRefused)
        );
        assert_eq!(err("FORBIDDEN").exit_code(), 3);
        assert_eq!(err("NOT_FOUND").exit_code(), 4);
        assert_eq!(err("UNEXPECTED").exit_code(), 5);
        assert_eq!(err("BAD_USER_INPUT").exit_code(), 2);
        assert_eq!(err("GRAPHQL_VALIDATION_FAILED").exit_code(), 5);
        assert_eq!(api_error(&HttpResponse::new(401, "")).exit_code(), 3);
        let live = api_error(&HttpResponse::new(
            401,
            r#"{"errors":[{"message":"Access token is not valid","extensions":{"code":"UNAUTHENTICATED"}}]}"#,
        ));
        assert_eq!(live.exit_code(), 3);
        assert_eq!(live.reason(), Some(Reason::CredentialRefused));
        assert!(live.message().contains("Access token is not valid"));
        assert_eq!(api_error(&HttpResponse::new(500, "<html>")).exit_code(), 5);
    }

    #[test]
    fn whole_data_with_a_warning_is_kept() {
        let resp = HttpResponse::new(
            200,
            r#"{"data":{"account":{"id":"a1"}},"errors":[{"message":"deprecated field"}]}"#,
        );
        assert_eq!(data(&resp).unwrap()["account"]["id"], "a1");
        let resp = HttpResponse::new(
            200,
            r#"{"data":{"post":null},"errors":[{"message":"Post not found","extensions":{"code":"NOT_FOUND"}}]}"#,
        );
        assert_eq!(data(&resp).unwrap_err().exit_code(), 4);
    }

    #[test]
    fn typed_mutation_errors_map() {
        let e =
            mutation_error(&json!({"__typename":"InvalidInputError","message":"Text is too long"}))
                .unwrap();
        assert_eq!(e.exit_code(), 2);
        assert!(e.message().contains("Text is too long"));
        let e = mutation_error(
            &json!({"__typename":"LimitReachedError","message":"Queue limit reached"}),
        )
        .unwrap();
        assert_eq!(e.exit_code(), 5);
        assert_eq!(e.reason(), Some(LIMIT_REACHED));
        assert!(mutation_error(&json!({"post":{"id":"p1"}})).is_none());
    }

    #[test]
    fn verbose_names_the_operation_only() {
        assert_eq!(
            operation_name("query GetPost($id: PostId!) { post }"),
            "query GetPost"
        );
        assert_eq!(
            operation_name("mutation CreatePost { x }"),
            "mutation CreatePost"
        );
        assert_eq!(operation_name("{ account { id } }"), "account");
    }
}
