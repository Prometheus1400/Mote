//! When a failed model request is sent again, how long the loop waits first,
//! and what failed. [`RetryPolicy::DEFAULT`] holds every number.

use std::hash::{BuildHasher, Hasher};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::contracts::{ModelError, READ_TIMEOUT_CODE, RetryWait};

/// How transient model failures are retried (decision 0101).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RetryPolicy {
    /// Requests sent in total, the first one included.
    pub max_attempts: u64,
    /// Requests of one step that may end with the server silent until the
    /// read timeout. Each such wait is long, so this is lower.
    pub max_silent: u64,
    /// Wait after the first failure. It doubles after each further one.
    pub base: Duration,
    /// Longest wait the doubling reaches.
    pub max_backoff: Duration,
    /// Longest wait a provider can ask for. A longer one ends the step at
    /// once, so the user hears about it instead of watching a countdown.
    pub max_server_delay: Duration,
    /// Each backoff is varied by up to this share either way, so clients that
    /// failed together do not return together.
    pub jitter: f64,
}

impl RetryPolicy {
    /// Five requests, waiting about 1, 2, 4 and 8 seconds between them. A
    /// silent server gets one more.
    pub const DEFAULT: RetryPolicy = RetryPolicy {
        max_attempts: 5,
        max_silent: 2,
        base: Duration::from_secs(1),
        max_backoff: Duration::from_secs(30),
        max_server_delay: Duration::from_secs(60),
        jitter: 0.1,
    };

    /// The most requests the step can send, given that `failed` of them have
    /// failed, `silent` of those by a silent server, and the last in `error`.
    pub fn limit(&self, failed: u64, silent: u64, error: &ModelError) -> u64 {
        if error.code.as_deref() != Some(READ_TIMEOUT_CODE) {
            return self.max_attempts;
        }
        let left = self.max_silent.saturating_sub(silent);
        self.max_attempts.min(failed + left)
    }

    /// The wait before the next request, with the counts [`Self::limit`]
    /// takes. `None` means give up. `sample` picks the jitter and lies in
    /// `0.0..=1.0`.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    /// use mote::contracts::{ModelError, Stop};
    /// use mote::agent::model_retry::RetryPolicy;
    ///
    /// let transient = ModelError::new(Stop::Transient);
    /// assert_eq!(
    ///     RetryPolicy::DEFAULT.delay(1, 0, &transient, 0.5),
    ///     Some(Duration::from_secs(1))
    /// );
    /// assert_eq!(
    ///     RetryPolicy::DEFAULT.delay(5, 0, &transient, 0.5),
    ///     None
    /// );
    /// assert_eq!(
    ///     RetryPolicy::DEFAULT.delay(1, 0, &ModelError::new(Stop::Failed), 0.5),
    ///     None
    /// );
    /// ```
    pub fn delay(
        &self,
        failed: u64,
        silent: u64,
        error: &ModelError,
        sample: f64,
    ) -> Option<Duration> {
        if !error.is_transient() || failed >= self.limit(failed, silent, error) {
            return None;
        }
        let server = error.retry_after.unwrap_or_default();
        if server > self.max_server_delay {
            return None;
        }
        let doubled = 1u32 << failed.saturating_sub(1).min(20);
        let backoff = self.base.saturating_mul(doubled).min(self.max_backoff);
        let varied = backoff.mul_f64(1.0 + self.jitter * (sample * 2.0 - 1.0));
        // The provider's delay is a minimum, and a zero from it does not turn
        // the retries into a burst.
        Some(varied.max(server))
    }
}

impl Default for RetryPolicy {
    fn default() -> Self {
        RetryPolicy::DEFAULT
    }
}

/// A number in `0.0..1.0` that differs between calls. Jitter needs no more
/// than this, so no random number crate is linked.
pub fn jitter_sample() -> f64 {
    let bits = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    (bits % 1_000_000) as f64 / 1_000_000.0
}

/// The delay a provider asked for, from its `retry-after-ms` and `retry-after`
/// headers. The first is milliseconds. The second is seconds or an HTTP date.
/// A value that is neither is ignored.
pub fn server_delay(
    retry_after_ms: Option<&str>,
    retry_after: Option<&str>,
    now: SystemTime,
) -> Option<Duration> {
    if let Some(delay) = retry_after_ms.and_then(|value| seconds(value, 1000.0)) {
        return Some(delay);
    }
    let value = retry_after?.trim();
    if let Some(delay) = seconds(value, 1.0) {
        return Some(delay);
    }
    let at = UNIX_EPOCH.checked_add(Duration::from_secs(http_date(value)?))?;
    // A date already past asks for no wait.
    Some(at.duration_since(now).unwrap_or_default())
}

fn seconds(value: &str, per_second: f64) -> Option<Duration> {
    let number: f64 = value.trim().parse().ok()?;
    Duration::try_from_secs_f64(number / per_second).ok()
}

/// Unix seconds of an HTTP date in the one form servers must send,
/// `Sun, 06 Nov 1994 08:49:37 GMT`.
fn http_date(value: &str) -> Option<u64> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = value.split_once(", ")?.1.split(' ');
    let day: u64 = parts.next()?.parse().ok()?;
    let month = parts.next()?;
    let month = MONTHS.iter().position(|name| *name == month)? as u64 + 1;
    let year: u64 = parts.next()?.parse().ok()?;
    let mut clock = parts
        .next()?
        .split(':')
        .map(|part| part.parse::<u64>().ok());
    let (hour, minute, second) = (clock.next()??, clock.next()??, clock.next()??);
    if parts.next() != Some("GMT")
        || !(1970..=9999).contains(&year)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    // Days since 1970-01-01 in the Gregorian calendar, counting years from
    // March so the leap day falls last.
    let year = if month <= 2 { year - 1 } else { year };
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = year * 365 + year / 4 - year / 100 + year / 400 + day_of_year - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second)
}

/// What a transient failure was.
#[derive(Clone, Copy)]
pub(crate) enum Cause {
    RateLimited,
    Overloaded,
    ServerError,
    Unreachable,
    Dropped,
    Silent,
    Other,
}

pub(crate) fn cause(error: &ModelError) -> Cause {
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

pub(crate) fn provider(error: &ModelError) -> &str {
    error.provider.as_deref().unwrap_or("the provider")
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::Stop;

    fn error(stop: Stop, retry_after: Option<u64>) -> ModelError {
        ModelError {
            retry_after: retry_after.map(Duration::from_secs),
            ..ModelError::new(stop)
        }
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn backoff_doubles_and_stops_at_the_last_attempt() {
        let policy = RetryPolicy::DEFAULT;
        let transient = error(Stop::Transient, None);
        let waits: Vec<_> = (1..=5)
            .map(|failed| policy.delay(failed, 0, &transient, 0.5))
            .collect();
        assert_eq!(
            waits,
            [
                Some(secs(1)),
                Some(secs(2)),
                Some(secs(4)),
                Some(secs(8)),
                None
            ]
        );
        assert_eq!(
            policy.delay(1, 0, &transient, 0.0),
            Some(Duration::from_millis(900))
        );
        assert_eq!(
            policy.delay(1, 0, &transient, 1.0),
            Some(Duration::from_millis(1100))
        );
    }

    #[test]
    fn the_server_delay_is_a_minimum_with_a_limit() {
        let policy = RetryPolicy::DEFAULT;
        let wait =
            |failed, asked| policy.delay(failed, 0, &error(Stop::Transient, Some(asked)), 0.5);
        assert_eq!(wait(1, 7), Some(secs(7)));
        assert_eq!(wait(4, 2), Some(secs(8)));
        assert_eq!(wait(1, 0), Some(secs(1)));
        assert_eq!(wait(1, 60), Some(secs(60)));
        assert_eq!(wait(1, 61), None);
    }

    #[test]
    fn only_transient_failures_are_retried() {
        for stop in [
            Stop::Failed,
            Stop::Truncated,
            Stop::ContextOverflow,
            Stop::Cancelled,
            Stop::Limit,
            Stop::AuthDenied,
        ] {
            let failure = error(stop.clone(), Some(1));
            assert_eq!(
                RetryPolicy::DEFAULT.delay(1, 0, &failure, 0.5),
                None,
                "{stop:?}"
            );
        }
    }

    #[test]
    fn a_silent_server_is_asked_twice_at_most() {
        let policy = RetryPolicy::DEFAULT;
        let silent = ModelError::new(Stop::Transient).with_raw_code(READ_TIMEOUT_CODE);
        assert_eq!(policy.limit(1, 1, &silent), 2);
        assert!(policy.delay(1, 1, &silent, 0.5).is_some());
        assert!(policy.delay(2, 2, &silent, 0.5).is_none());
        // After other failures the first silence still gets one more, within
        // the five.
        assert_eq!(policy.limit(3, 1, &silent), 4);
        assert_eq!(policy.limit(5, 1, &silent), 5);
        // Another kind of failure keeps the full allowance.
        let other = ModelError::new(Stop::Transient).with_raw_code("http_transient");
        assert_eq!(policy.limit(2, 1, &other), 5);
    }

    #[test]
    fn retry_after_seconds_and_date_parse() {
        // 1994-11-06 08:49:07 UTC, thirty seconds before the date below.
        let now = UNIX_EPOCH + Duration::from_secs(784_111_747);
        let after = |value| server_delay(None, Some(value), now);
        assert_eq!(after("7"), Some(secs(7)));
        assert_eq!(after(" 2.5 "), Some(Duration::from_millis(2500)));
        assert_eq!(after("Sun, 06 Nov 1994 08:49:37 GMT"), Some(secs(30)));
        assert_eq!(after("Sun, 06 Nov 1994 08:00:00 GMT"), Some(secs(0)));
        for bad in [
            "",
            "soon",
            "-1",
            "inf",
            "NaN",
            "1e300",
            "Sunday, 06-Nov-94 08:49:37 GMT",
            "Sun, 06 Nov 1994 08:49:37 CET",
            "Sun, 06 Foo 1994 08:49:37 GMT",
            "Sun, 06 Nov 99999999999 08:49:37 GMT",
        ] {
            assert_eq!(after(bad), None, "{bad:?}");
        }
        assert_eq!(
            server_delay(Some("1500"), Some("2"), now),
            Some(Duration::from_millis(1500))
        );
        assert_eq!(server_delay(Some("x"), Some("2"), now), Some(secs(2)));
        assert_eq!(server_delay(None, None, now), None);
    }

    #[test]
    fn http_dates_cross_leap_days() {
        assert_eq!(http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(
            http_date("Thu, 29 Feb 2024 12:00:00 GMT"),
            Some(1_709_208_000)
        );
        assert_eq!(
            http_date("Fri, 01 Mar 2024 00:00:00 GMT"),
            Some(1_709_251_200)
        );
    }
}
