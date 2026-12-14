//! Requests from a view: `Client::get`, run on the daemon thread's tokio
//! runtime (reqwest needs one) and awaited from GPUI's executor.

use norrlog_client::Client;
use serde::de::DeserializeOwned;
use std::future::Future;

#[derive(Clone)]
pub struct Api {
    pub rt: tokio::runtime::Handle,
    pub client: Client,
    /// The daemon and log this client reads, for views that must not mix
    /// one log's answers into another's.
    pub source: Source,
}

/// Which daemon answered and which log it follows. A reply is only good for
/// the source it was asked of: two logs number their fights from 1 alike, and
/// their lines alike, so a fight id or a search cursor from one means
/// something else in the other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub pid: u32,
    pub started_at: i64,
    pub port: u16,
    pub log: String,
}

impl Source {
    pub fn of(hello: &norrlog_api::Hello) -> Source {
        Source {
            pid: hello.pid,
            started_at: hello.started_at,
            port: hello.port,
            log: hello.log.clone(),
        }
    }
}

/// The source a view's state was fetched from, and a count that moves
/// whenever it changes, so a reply asked of the old one can be dropped.
#[derive(Debug, Default)]
pub struct Followed {
    source: Option<Source>,
    epoch: u64,
}

impl Followed {
    /// Take on `source`. True when it is not the one the view's state came
    /// from, which the view must then clear. Losing the daemon (`None`)
    /// changes nothing: the same daemon coming back keeps what was shown.
    pub fn attach(&mut self, source: Option<&Source>) -> bool {
        match source {
            Some(s) if self.source.as_ref() != Some(s) => {
                self.source = Some(s.clone());
                self.epoch += 1;
                true
            }
            _ => false,
        }
    }

    /// What a request carries, to be checked with [`Followed::current`]
    /// when its reply arrives.
    pub fn ticket(&self) -> u64 {
        self.epoch
    }

    /// Whether a reply asked under `ticket` is still about this source.
    pub fn current(&self, ticket: u64) -> bool {
        ticket == self.epoch
    }
}

impl Api {
    pub fn get<T: DeserializeOwned + Send + 'static>(
        &self,
        path: String,
    ) -> impl Future<Output = Result<T, String>> + use<T> {
        let client = self.client.clone();
        let task = self
            .rt
            .spawn(async move { client.get::<T>(&path).await.map_err(|e| e.to_string()) });
        async move { task.await.map_err(|e| e.to_string())? }
    }

    /// A POST of a JSON body; only whether it worked comes back.
    pub fn post_json(
        &self,
        path: String,
        body: serde_json::Value,
    ) -> impl Future<Output = Result<(), String>> + use<> {
        let client = self.client.clone();
        // A refusal reads as the daemon's own words, as the renderer shows
        // the response body.
        let task = self.rt.spawn(async move {
            client.post_json(&path, &body).await.map_err(|e| match e {
                norrlog_client::Error::Api { error, .. } => error,
                e => e.to_string(),
            })
        });
        async move { task.await.map_err(|e| e.to_string())? }
    }

    /// A POST of a JSON body, with the answer decoded.
    pub fn post_for<T: DeserializeOwned + Send + 'static>(
        &self,
        path: String,
        body: serde_json::Value,
    ) -> impl Future<Output = Result<T, String>> + use<T> {
        let client = self.client.clone();
        let task = self.rt.spawn(async move {
            client
                .post_for::<T>(&path, &body)
                .await
                .map_err(|e| match e {
                    norrlog_client::Error::Api { error, .. } => error,
                    e => e.to_string(),
                })
        });
        async move { task.await.map_err(|e| e.to_string())? }
    }

    /// A PUT of a JSON body, with the answer decoded. No view here PUTs
    /// today; kept beside `post_for` as the client offers both.
    #[allow(dead_code)]
    pub fn put_for<T: DeserializeOwned + Send + 'static>(
        &self,
        path: String,
        body: serde_json::Value,
    ) -> impl Future<Output = Result<T, String>> + use<T> {
        let client = self.client.clone();
        let task = self.rt.spawn(async move {
            client
                .put_for::<T>(&path, &body)
                .await
                .map_err(|e| match e {
                    norrlog_client::Error::Api { error, .. } => error,
                    e => e.to_string(),
                })
        });
        async move { task.await.map_err(|e| e.to_string())? }
    }

    /// The daemon's origin, for a URL handed to the browser.
    pub fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.client.port())
    }
}

/// `application/x-www-form-urlencoded`, as `URLSearchParams` writes it.
pub fn query(pairs: &[(&str, String)]) -> String {
    let enc = |s: &str| {
        let mut out = String::new();
        for b in s.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => {
                    out.push(b as char)
                }
                b' ' => out.push('+'),
                _ => out.push_str(&format!("%{b:02X}")),
            }
        }
        out
    };
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{Followed, Source};

    /// A source for tests: a daemon `pid` following `log`.
    pub(crate) fn source(pid: u32, log: &str) -> Source {
        Source {
            pid,
            started_at: 1_800_000_000,
            port: 49152,
            log: log.into(),
        }
    }

    #[test]
    fn a_reply_is_kept_only_while_its_source_is_followed() {
        let (a, b) = (
            source(10, "eqlog_Alpha_test.txt"),
            source(10, "eqlog_Beta_test.txt"),
        );
        let mut f = Followed::default();
        assert!(f.attach(Some(&a)), "the first source is a change");
        let asked_of_a = f.ticket();
        assert!(!f.attach(Some(&a)), "the same one again is not");
        assert!(!f.attach(None), "losing the daemon is not");
        assert!(!f.attach(Some(&a)), "nor is it coming back");
        assert!(f.current(asked_of_a));

        // Another log, even on the same daemon process, is a new source.
        assert!(f.attach(Some(&b)));
        assert!(!f.current(asked_of_a), "a late reply from the old log");
        assert!(f.current(f.ticket()));

        // The same log under a restarted daemon is a new source too.
        let restarted = Source {
            started_at: 1_800_000_100,
            ..b.clone()
        };
        let asked_of_b = f.ticket();
        assert!(f.attach(Some(&restarted)));
        assert!(!f.current(asked_of_b));
    }

    #[test]
    fn query_encodes_as_urlsearchparams_does() {
        let q = super::query(&[
            ("search", "a priest of najena".into()),
            ("build", "SHD/BRD".into()),
            ("limit", "300".into()),
        ]);
        assert_eq!(q, "search=a+priest+of+najena&build=SHD%2FBRD&limit=300");
    }
}
