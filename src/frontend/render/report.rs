//! What the user reads about a failed model request: the line shown while
//! Mote waits to send it again, and the report left when it gives up. Every
//! word comes from [`ModelError`], which never holds provider body text.

use std::time::Duration;

use crate::contracts::{Fault, ModelError, READ_TIMEOUT_CODE, RetryWait, Stop};

/// What a transient failure was.
#[derive(Clone, Copy)]
enum Cause {
    RateLimited,
    Overloaded,
    ServerError,
    Unreachable,
    Dropped,
    Silent,
    Other,
}

fn cause(error: &ModelError) -> Cause {
    let code = error.code.as_deref().unwrap_or_default();
    match (error.http_status, code) {
        (Some(429), _) | (_, "rate_limit_error" | "rate_limit_exceeded") => Cause::RateLimited,
        (Some(503 | 529), _) | (_, "overloaded_error" | "service_unavailable") => Cause::Overloaded,
        (Some(500..=599), _) | (_, "server_error" | "internal_server_error" | "api_error") => {
            Cause::ServerError
        }
        (None, READ_TIMEOUT_CODE) => Cause::Silent,
        (None, "http_transient" | "transport_error") => Cause::Unreachable,
        (None, "early_eof" | "web_stream_error") => Cause::Dropped,
        _ => Cause::Other,
    }
}

fn provider(error: &ModelError) -> &str {
    error.provider.as_deref().unwrap_or("the provider")
}

/// Whole seconds for a countdown: the nearest, so jitter does not add one, and
/// at least one while anything is left.
pub fn countdown_seconds(left: Duration) -> u64 {
    ((left.as_millis() + 500) / 1000).max(1) as u64
}

/// Why a request is sent again: `openai overloaded`.
pub fn retry_reason(wait: &RetryWait) -> String {
    let name = provider(&wait.error);
    match cause(&wait.error) {
        Cause::RateLimited => format!("{name} rate limited"),
        Cause::Overloaded => format!("{name} overloaded"),
        Cause::ServerError => format!("{name} server error"),
        Cause::Unreachable => format!("cannot reach {name}"),
        Cause::Dropped => format!("lost the connection to {name}"),
        Cause::Silent => format!("{name} stopped responding"),
        Cause::Other => format!("{name} request failed"),
    }
}

/// `openai overloaded · retrying in 8s · attempt 2 of 5`
pub fn retry_line(wait: &RetryWait, seconds: u64) -> String {
    let reason = retry_reason(wait);
    format!(
        "{reason} · retrying in {seconds}s · attempt {} of {}",
        wait.attempt, wait.max_attempts
    )
}

/// Why a turn ended and what to do about it.
#[derive(Clone, Debug, PartialEq)]
pub struct FaultReport {
    heading: String,
    detail: Vec<String>,
    /// Commands the terminal offers. Meaningless without one.
    next: String,
}

impl FaultReport {
    /// The block the terminal leaves in the transcript.
    pub fn block(&self) -> String {
        let mut text = self.without_next();
        text.push_str("\n  ");
        text.push_str(&self.next);
        text
    }

    /// The report for a client without commands.
    pub fn without_next(&self) -> String {
        let mut text = format!("✗ {}", self.heading);
        for line in &self.detail {
            text.push_str("\n  ");
            text.push_str(line);
        }
        text
    }
}

/// The report for a failed model request, or `None` for other faults.
pub fn fault_report(fault: &Fault) -> Option<FaultReport> {
    let error = match fault {
        Fault::Budget => {
            return Some(FaultReport {
                heading: "Not enough room for the next request".to_string(),
                detail: Vec::new(),
                next: "/compact, then /retry · /model to switch".to_string(),
            });
        }
        Fault::Model(error) if error.stop != Stop::Cancelled => error,
        _ => return None,
    };
    let name = provider(error);
    let connection = error.connection.as_deref().unwrap_or(name);
    let message = error.message.as_deref();
    let mut detail = Vec::new();
    let (mut heading, next) = match error.stop {
        Stop::Transient => {
            let heading = match cause(error) {
                Cause::RateLimited => format!("{name} is rate limiting requests"),
                Cause::Overloaded => format!("{name} is overloaded"),
                Cause::ServerError => format!("{name} had a server error"),
                Cause::Unreachable => format!("Could not reach {name}"),
                Cause::Dropped => format!("Lost the connection to {name}"),
                Cause::Silent => format!("{name} stopped responding"),
                Cause::Other => format!("{name} could not finish the request"),
            };
            let next = match cause(error) {
                Cause::Unreachable | Cause::Dropped => "Check the connection, then /retry",
                _ => "/retry to try again · /model to switch",
            };
            (heading, next.to_string())
        }
        Stop::Limit => (
            format!("Usage limit reached on {connection}"),
            "/retry after it resets · /model to switch (another connection may bill separately)"
                .to_string(),
        ),
        Stop::AuthDenied => {
            let heading = if error.http_status.is_some() {
                format!("{name} rejected the credential")
            } else {
                // Refused before anything was sent, and the message says why.
                detail.extend(message.map(|text| {
                    let reason = text.split("; use /login").next().unwrap_or(text);
                    reason.to_string()
                }));
                format!("No usable credential for {connection}")
            };
            // `/login` cannot help a connection whose key comes from a command.
            let next = match message.is_some_and(|text| text.contains("key_command")) {
                false => format!("/login {connection}, then /retry"),
                true if error.http_status.is_some() => {
                    "Check key_command in connections.json, then /retry".to_string()
                }
                // The message above says how to find out what is wrong.
                true => "/retry to try again · /model to switch".to_string(),
            };
            (heading, next)
        }
        Stop::ContextOverflow => (
            "The conversation is too long for this model".to_string(),
            "/compact, then /retry · /model for a larger one".to_string(),
        ),
        Stop::Truncated => (
            "The reply was cut off".to_string(),
            "/retry to try again".to_string(),
        ),
        Stop::Failed | Stop::Cancelled => {
            let heading = if error.http_status.is_some() {
                format!("{name} rejected the request")
            } else {
                format!("The request to {name} failed")
            };
            // The transport's own message only repeats the status.
            detail.extend(
                message
                    .filter(|text| !text.starts_with("provider request failed with HTTP"))
                    .map(str::to_string),
            );
            let next = if message.is_some_and(|text| text.contains("/login")) {
                "/login or /model, then /retry"
            } else {
                "/model to switch · /retry to try again"
            };
            (heading, next.to_string())
        }
    };
    let status = error.http_status.map(|status| format!("HTTP {status}"));
    // A code made from the status would repeat it.
    let code = error
        .code
        .clone()
        .filter(|code| !code.starts_with("http_") || code == "http_transient");
    let facts: Vec<String> = status.into_iter().chain(code).collect();
    if !facts.is_empty() {
        heading.push_str(&format!(" ({})", facts.join(", ")));
    }
    if let Some(delay) = error.retry_after.filter(|delay| delay.as_secs() > 0) {
        detail.push(format!(
            "It asked to wait {} before another try.",
            rounded(delay)
        ));
    }
    if error.attempts > 1 {
        detail.push(format!("Gave up after {} attempts.", error.attempts));
    }
    Some(FaultReport {
        heading,
        detail,
        next,
    })
}

/// A wait, rounded up to the unit a person would plan in.
fn rounded(delay: Duration) -> String {
    let seconds = delay.as_secs() + u64::from(delay.subsec_nanos() > 0);
    match seconds {
        0..120 => format!("{seconds}s"),
        120..7200 => format!("{} min", seconds.div_ceil(60)),
        _ => format!("{} h", seconds.div_ceil(3600)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(stop: Stop, status: Option<u16>, code: &str) -> ModelError {
        ModelError {
            http_status: status,
            ..ModelError::new(stop)
                .with_raw_code(code)
                .with_provider("openai")
                .with_connection("api-key")
        }
    }

    fn block(error: ModelError) -> String {
        fault_report(&Fault::Model(error))
            .expect("a report")
            .block()
    }

    #[test]
    fn a_spent_retry_names_the_cause_and_next_step() {
        let failure = ModelError {
            attempts: 5,
            ..error(Stop::Transient, Some(529), "overloaded_error")
        };
        assert_eq!(
            block(failure),
            "✗ openai is overloaded (HTTP 529, overloaded_error)\n  \
             Gave up after 5 attempts.\n  \
             /retry to try again · /model to switch"
        );
    }

    #[test]
    fn a_status_is_not_said_twice_and_jitter_adds_no_second() {
        let refused = error(Stop::Failed, Some(400), "http_400")
            .with_message("provider request failed with HTTP 400");
        assert_eq!(
            block(refused),
            "✗ openai rejected the request (HTTP 400)\n  \
             /model to switch · /retry to try again"
        );
        assert_eq!(countdown_seconds(Duration::from_millis(1090)), 1);
        assert_eq!(countdown_seconds(Duration::from_millis(20)), 1);
        assert_eq!(countdown_seconds(Duration::from_secs(8)), 8);
    }

    #[test]
    fn a_silent_server_is_named_as_such() {
        let silent = ModelError {
            attempts: 2,
            ..error(Stop::Transient, None, READ_TIMEOUT_CODE)
        };
        assert_eq!(
            block(silent),
            "✗ openai stopped responding (read_timeout)\n  \
             Gave up after 2 attempts.\n  \
             /retry to try again · /model to switch"
        );
    }

    #[test]
    fn a_long_requested_wait_is_shown() {
        let failure = ModelError {
            retry_after: Some(Duration::from_secs(301)),
            ..error(Stop::Transient, Some(429), "http_429")
        };
        assert_eq!(
            block(failure),
            "✗ openai is rate limiting requests (HTTP 429)\n  \
             It asked to wait 6 min before another try.\n  \
             /retry to try again · /model to switch"
        );
    }

    #[test]
    fn a_key_from_a_command_is_not_sent_to_login() {
        let refused = error(Stop::AuthDenied, Some(401), "invalid_api_key")
            .with_message("refused; check key_command in connections.json, or use /models");
        assert!(block(refused).ends_with("\n  Check key_command in connections.json, then /retry"));
        let failed = error(Stop::AuthDenied, None, "key_command_failed")
            .with_message("key_command `helper` printed no key; run it in a terminal to see why");
        assert_eq!(
            block(failed),
            "✗ No usable credential for api-key (key_command_failed)\n  \
             key_command `helper` printed no key; run it in a terminal to see why\n  \
             /retry to try again · /model to switch"
        );
    }

    #[test]
    fn auth_failure_names_login() {
        let refused = error(Stop::AuthDenied, Some(401), "invalid_api_key");
        assert!(block(refused).ends_with("/login api-key, then /retry"));
        let missing = error(Stop::AuthDenied, None, "credential_unavailable")
            .with_message("api-key is not configured; use /login or /models");
        assert_eq!(
            block(missing),
            "✗ No usable credential for api-key (credential_unavailable)\n  \
             api-key is not configured\n  \
             /login api-key, then /retry"
        );
    }

    #[test]
    fn other_stops_offer_their_own_next_step() {
        for (stop, expected) in [
            (Stop::Limit, "Usage limit reached on api-key"),
            (Stop::ContextOverflow, "/compact, then /retry"),
            (Stop::Truncated, "The reply was cut off"),
            (Stop::Failed, "The request to openai failed"),
        ] {
            let text = block(error(stop.clone(), None, "x"));
            assert!(text.contains(expected), "{stop:?}: {text}");
        }
        assert!(
            fault_report(&Fault::Budget)
                .unwrap()
                .block()
                .contains("/compact")
        );
        assert_eq!(fault_report(&Fault::Model(Stop::Cancelled.into())), None);
        assert_eq!(fault_report(&Fault::Busy), None);
    }
}
