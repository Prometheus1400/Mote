//! Newer releases of Mote: the check once a day, and `mote update`.
//!
//! The check asks GitHub which release is the newest and sends nothing else.
//! It never installs anything.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime};

use anyhow::Context as _;

use crate::paths::AppPaths;

const RELEASES: &str = "https://github.com/Prometheus1400/Mote/releases";
/// Another address for the releases. For tests, as in `install.sh`.
const RELEASES_ENV: &str = "MOTE_RELEASES";
/// `off` stops the check.
const CHECK_ENV: &str = "MOTE_UPDATE_CHECK";
/// Written by each check that got an answer. Its age is all that counts.
const STAMP: &str = "update-check";
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const TIMEOUT: Duration = Duration::from_secs(10);

/// Installs a release beside itself, for a program that came from one.
const INSTALLER: &str = include_str!("../install.sh");
/// Set by `.github/release/package.sh`. Only a program from a release archive is
/// replaced by another; one built from source is its owner's to build again.
const READY_MADE: bool = option_env!("MOTE_READY_MADE").is_some();

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version([u64; 3]);

impl Version {
    fn parse(text: &str) -> Option<Version> {
        let mut parts = text.split('.').map(|part| part.parse().ok());
        let version = [parts.next()??, parts.next()??, parts.next()??];
        parts.next().is_none().then_some(Version(version))
    }

    fn running() -> Version {
        Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo.toml has a plain version")
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

fn releases() -> String {
    std::env::var(RELEASES_ENV).unwrap_or_else(|_| RELEASES.to_string())
}

/// The newest release, or `None` while there is none.
async fn newest(releases: &str) -> anyhow::Result<Option<Version>> {
    let client = reqwest::Client::builder()
        .user_agent("mote")
        // Where GitHub sends this address is the answer.
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TIMEOUT)
        .build()?;
    let reply = client.get(format!("{releases}/latest")).send().await?;
    if !reply.status().is_redirection() {
        anyhow::bail!("{releases} answered {}", reply.status());
    }
    let address = reply
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|address| address.to_str().ok())
        .context("the answer names no release")?;
    let Some((_, tag)) = address.rsplit_once("/tag/") else {
        return Ok(None);
    };
    let version = tag.strip_prefix('v').and_then(Version::parse);
    version
        .map(Some)
        .with_context(|| format!("{tag:?} is not a version of Mote"))
}

/// What to tell the user about a newer release, at most once a day. Trouble
/// goes to the log only: nobody asked for this check.
pub async fn daily_check(cache: &Path) -> Option<String> {
    let off = std::env::var(CHECK_ENV).is_ok_and(|value| value == "off");
    // A debug build is for work on Mote and for its tests, which stay offline.
    let released = !cfg!(debug_assertions) || std::env::var_os(RELEASES_ENV).is_some();
    if off || !released {
        return None;
    }
    check(cache, &releases()).await
}

async fn check(cache: &Path, releases: &str) -> Option<String> {
    let stamp = cache.join(STAMP);
    let asked = std::fs::metadata(&stamp).and_then(|file| file.modified());
    // A time in the future is from a clock that was wrong, so it counts as old.
    if asked.is_ok_and(|at| {
        SystemTime::now()
            .duration_since(at)
            .is_ok_and(|age| age < EVERY)
    }) {
        return None;
    }
    let newest = match newest(releases).await {
        Ok(newest) => newest,
        Err(error) => {
            tracing::debug!("no answer about new releases: {error:#}");
            return None;
        }
    };
    if let Err(error) = std::fs::create_dir_all(cache).and_then(|()| std::fs::write(&stamp, "")) {
        tracing::warn!("cannot write {}: {error}", stamp.display());
    }
    newest
        .filter(|newest| *newest > Version::running())
        .map(|newest| format!("Mote {newest} is available · run `mote update`"))
}

pub const USAGE: &str = "\
usage: mote update

Install the newest release of Mote in place of this one, then update the
plugins that init.lua names. A Mote that was built from source stays, and this
says how to update it.

Mote looks for a new release once a day and says so when there is one. Set
MOTE_UPDATE_CHECK=off to stop that.
";

/// `mote update`
pub async fn command(paths: &AppPaths) -> anyhow::Result<()> {
    // Before the program is replaced: Linux then no longer knows its path.
    let program = std::env::current_exe()
        .and_then(|path| path.canonicalize())
        .context("cannot find the running program")?;
    let running = Version::running();
    let newest = newest(&releases())
        .await
        .context("cannot find the newest release")?;
    match newest {
        Some(newest) if newest > running => {
            if !READY_MADE {
                println!(
                    "Mote {newest} is available, and this is {running}, built from source. \
                     Update it with:\n  \
                     cargo install --locked --git https://github.com/Prometheus1400/Mote --tag v{newest} mote\n  \
                     mote plugins update"
                );
                return Ok(());
            }
            install(&program, newest)?;
        }
        Some(_) => println!("Mote {running} is the newest release"),
        None => println!("Mote has no release yet"),
    }
    if paths.resolve_init(None).is_none() {
        return Ok(());
    }
    // The new program knows which plugins fit it.
    println!("Updating plugins");
    let status = Command::new(&program)
        .args(["plugins", "update"])
        .status()
        .with_context(|| format!("cannot run {}", program.display()))?;
    if !status.success() {
        anyhow::bail!("the plugins were not all updated; see `mote plugins`");
    }
    Ok(())
}

fn install(program: &Path, version: Version) -> anyhow::Result<()> {
    let folder = program.parent().context("the program has no folder")?;
    if program.file_name() != Some("mote".as_ref()) {
        anyhow::bail!(
            "{} is not called mote, so it was left as it is",
            program.display()
        );
    }
    let status = Command::new("sh")
        .args(["-c", INSTALLER])
        .env("MOTE_VERSION", version.to_string())
        .env("MOTE_INSTALL_DIR", folder)
        .status()
        .context("cannot run sh")?;
    if !status.success() {
        anyhow::bail!("Mote was not updated");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};

    /// Answers one request with a redirect to `address`.
    fn server(address: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/releases", listener.local_addr().unwrap());
        let served = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut part = [0; 1024];
            while !request.ends_with(b"\r\n\r\n") {
                let read = stream.read(&mut part).unwrap();
                assert!(read > 0, "the request ended early");
                request.extend_from_slice(&part[..read]);
            }
            write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: {address}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            String::from_utf8(request).unwrap()
        });
        (url, served)
    }

    #[test]
    fn versions_compare_as_numbers() {
        let version = |text: &str| Version::parse(text).unwrap();
        assert!(version("0.10.0") > version("0.9.9"));
        assert!(version("1.0.0") > version("0.10.0"));
        assert_eq!(version("0.1.2").to_string(), "0.1.2");
        for wrong in ["", "1", "1.2", "1.2.3.4", "1.2.x", "1.2.3-rc1", "v1.2.3"] {
            assert_eq!(Version::parse(wrong), None, "{wrong}");
        }
    }

    #[tokio::test]
    async fn a_newer_release_is_told_once_a_day() {
        let cache = tempfile::tempdir().unwrap();
        let cache = cache.path().join("mote");
        let (url, served) = server("https://example.invalid/releases/tag/v999.0.1");
        let told = check(&cache, &url).await;
        assert_eq!(
            told.as_deref(),
            Some("Mote 999.0.1 is available · run `mote update`")
        );
        let request = served.join().unwrap();
        assert!(request.starts_with("GET /releases/latest "), "{request}");
        assert!(!request.contains(env!("CARGO_PKG_VERSION")), "{request}");

        // Not again on the same day, but on the next.
        let stamp = std::fs::File::options()
            .write(true)
            .open(cache.join(STAMP))
            .unwrap();
        let (url, served) = server("https://example.invalid/releases/tag/v999.0.2");
        assert_eq!(check(&cache, &url).await, None);
        assert!(!served.is_finished(), "asked twice in a day");
        stamp.set_modified(SystemTime::now() - EVERY).unwrap();
        assert!(check(&cache, &url).await.unwrap().contains("999.0.2"));
        served.join().unwrap();
    }

    #[tokio::test]
    async fn no_news_and_no_answer_say_nothing() {
        let cache = tempfile::tempdir().unwrap();
        let stamp = cache.path().join(STAMP);
        // Nobody listens there. The next start asks again.
        assert_eq!(
            check(cache.path(), "http://127.0.0.1:1/releases").await,
            None
        );
        assert!(!stamp.exists());
        let (url, served) = server("https://example.invalid/releases/tag/nightly");
        assert_eq!(check(cache.path(), &url).await, None);
        served.join().unwrap();
        assert!(!stamp.exists());

        // GitHub sends to the list while there is no release.
        for address in [
            "https://example.invalid/releases",
            "https://example.invalid/releases/tag/v0.0.0",
        ] {
            let (url, served) = server(address);
            assert_eq!(check(cache.path(), &url).await, None);
            served.join().unwrap();
            std::fs::remove_file(&stamp).unwrap();
        }
    }
}
