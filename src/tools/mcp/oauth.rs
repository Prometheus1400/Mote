//! Browser sign-in for HTTP servers that use OAuth, and the tokens it leaves.
//!
//! rmcp does the protocol: discovery, client registration, PKCE, the code
//! exchange and refreshing. This module keeps the tokens and receives the
//! browser's redirect on loopback.

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context as _;
use async_trait::async_trait;
use reqwest::Url;
use rmcp::transport::auth::{
    AuthError, AuthorizationManager, AuthorizationRequest, AuthorizationSession,
    CredentialRefreshGuard, CredentialStore, StoredCredentials,
};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use super::OAuthSettings;

/// How long a sign-in waits for the browser.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
/// The name an authorization server shows for Mote.
const CLIENT_NAME: &str = "Mote";

/// The tokens of one server, in a file only the user can read. A server is
/// its name and URL, so tokens never follow a name to another address.
pub struct TokenStore {
    path: PathBuf,
}

impl TokenStore {
    pub fn new(directory: &Path, name: &str, url: &str) -> TokenStore {
        let key = Sha256::digest(format!("{name}\n{url}"));
        let key: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
        TokenStore {
            path: directory.join(format!("{key}.json")),
        }
    }

    /// Whether a sign-in has been saved.
    pub fn exists(&self) -> bool {
        self.path.exists()
    }

    pub fn delete(&self) -> anyhow::Result<()> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => {
                Err(error).with_context(|| format!("cannot delete {}", self.path.display()))
            }
        }
    }

    fn create_directory(&self) -> std::io::Result<()> {
        let parent = self.path.parent().unwrap_or(Path::new("."));
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
    }

    fn write(&self, credentials: &StoredCredentials) -> anyhow::Result<()> {
        self.create_directory()?;
        let temporary = self
            .path
            .with_extension(format!("tmp.{}", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(&serde_json::to_vec(credentials)?)?;
        std::fs::rename(&temporary, &self.path)?;
        Ok(())
    }
}

fn store_error(error: impl std::fmt::Display) -> AuthError {
    AuthError::CredentialStoreError(error.to_string())
}

#[async_trait]
impl CredentialStore for TokenStore {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(store_error),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(store_error(error)),
        }
    }

    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        self.write(&credentials).map_err(store_error)
    }

    async fn clear(&self) -> Result<(), AuthError> {
        self.delete().map_err(store_error)
    }

    /// Several Motes may share a sign-in, and a server that rotates refresh
    /// tokens revokes it when one is used twice.
    async fn acquire_refresh_guard(&self) -> Result<Option<CredentialRefreshGuard>, AuthError> {
        self.create_directory().map_err(store_error)?;
        let path = self.path.with_extension("lock");
        let locked = tokio::task::spawn_blocking(move || -> std::io::Result<File> {
            let file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(path)?;
            // SAFETY: the descriptor is open while `file` lives, and closing
            // it releases the lock.
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(file)
        })
        .await
        .map_err(store_error)?
        .map_err(store_error)?;
        Ok(Some(CredentialRefreshGuard::new(locked)))
    }
}

/// An authorization manager for `url` that keeps its tokens in `store`.
/// Private addresses are allowed, for a company's own sign-in server: the
/// user chose this server.
pub async fn manager(url: &str, store: TokenStore) -> Result<AuthorizationManager, AuthError> {
    let mut manager = AuthorizationManager::new_allowing_private_addresses(url).await?;
    manager.set_credential_store(store);
    Ok(manager)
}

/// A sign-in that waits for the browser.
pub struct Login {
    /// Where the user approves it.
    pub url: String,
    session: AuthorizationSession,
    listener: TcpListener,
}

/// Find the authorization server of `url`, register with it and listen for
/// the redirect.
pub async fn begin(
    url: &str,
    settings: &OAuthSettings,
    store: TokenStore,
) -> anyhow::Result<Login> {
    let port = settings.callback_port.unwrap_or(0);
    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .with_context(|| format!("cannot listen on port {port} for the sign-in"))?;
    let redirect = format!(
        "http://127.0.0.1:{}/callback",
        listener.local_addr()?.port()
    );
    let mut manager = manager(url, store).await?;
    let metadata = manager
        .resolve_metadata()
        .await
        .context("cannot find how to sign in to this server")?
        .metadata;
    manager.set_metadata(metadata);
    let mut request = AuthorizationRequest::new(redirect)
        .with_client_name(CLIENT_NAME)
        .with_application_type("native")
        .with_initial_scope_selection()
        .with_scopes(settings.scopes.clone());
    if let Some(id) = &settings.client_id {
        request = request.with_preregistered_client(id);
    }
    if let Some(secret) = &settings.client_secret {
        request = request.with_client_secret(secret.0.clone());
    }
    let session = AuthorizationSession::new(manager, request)
        .await
        .map_err(|(_, error)| error)?;
    let opens = session.get_authorization_url().to_string();
    // The server chose it, and it goes to the system's opener.
    if !opens.starts_with("https://") && !opens.starts_with("http://") {
        anyhow::bail!("the server gave a sign-in address that is not a web page");
    }
    Ok(Login {
        url: opens,
        session,
        listener,
    })
}

impl Login {
    /// Wait for the redirect, from the browser or pasted, and save the
    /// tokens.
    pub async fn finish(self, mut pasted: mpsc::Receiver<String>) -> anyhow::Result<()> {
        let state = query(&self.url, "state");
        let redirected = async {
            tokio::select! {
                url = browser_redirect(&self.listener, state.as_deref()) => url,
                url = pasted.recv() => url.context("another sign-in replaced this one"),
            }
        };
        let url = tokio::time::timeout(LOGIN_TIMEOUT, redirected)
            .await
            .context("nobody signed in within 5 minutes")??;
        if let Some(error) = query(&url, "error") {
            anyhow::bail!("the server refused the sign-in: {error}");
        }
        self.session.handle_callback_url(&url).await?;
        Ok(())
    }
}

fn query(url: &str, key: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    url.query_pairs()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
}

/// The address of the first request for the callback that carries `state`.
/// Other local requests are turned away.
async fn browser_redirect(listener: &TcpListener, state: Option<&str>) -> anyhow::Result<String> {
    let base = format!("http://{}", listener.local_addr()?);
    loop {
        let (mut stream, _) = listener.accept().await?;
        let mut request = Vec::new();
        let mut chunk = [0u8; 2048];
        let read = tokio::time::timeout(Duration::from_secs(5), async {
            while !request.contains(&b'\n') && request.len() < 16 * 1024 {
                match stream.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(read) => request.extend_from_slice(&chunk[..read]),
                }
            }
        });
        if read.await.is_err() {
            continue;
        }
        let request = String::from_utf8_lossy(&request);
        let url = request
            .split_whitespace()
            .nth(1)
            .filter(|target| target.starts_with("/callback?"))
            .map(|target| format!("{base}{target}"))
            .filter(|url| query(url, "state").as_deref() == state);
        let (status, text) = match &url {
            Some(_) => ("200 OK", "Mote has the reply. You can close this page."),
            None => ("404 Not Found", "Nothing here."),
        };
        let reply = format!(
            "HTTP/1.1 {status}\r\ncontent-type: text/plain\r\ncontent-length: {}\r\n\
             connection: close\r\n\r\n{text}",
            text.len()
        );
        let _ = stream.write_all(reply.as_bytes()).await;
        if let Some(url) = url {
            return Ok(url);
        }
    }
}

/// Ask the system to open `url`. Its failure is not reported: the address is
/// shown as well.
pub fn open_in_browser(url: &str) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let spawned = std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if let Ok(mut child) = spawned {
        std::thread::spawn(move || child.wait());
    }
}
