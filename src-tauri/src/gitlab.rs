//! A read-only GitLab API client.

use std::fmt;
use std::time::{Duration, Instant};

use chrono::DateTime;
use serde_json::Value;
use ureq::http::HeaderMap;
use ureq::tls::{RootCerts, TlsConfig};
use url::Url;

const ATTEMPTS: u32 = 5;
const MAX_WAIT: Duration = Duration::from_secs(120);
/// Merge request descriptions can be a megabyte each.
const MAX_BODY: u64 = 200 * 1024 * 1024;

#[derive(Debug, PartialEq)]
pub enum Error {
    Unauthorized,
    Forbidden,
    Status(u16),
    Offline(String),
    BadResponse(String),
    Cancelled,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Unauthorized => write!(f, "GitLab rejected the token. It may have expired."),
            Error::Forbidden => write!(f, "The token needs the read_api scope."),
            Error::Status(404) => write!(f, "There is no GitLab API at this address."),
            Error::Status(code) if (300..400).contains(code) => {
                write!(
                    f,
                    "This address redirects elsewhere. Use the final address."
                )
            }
            Error::Status(code) => write!(f, "GitLab answered with an error ({code})."),
            Error::Offline(reason) => write!(f, "Can't reach GitLab: {reason}"),
            Error::BadResponse(reason) => write!(f, "Unexpected answer from GitLab: {reason}"),
            Error::Cancelled => write!(f, "Cancelled"),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub struct Client<'a> {
    agent: ureq::Agent,
    base: Url,
    token: String,
    /// First retry delay; it doubles each time.
    backoff: Duration,
    cancelled: Box<dyn Fn() -> bool + 'a>,
}

pub struct Page {
    pub body: Value,
    pub next: Option<Url>,
    /// The server's clock, in Unix seconds.
    pub date: Option<i64>,
}

impl<'a> Client<'a> {
    pub fn new(base: &Url, token: &str, cancelled: impl Fn() -> bool + 'a) -> Self {
        let agent = ureq::Agent::config_builder()
            .tls_config(
                // The system's store, so a private certificate authority works.
                TlsConfig::builder()
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .http_status_as_error(false)
            // A redirect could carry the token to another host.
            .max_redirects(0)
            .max_redirects_will_error(false)
            .timeout_global(Some(Duration::from_secs(60)))
            .user_agent("gitlab-web-app")
            .build()
            .new_agent();
        Self {
            agent,
            base: base.clone(),
            token: token.to_owned(),
            backoff: Duration::from_secs(1),
            cancelled: Box::new(cancelled),
        }
    }

    #[cfg(test)]
    pub fn without_backoff(mut self) -> Self {
        self.backoff = Duration::ZERO;
        self
    }

    /// An API URL, such as `projects` with its query.
    pub fn url(&self, path: &str, query: &[(&str, &str)]) -> Url {
        let mut url = self
            .base
            .join(&format!("api/v4/{path}"))
            .expect("a valid API path");
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        url
    }

    /// Checks that the token can read what a sync needs. Doesn't retry: someone is waiting.
    pub fn check(&self) -> Result<()> {
        self.get_once(&self.url("user", &[])).map_err(|(e, _)| e)?;
        self.get_once(&self.url("projects", &[("per_page", "1")]))
            .map_err(|(e, _)| e)?;
        Ok(())
    }

    pub fn get(&self, url: &Url) -> Result<Page> {
        let mut attempt = 1;
        loop {
            if (self.cancelled)() {
                return Err(Error::Cancelled);
            }
            match self.get_once(url) {
                Ok((page, pause)) => {
                    self.wait(pause)?;
                    return Ok(page);
                }
                Err((error, retry_after)) => {
                    let temporary = matches!(
                        error,
                        Error::Offline(_) | Error::Status(429) | Error::Status(500..=599)
                    );
                    if !temporary || attempt == ATTEMPTS {
                        return Err(error);
                    }
                    self.wait(retry_after.unwrap_or(self.backoff * 2u32.pow(attempt - 1)))?;
                    attempt += 1;
                }
            }
        }
    }

    /// The page and how long to pause after it, or the error and how long GitLab asks to wait.
    fn get_once(
        &self,
        url: &Url,
    ) -> std::result::Result<(Page, Duration), (Error, Option<Duration>)> {
        let mut response = self
            .agent
            .get(url.as_str())
            .header("Authorization", format!("Bearer {}", self.token))
            .call()
            .map_err(|e| (Error::Offline(e.to_string()), None))?;
        let headers = response.headers().clone();
        let status = response.status().as_u16();
        match status {
            200..=299 => {}
            401 => return Err((Error::Unauthorized, None)),
            403 => return Err((Error::Forbidden, None)),
            _ => {
                let wait = number(&headers, "retry-after").map(seconds);
                return Err((Error::Status(status), wait));
            }
        }
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY)
            .read_json()
            .map_err(|e| match e {
                ureq::Error::Json(e) => (Error::BadResponse(e.to_string()), None),
                e => (Error::Offline(e.to_string()), None),
            })?;
        let date = text(&headers, "date")
            .and_then(|date| DateTime::parse_from_rfc2822(date).ok())
            .map(|date| date.timestamp());
        let pause = match (
            number(&headers, "ratelimit-remaining"),
            number(&headers, "ratelimit-reset"),
            date,
        ) {
            (Some(0), Some(reset), Some(now)) => seconds(reset - now),
            _ => Duration::ZERO,
        };
        let page = Page {
            body,
            next: text(&headers, "link").and_then(|link| next_page(link, url)),
            date,
        };
        Ok((page, pause))
    }

    fn wait(&self, time: Duration) -> Result<()> {
        let end = Instant::now() + time.min(MAX_WAIT);
        while Instant::now() < end {
            if (self.cancelled)() {
                return Err(Error::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(200).min(end - Instant::now()));
        }
        Ok(())
    }
}

fn text<'h>(headers: &'h HeaderMap, name: &str) -> Option<&'h str> {
    headers.get(name)?.to_str().ok()
}

fn number(headers: &HeaderMap, name: &str) -> Option<i64> {
    text(headers, name)?.parse().ok()
}

fn seconds(count: i64) -> Duration {
    Duration::from_secs(count.max(0) as u64)
}

/// Follows a `Link` header, but takes only its query: the token never goes to another host.
fn next_page(link: &str, current: &Url) -> Option<Url> {
    let target = link
        .split(',')
        .find(|part| part.contains(r#"rel="next""#))?
        .split_once('<')?
        .1
        .split_once('>')?
        .0;
    let mut next = current.clone();
    next.set_query(Url::parse(target).ok()?.query());
    Some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_pages_stay_on_the_same_host() {
        let current = Url::parse("https://git.example.com/api/v4/issues?page=1").unwrap();
        let link = r#"<https://evil.example/steal?page=1>; rel="first", <https://evil.example/steal?page=2>; rel="next""#;
        assert_eq!(
            next_page(link, &current).unwrap().as_str(),
            "https://git.example.com/api/v4/issues?page=2"
        );
        assert_eq!(
            next_page(r#"<https://x.example/>; rel="last""#, &current),
            None
        );
    }
}
