//! The `mote.http.request` extension API and the runtime's origin-bound
//! read-only `ConnectionHttp` behind it. Loopback servers only; no model is
//! called.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::Mutex;

use mote::contracts::{
    CancelToken, ConnectionHttp, ConnectionHttpError, ConnectionHttpRequest,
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
        let unavailable = req.url.contains("missing");
        self.seen.lock().unwrap().push(req);
        Box::pin(std::future::ready(if unavailable {
            Err(ConnectionHttpError::Unavailable(
                "no credential".to_string(),
            ))
        } else {
            Ok(ConnectionHttpResponse {
                status: 206,
                body: b"{\"balance\":42}".to_vec(),
            })
        }))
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
            local none, reason = mote.http.request({ connection = "loop", url = "/missing" })
            results = mote.json.encode({ get = get, reason = reason })
            return
        end
        local bad = {}
        for _, opts in ipairs({
            { connection = "", url = "/a" },
            { connection = "loop" },
            { connection = "loop", url = "/a", method = "POST" },
            { connection = "loop", url = "/a", body = "x" },
            { connection = "loop", url = "/a", headers = { authorization = "forged" } },
            { connection = "loop", url = "/a", timeout_ms = 5 },
            { connection = "loop", url = "/a", max_bytes = 100 },
        }) do
            local ok, err = pcall(mote.http.request, opts)
            bad[#bad + 1] = { ok = ok, err = ok and "" or tostring(err) }
        end
        results = mote.json.encode({ bad = bad })
    end)
end },"#;

async fn run_fixture(inject: bool) -> (serde_json::Value, Vec<ConnectionHttpRequest>) {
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
    let read_view = || async {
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
        view.tree["text"]
            .as_str()
            .filter(|text| !text.is_empty())
            .map(|text| serde_json::from_str::<Value>(text).unwrap_or_else(|_| json!(text)))
            .unwrap_or(Value::Null)
    };
    session
        .headless
        .invoke_command("check-http", vec!["roundtrip".to_string()])
        .await
        .unwrap();
    let roundtrip = read_view().await;
    session
        .headless
        .invoke_command("check-http", vec!["bad".to_string()])
        .await
        .unwrap();
    let validation = read_view().await;
    let seen = keep.seen.lock().unwrap().clone();
    session.headless.shutdown().await;
    (
        json!({ "roundtrip": roundtrip, "validation": validation }),
        seen,
    )
}

#[tokio::test]
async fn lua_http_request_is_read_only_and_reports_unavailable() {
    let (out, seen) = run_fixture(true).await;
    let roundtrip = &out["roundtrip"];
    assert_eq!(roundtrip["get"]["status"], 206);
    assert_eq!(roundtrip["get"]["body"], "{\"balance\":42}");
    assert!(roundtrip["get"]["headers"].is_null());
    assert_eq!(roundtrip["reason"], "unavailable");
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].connection, "loop");
    assert_eq!(seen[0].url, "/balance");

    let bad = out["validation"]["bad"].as_array().unwrap();
    assert_eq!(bad.len(), 7);
    for entry in bad {
        assert_eq!(entry["ok"], false, "unexpected success in {entry}");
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
    assert!(
        session
            .headless
            .invoke_command("check-http", vec!["roundtrip".to_string()])
            .await
            .is_err()
    );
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
    requests: Arc<Mutex<Vec<(String, String, String)>>>,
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
        let requests: Arc<Mutex<Vec<(String, String, String)>>> = Arc::new(Mutex::new(Vec::new()));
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

    fn seen(&self) -> Vec<(String, String, String)> {
        self.requests.lock().unwrap().clone()
    }
}

fn answer_loop(mut stream: TcpStream, log: &Mutex<Vec<(String, String, String)>>) {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 2048];
    let (method, path, auth) = loop {
        let read = stream.read(&mut chunk).unwrap_or(0);
        if read == 0 {
            return;
        }
        bytes.extend_from_slice(&chunk[..read]);
        if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&bytes[..end]).to_string();
            let mut lines = head.lines();
            let first = lines.next().unwrap_or("");
            let mut words = first.split_whitespace();
            let method = words.next().unwrap_or("").to_string();
            let path = words.next().unwrap_or("").to_string();
            let auth = lines
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
                .map(|(_, value)| value.trim().to_string())
                .unwrap_or_default();
            break (method, path, auth);
        }
    };
    log.lock().unwrap().push((method, path.clone(), auth));
    let large = "x".repeat(600_000);
    let response = match path.as_str() {
        "/usage" => "HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"used\":17}"
            .to_string(),
        "/redirect" => {
            "HTTP/1.1 302 Found\r\nLocation: /usage\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_string()
        }
        "/large" => format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{large}",
            large.len()
        ),
        _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
    };
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn get_req(connection: &str, url: &str) -> ConnectionHttpRequest {
    ConnectionHttpRequest {
        connection: connection.to_string(),
        url: url.to_string(),
        account: None,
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
    assert_eq!(
        server.seen()[0],
        (
            "GET".to_string(),
            "/usage".to_string(),
            "Bearer loop-secret-token".to_string()
        )
    );

    // Full URL on the same origin also works.
    runtime
        .request(
            get_req("loop", &format!("{}/usage", server.origin)),
            CancelToken::new(),
        )
        .await
        .unwrap();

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

    // Redirects are refused and not followed; oversized bodies are cut off.
    for path in ["/redirect", "/large"] {
        let err = runtime
            .request(get_req("loop", path), CancelToken::new())
            .await
            .unwrap_err();
        assert!(matches!(err, ConnectionHttpError::Transport(_)), "{err:?}");
    }

    // Built-in connections refuse other paths and origins before reading a
    // credential. Without one, and on the others, nothing is sent.
    for (conn, url) in [
        ("chatgpt", "https://chatgpt.com/backend-api/other"),
        ("chatgpt", "https://evil.example/backend-api/wham/usage"),
        ("opencode-go", "https://opencode.ai/inference/go/v1/models"),
        ("opencode-go", "https://evil.example/inference/go/v1/usage"),
    ] {
        let err = runtime
            .request(get_req(conn, url), CancelToken::new())
            .await
            .unwrap_err();
        assert!(
            matches!(err, ConnectionHttpError::Invalid(_)),
            "{conn} {url}: {err:?}"
        );
    }
    for (conn, url) in [
        ("chatgpt", "/backend-api/wham/usage"),
        ("opencode-go", "/inference/go/v1/usage"),
        ("api-key", "https://api.openai.com/v1/models"),
        ("anthropic", "https://api.anthropic.com/api/oauth/usage"),
    ] {
        let err = runtime
            .request(get_req(conn, url), CancelToken::new())
            .await
            .unwrap_err();
        assert!(
            matches!(err, ConnectionHttpError::Unavailable(_)),
            "{conn} {url}: {err:?}"
        );
    }

    let seen = server.seen();
    let paths: Vec<&str> = seen.iter().map(|(_, path, _)| path.as_str()).collect();
    assert_eq!(paths, vec!["/usage", "/usage", "/redirect", "/large"]);
    assert!(seen.iter().all(|(method, _, _)| method == "GET"));
}
