//! The `mote.http.request` extension API and the runtime's origin-bound
//! `ConnectionHttp` behind it. Loopback servers only; no model is called.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

use std::sync::{Arc, Mutex};
use std::time::Duration;

use mote::contracts::{
    CancelToken, ConnectionHttp, ConnectionHttpError, ConnectionHttpMethod, ConnectionHttpRequest,
    ConnectionHttpResponse, Pending,
};
use mote::providers::auth::{
    AccountRecord, AccountSignOut, AccountSource, AuthFailure, ModelDiscovery, TokenRefresher,
};
use mote::providers::endpoints::Endpoints;
use mote::providers::openai::OpenAiDecoder;
use mote::providers::opencode_go::NoopGoDiscovery;
use serde_json::{Value, json};

use crate::plugin_session::{Session, Store};

#[allow(dead_code)]
#[path = "../src/launcher.rs"]
mod launcher;
use launcher::runtime::{BrowserLogin, Runtime, RuntimeDeps};

/// Answers `mote.http.request` from memory and remembers what it was given.
struct FakeHttp {
    seen: Mutex<Vec<ConnectionHttpRequest>>,
}

impl ConnectionHttp for FakeHttp {
    fn request(
        &self,
        req: ConnectionHttpRequest,
        _cancel: CancelToken,
    ) -> Pending<'_, Result<ConnectionHttpResponse, ConnectionHttpError>> {
        self.seen.lock().unwrap().push(req);
        Box::pin(std::future::ready(Ok(ConnectionHttpResponse {
            status: 206,
            headers: vec![
                ("x-part".to_string(), "a".to_string()),
                ("x-part".to_string(), "b".to_string()),
            ],
            body: b"{\"balance\":42}".to_vec(),
        })))
    }
}

const FIXTURE: &str = r#"{ name = "fixture.httpcheck", setup = function()
    local results = ""
    mote.ui.register_view({ id = "out", area = "above-composer", render = function()
        return { text = results }
    end })
    mote.commands.register("check-http", function(call)
        local mode = call.args
        if mode == "roundtrip" then
            local get = mote.http.request({ connection = "loop", url = "/balance" })
            local post = mote.http.request({
                connection = "loop",
                method = "POST",
                url = "http://127.0.0.1:1/v1/echo",
                headers = { ["X-Custom"] = "yes" },
                body = "payload",
                timeout_ms = 2000,
                max_bytes = 4096,
            })
            results = mote.json.encode({ get = get, post = post })
            return
        end
        local bad = {}
        for _, opts in ipairs({
            { connection = "", url = "/a" },
            { connection = "loop" },
            { connection = "loop", url = "/a", method = "DELETE" },
            { connection = "loop", url = "/a", body = "x" },
            { connection = "loop", url = "/a", timeout_ms = 5 },
            { connection = "loop", url = "/a", max_bytes = 0 },
            { connection = "loop", url = "/a", method = 7 },
        }) do
            local ok, err = pcall(mote.http.request, opts)
            bad[#bad + 1] = { ok = ok, err = ok and "" or tostring(err) }
        end
        results = mote.json.encode({ bad = bad })
    end)
end },"#;

async fn run_fixture(args: &str, inject: bool) -> (serde_json::Value, Vec<ConnectionHttpRequest>) {
    let fake = Arc::new(FakeHttp {
        seen: Mutex::new(Vec::new()),
    });
    let keep = fake.clone();
    let session = Session::open_on(
        Store::usual(),
        "",
        FIXTURE,
        "",
        "",
        move |_root, headless| {
            if inject {
                headless.with_connection_http(fake)
            } else {
                headless
            }
        },
    )
    .await;
    session
        .headless
        .invoke_command("check-http", vec![args.to_string()])
        .await
        .unwrap();
    let host = session.headless.ui_host().unwrap();
    let owner = host
        .view_registrations()
        .into_iter()
        .find(|view| view.view_id == "out")
        .unwrap()
        .owner;
    let view = host
        .refresh_view(&owner, "out", vec![json!({})], None)
        .await
        .unwrap();
    let text = view.tree["text"].as_str().unwrap_or("");
    let parsed = if text.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(text).unwrap()
    };
    let seen = keep.seen.lock().unwrap().clone();
    session.headless.shutdown().await;
    (parsed, seen)
}

#[tokio::test]
async fn lua_http_request_roundtrips_and_validates() {
    let (out, seen) = run_fixture("roundtrip", true).await;
    assert_eq!(out["get"]["status"], 206);
    assert_eq!(out["get"]["headers"]["x-part"], "a, b");
    assert_eq!(out["get"]["body"], "{\"balance\":42}");
    assert_eq!(out["post"]["status"], 206);
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].connection, "loop");
    assert_eq!(seen[0].method, ConnectionHttpMethod::Get);
    assert_eq!(seen[0].url, "/balance");
    assert_eq!(seen[1].method, ConnectionHttpMethod::Post);
    assert_eq!(seen[1].body.as_deref(), Some(&b"payload"[..]));
    assert!(
        seen[1]
            .headers
            .iter()
            .any(|(name, value)| name == "x-custom" && value == "yes")
    );

    let (out, _) = run_fixture("bad", true).await;
    let bad = out["bad"].as_array().unwrap();
    assert_eq!(bad.len(), 7);
    for entry in bad {
        assert_eq!(
            entry["ok"], false,
            "unexpected success in {entry}; all: {out}"
        );
        assert!(
            entry["err"]
                .as_str()
                .unwrap_or("")
                .contains("mote.http.request"),
            "unprefixed error: {entry}"
        );
    }

    // Without a host capability wired in, the API fails cleanly rather than
    // reaching the network.
    let session = Session::open_on(Store::usual(), "", FIXTURE, "", "", |_root, headless| {
        headless
    })
    .await;
    session
        .headless
        .invoke_command("check-http", vec!["roundtrip".to_string()])
        .await
        .unwrap_err();
    session.headless.shutdown().await;
}

struct NoAccounts;

impl AccountSource for NoAccounts {
    fn accounts<'a>(
        &'a self,
        _cancel: CancelToken,
    ) -> Pending<'a, Result<Vec<AccountRecord>, AuthFailure>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }
}
impl TokenRefresher for NoAccounts {
    fn access_token<'a>(
        &'a self,
        _account_id: &'a str,
        _cancel: CancelToken,
    ) -> Pending<'a, Result<String, AuthFailure>> {
        Box::pin(std::future::ready(Err(AuthFailure::unavailable(
            "offline", "offline",
        ))))
    }
}
impl ModelDiscovery for NoAccounts {
    fn models<'a>(
        &'a self,
        _account_id: &'a str,
        _cancel: CancelToken,
    ) -> Pending<'a, Result<Vec<String>, AuthFailure>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }
}
impl AccountSignOut for NoAccounts {
    fn sign_out<'a>(
        &'a self,
        _account_id: &'a str,
        _cancel: CancelToken,
    ) -> Pending<'a, Result<(), AuthFailure>> {
        Box::pin(std::future::ready(Ok(())))
    }
}
impl BrowserLogin for NoAccounts {
    fn login<'a>(
        &'a self,
        _account: Option<&'a str>,
        _cancel: CancelToken,
    ) -> Pending<'a, Result<String, AuthFailure>> {
        Box::pin(std::future::ready(Err(AuthFailure::unavailable(
            "offline", "offline",
        ))))
    }
}

struct LoopServer {
    origin: String,
    requests: Arc<Mutex<Vec<(String, String)>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for LoopServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = std::net::TcpStream::connect(self.origin.replacen("http://", "", 1));
    }
}

impl LoopServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let requests: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_flag = stop.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop_flag.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                answer_loop(stream, &log);
            }
        });
        Self {
            origin,
            requests,
            stop,
        }
    }

    fn seen(&self) -> Vec<(String, String)> {
        self.requests.lock().unwrap().clone()
    }
}

fn answer_loop(mut stream: TcpStream, log: &Mutex<Vec<(String, String)>>) {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 2048];
    let (path, auth) = loop {
        let read = stream.read(&mut chunk).unwrap_or(0);
        if read == 0 {
            return;
        }
        bytes.extend_from_slice(&chunk[..read]);
        if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&bytes[..end]).to_string();
            let mut lines = head.lines();
            let first = lines.next().unwrap_or("");
            let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
            let auth = lines
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
                .map(|(_, value)| value.trim().to_string())
                .unwrap_or_default();
            break (path, auth);
        }
    };
    log.lock().unwrap().push((path.clone(), auth));
    let response = match path.as_str() {
        "/usage" => "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Usage-Window: 5h\r\nSet-Cookie: token=secret\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"used\":17}"
            .to_string(),
        "/redirect" => {
            "HTTP/1.1 302 Found\r\nLocation: /usage\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
        }
        "/large" => format!(
            "HTTP/1.1 200 OK\r\nContent-Length: 20000\r\nConnection: close\r\n\r\n{}",
            "x".repeat(20000)
        ),
        _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
    };
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn get_req(connection: &str, url: &str) -> ConnectionHttpRequest {
    ConnectionHttpRequest {
        connection: connection.to_string(),
        method: ConnectionHttpMethod::Get,
        url: url.to_string(),
        headers: vec![("x-caller".to_string(), "1".to_string())],
        body: None,
        timeout: Duration::from_secs(5),
        max_bytes: 512 * 1024,
    }
}

#[tokio::test]
async fn runtime_http_binds_credentials_to_origin_and_bounds_replies() {
    let server = LoopServer::start();
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let port = server.origin.trim_start_matches("http://127.0.0.1:");
    let connections = json!({
        "loop": {
            "api": "openai-chat",
            "base_url": format!("http://127.0.0.1:{port}/v1"),
            "auth": "bearer",
            "key_env": "MOTE_TEST_LOOP_KEY",
            "models": [{ "id": "m", "context_window": 32000 }]
        }
    });
    std::fs::write(config.join("connections.json"), connections.to_string()).unwrap();
    let endpoints = Arc::new(Endpoints::load(&config).unwrap());
    let auth = Arc::new(NoAccounts);
    let env: Arc<dyn Fn(&str) -> Option<String> + Send + Sync> =
        Arc::new(|name| (name == "MOTE_TEST_LOOP_KEY").then(|| "loop-secret-token".to_string()));
    let runtime = Runtime::open_paths(
        config,
        temp.path().join("data"),
        temp.path().join("cache"),
        "s1".to_string(),
        true,
        RuntimeDeps {
            accounts: auth.clone(),
            discovery: auth.clone(),
            sign_out: auth.clone(),
            refresher: auth.clone(),
            env,
            client: launcher::ClientDeps {
                transport: Arc::new(
                    mote::providers::transport::ReqwestTransport::new(endpoints.clone()).unwrap(),
                ),
                decoder: Arc::new(OpenAiDecoder::new()),
            },
            endpoints,
            anthropic_http: Arc::new(|_| Err(anyhow::anyhow!("offline test"))),
            browser: auth,
            go_discovery: Arc::new(NoopGoDiscovery),
        },
    )
    .unwrap();

    // Relative URL resolves on the connection's origin, credential injected.
    let reply = runtime
        .request(get_req("loop", "/usage"), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body, b"{\"used\":17}");
    let headers: HashMap<_, _> = reply.headers.into_iter().collect();
    assert_eq!(
        headers.get("x-usage-window").map(String::as_str),
        Some("5h")
    );
    assert!(!headers.contains_key("set-cookie"));

    // Full URL on the same origin also works.
    let reply = runtime
        .request(
            get_req("loop", &format!("{}/usage", server.origin)),
            CancelToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(reply.status, 200);
    let seen = server.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[0],
        ("/usage".to_string(), "Bearer loop-secret-token".to_string())
    );

    // Another host spelling or origin is refused before anything is sent.
    for bad_url in [
        format!("http://localhost:{port}/usage"),
        "https://example.com/usage".to_string(),
    ] {
        let err = runtime
            .request(get_req("loop", &bad_url), CancelToken::new())
            .await
            .unwrap_err();
        assert!(matches!(err, ConnectionHttpError::Invalid(_)), "{err:?}");
    }

    // Caller cannot supply a credential or cookie header.
    for name in ["Authorization", "Cookie", "X-API-Key"] {
        let mut req = get_req("loop", "/usage");
        req.headers = vec![(name.to_string(), "forged".to_string())];
        let err = runtime.request(req, CancelToken::new()).await.unwrap_err();
        assert!(
            matches!(err, ConnectionHttpError::Invalid(_)),
            "{name}: {err:?}"
        );
    }

    // Redirects are refused and not followed.
    let err = runtime
        .request(get_req("loop", "/redirect"), CancelToken::new())
        .await
        .unwrap_err();
    assert!(matches!(err, ConnectionHttpError::Transport(_)), "{err:?}");
    assert!(!server.seen().iter().any(|(path, _)| path == "/other"));

    // Oversized bodies are refused.
    let mut small = get_req("loop", "/large");
    small.max_bytes = 1024;
    let err = runtime
        .request(small, CancelToken::new())
        .await
        .unwrap_err();
    assert!(matches!(err, ConnectionHttpError::Transport(_)), "{err:?}");

    // Only the two legitimate /usage requests plus redirects/large arrived.
    let seen_now = server.seen();
    let paths: Vec<&str> = seen_now.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(
        paths,
        vec!["/usage", "/usage", "/redirect", "/large"],
        "paths: {paths:?}"
    );
}
