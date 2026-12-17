//! Waiting out a network that doesn't answer, in the steps that talk to
//! GitHub: sync, pr, github and merge. As the scheduler does when it can't
//! list a project's issues, a step says so once, looks again later, and
//! says when GitHub answers again. A real answer, such as a rejected push,
//! a 4xx or a merge conflict, fails at once as before.

use std::time::{Duration, Instant};

use anyhow::Result;

/// How long to wait before each new try, in seconds: ten minutes in all.
const WAITS: [u64; 7] = [10, 20, 40, 80, 150, 150, 150];

/// What git, curl and gh say when a DNS lookup or a connection fails, or
/// when GitHub's servers are down, in lower case.
const UNREACHABLE: &[&str] = &[
    "could not resolve host",
    "temporary failure in name resolution",
    "no such host",
    "error connecting to",
    "failed to connect to",
    "couldn't connect to server",
    "connection refused",
    "connection reset",
    "connection timed out",
    "operation timed out",
    "network is unreachable",
    "i/o timeout",
    "tls handshake timeout",
    "ssl_error_syscall",
    "no server is currently available to service your request",
];

/// The waits between tries. A debug build waits
/// `FACTORY_TEST_NETWORK_WAIT` seconds each time instead when that is set,
/// so a test doesn't wait for minutes. Not in release builds.
pub fn waits() -> Vec<Duration> {
    #[cfg(debug_assertions)]
    if let Some(seconds) = std::env::var("FACTORY_TEST_NETWORK_WAIT").ok().and_then(|value| value.parse().ok()) {
        return WAITS.iter().map(|_| Duration::from_secs(seconds)).collect();
    }
    WAITS.iter().map(|&seconds| Duration::from_secs(seconds)).collect()
}

/// The HTTP statuses an error names: gh's `(HTTP 503)`, git's `HTTP 502`
/// and curl's `returned error: 503`.
fn statuses(text: &str) -> Vec<u16> {
    let lower = text.to_lowercase();
    let mut found = Vec::new();
    for marker in ["http ", "returned error: "] {
        let mut rest = lower.as_str();
        while let Some(at) = rest.find(marker) {
            rest = &rest[at + marker.len()..];
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if let (3, Ok(code)) = (digits.len(), digits.parse()) {
                found.push(code);
            }
        }
    }
    found
}

/// Whether an error is the network's or GitHub's servers', so the same call
/// may work later: a failed DNS lookup or connection, or an HTTP 5xx. An
/// error that names a 4xx is a real answer, whatever else it says.
pub fn transient(text: &str) -> bool {
    let codes = statuses(text);
    if !codes.is_empty() {
        return codes.iter().all(|code| (500..600).contains(code));
    }
    let lower = text.to_lowercase();
    UNREACHABLE.iter().any(|sign| lower.contains(sign))
}

/// What a wait says, once each: the first failure the network caused, and
/// the answer that ended it.
pub enum Said<'a> {
    /// The failure's first line, and how long the waits are in all.
    Lost(&'a str, Duration),
    /// How long after the first try the call went through.
    Back(Duration),
}

/// Calls `call` until it goes through, fails for real, or the waits run
/// out, sleeping through `waits` one at a time between tries. The last
/// failure is returned as it was, with a note that GitHub didn't answer
/// when the waits ran out.
pub fn patiently<T>(waits: &[Duration], sleep: &mut dyn FnMut(Duration), said: &mut dyn FnMut(Said), mut call: impl FnMut() -> Result<T>) -> Result<T> {
    let started = Instant::now();
    let total: Duration = waits.iter().sum();
    let mut left = waits.iter();
    let mut waited = false;
    loop {
        let error = match call() {
            Ok(value) => {
                if waited {
                    said(Said::Back(started.elapsed()));
                }
                return Ok(value);
            }
            Err(error) => error,
        };
        let text = format!("{error:#}");
        if !transient(&text) {
            return Err(error);
        }
        let Some(&wait) = left.next() else {
            return Err(error.context(format!("GitHub did not answer in {:.0} s of trying", started.elapsed().as_secs_f64())));
        };
        if !waited {
            let first = text.lines().find(|line| !line.trim().is_empty()).unwrap_or("").trim();
            said(Said::Lost(first, total));
        }
        waited = true;
        sleep(wait);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;

    const DNS: &str = "git fetch --quiet origin failed: fatal: unable to access 'https://github.com/o/r/': Could not resolve host: github.com";

    #[test]
    fn the_networks_errors_and_5xx_are_transient() {
        for text in [
            DNS,
            "GET repos/o/r/commits/abc/check-runs?per_page=100: gh: No server is currently available to service your request. Sorry about that. Please try resubmitting your request and contact us if the problem persists. (HTTP 503)",
            "GET repos/o/r/issues/9/comments?per_page=100&page=1: error connecting to api.github.com\ncheck your internet connection or https://githubstatus.com",
            "git push --quiet -u origin b failed: error: RPC failed; HTTP 502 curl 22 The requested URL returned error: 502",
            "fatal: unable to access 'https://github.com/o/r/': Failed to connect to github.com port 443 after 75003 ms: Operation timed out",
            "PUT repos/o/r/pulls/9/merge: gh: Server Error (HTTP 500)",
        ] {
            assert!(transient(text), "{text}");
        }
    }

    #[test]
    fn real_answers_are_not_transient() {
        for text in [
            "git push --quiet -u origin b failed: ! [rejected] b -> b (non-fast-forward)\nerror: failed to push some refs to 'https://github.com/o/r'",
            "git push failed: ! [remote rejected] b -> b (pre-receive hook declined)",
            "PUT repos/o/r/pulls/9/merge: gh: Pull Request is not mergeable (HTTP 405)",
            "POST repos/o/r/pulls: gh: Validation Failed (HTTP 422)",
            "GET repos/o/r/pulls/9: gh: Not Found (HTTP 404)",
            "fatal: unable to access 'https://github.com/o/r/': The requested URL returned error: 403",
            "merge: dev moved, and merging it in conflicts in: Sources/A.swift",
        ] {
            assert!(!transient(text), "{text}");
        }
    }

    /// Runs `call` with these waits, keeping what it slept and said.
    fn run<T>(waits: &[u64], call: impl FnMut() -> Result<T>) -> (Result<T>, Vec<u64>, Vec<String>) {
        let waits: Vec<Duration> = waits.iter().map(|&s| Duration::from_secs(s)).collect();
        let mut slept = Vec::new();
        let mut lines = Vec::new();
        let result = patiently(&waits, &mut |wait| slept.push(wait.as_secs()), &mut |said| match said {
            Said::Lost(why, total) => lines.push(format!("lost for up to {} s: {why}", total.as_secs())),
            Said::Back(_) => lines.push("back".to_string()),
        }, call);
        (result, slept, lines)
    }

    #[test]
    fn a_network_error_is_tried_again_until_it_goes_through() {
        let mut calls = 0;
        let (result, slept, lines) = run(&[10, 20, 40], || {
            calls += 1;
            if calls < 3 {
                bail!("{DNS}");
            }
            Ok("fetched")
        });
        assert_eq!(result.unwrap(), "fetched");
        assert_eq!(calls, 3);
        assert_eq!(slept, [10, 20]);
        assert_eq!(lines, [format!("lost for up to 70 s: {DNS}"), "back".to_string()]);
    }

    #[test]
    fn a_4xx_fails_at_once() {
        let mut calls = 0;
        let (result, slept, lines) = run(&[10, 20], || -> Result<()> {
            calls += 1;
            bail!("PUT repos/o/r/pulls/9/merge: gh: Pull Request is not mergeable (HTTP 405)")
        });
        assert!(format!("{:#}", result.unwrap_err()).contains("HTTP 405"));
        assert_eq!((calls, slept.len(), lines.len()), (1, 0, 0));
    }

    #[test]
    fn a_network_that_stays_down_fails_once_the_waits_run_out() {
        let mut calls = 0;
        let (result, slept, lines) = run(&[10, 20], || -> Result<()> {
            calls += 1;
            bail!("GET repos/o/r/pulls/9: gh: No server is currently available to service your request. (HTTP 503)")
        });
        let error = format!("{:#}", result.unwrap_err());
        assert!(error.starts_with("GitHub did not answer in ") && error.contains("(HTTP 503)"), "{error}");
        assert_eq!((calls, slept), (3, vec![10, 20]));
        assert_eq!(lines.len(), 1, "{lines:?}");
    }

    #[test]
    fn the_waits_come_to_about_ten_minutes() {
        let total: u64 = WAITS.iter().sum();
        assert!((540..=660).contains(&total), "{total}");
    }
}
