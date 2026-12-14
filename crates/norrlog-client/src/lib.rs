//! Attach to the shared `norrlogd`, starting it if nobody has.
//!
//! Every app that reads the log shares one daemon, and whichever starts
//! first starts it. None owns it: the daemon is started with
//! `--idle-exit`, counts the sockets held open on it, and exits once the last
//! one has gone and nothing has asked it anything for that long. So a client
//! does three things, and this crate is those three things:
//!
//! 1. Asks `/api/hello` whether a daemon is already there, and refuses one
//!    whose [`norrlog_api::API_VERSION`] differs from its own, saying which
//!    side to update.
//! 2. If nothing is listening, starts one. Two clients can race to this; the
//!    loser's daemon finds the port taken and exits with status 3, and the
//!    loser then attaches to the winner like anybody else.
//! 3. Holds a socket — [`Client::events`] — for as long as it wants the daemon
//!    kept alive.
//!
//! Plain requests count as activity but not as a client: a client that only
//! polls keeps the daemon alive by polling more often than the idle timeout.

pub mod install;
pub mod since;
use futures_util::{Stream, StreamExt};
use norrlog_api::{Event, Hello, API_VERSION, IDENTITY, OLD_IDENTITY};
use serde::de::DeserializeOwned;
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub use norrlog_api as api;

/// The daemon's default port.
pub const DEFAULT_PORT: u16 = 8777;

/// The status `norrlogd` exits with when its port is already taken.
pub const EXIT_PORT_IN_USE: i32 = 3;

/// Why a request or a start failed. Every variant names the port it is
/// about where there is one; `Display` says what to do about it, in words
/// for the user.
#[derive(Debug)]
pub enum Error {
    /// Nothing answered on the port.
    Unreachable {
        /// The port asked.
        port: u16,
        /// The connection error, as the HTTP client put it.
        why: String,
    },
    /// Something took the connection and said nothing before the wait ran
    /// out. An norrlogd binds its port before its initial parse and answers
    /// once that is done, so this is most often one still parsing.
    Busy {
        /// The port asked.
        port: u16,
    },
    /// An norrlogd on its initial parse, saying how far it has got. Nothing
    /// else is answered until it is done.
    Parsing {
        /// The port asked.
        port: u16,
        /// The daemon's process id.
        pid: u32,
        /// Bytes read of how many.
        progress: norrlog_api::ParseProgress,
    },
    /// Something answered, and it is not an norrlogd.
    NotOurs {
        /// The port asked.
        port: u16,
        /// What gave it away: the status, or the shape of the answer.
        why: String,
    },
    /// An norrlogd from before `/api/hello` existed.
    Outdated {
        /// The port asked.
        port: u16,
    },
    /// An norrlogd answered, speaking another version of the API.
    Incompatible {
        /// The port asked.
        port: u16,
        /// What it said about itself, its `api_version` included.
        daemon: Box<Hello>,
    },
    /// The daemon this started exited before it answered.
    DaemonExited {
        /// Its exit status; `None` when a signal ended it.
        /// [`EXIT_PORT_IN_USE`] means another program holds the port.
        status: Option<i32>,
    },
    /// The daemon could not be started at all.
    Spawn(std::io::Error),
    /// Started, and still not answering when the wait ran out.
    Timeout {
        /// The port asked.
        port: u16,
        /// How long it was given, since its last sign of life.
        waited: Duration,
    },
    /// The daemon answered a request with an error of its own.
    Api {
        /// The HTTP status, 4xx or 5xx.
        status: u16,
        /// The daemon's own message, from its `{"error": ...}` body, or the
        /// body itself when it has no such field.
        error: String,
    },
    /// The answer did not have the shape this client expects.
    Decode(String),
    /// A request failed in transport after the daemon was found: the
    /// connection dropped, the body could not be read.
    Http(String),
    /// The event stream (`/api/events`) failed or closed.
    Socket(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unreachable { port, why } => write!(f, "nothing is answering on port {port}: {why}"),
            Error::Busy { port } => write!(
                f,
                "port {port} is taken but not answering yet, most likely by an norrlogd still on its first parse"
            ),
            Error::Parsing { progress, .. } => {
                write!(f, "norrlogd is reading the log: {progress}")
            }
            Error::NotOurs { port, why } => {
                write!(f, "port {port} is held by something that is not norrlogd ({why})")
            }
            Error::Outdated { port } => write!(
                f,
                "port {port} is held by an norrlogd from before the shared daemon (it has no \
                 /api/hello); quit whatever started it, most likely the parser app, and start again"
            ),
            Error::Incompatible { port, daemon } => {
                let side = if daemon.api_version < API_VERSION {
                    format!(
                        "the daemon is older: quit norrlogd {} (pid {}) and update it",
                        daemon.version, daemon.pid
                    )
                } else {
                    "this app is older than the daemon: update this app".to_string()
                };
                write!(
                    f,
                    "norrlogd on port {port} speaks API {} and this app speaks {API_VERSION}; {side}",
                    daemon.api_version
                )
            }
            Error::DaemonExited { status } => match status {
                Some(s) => write!(f, "norrlogd exited with status {s} before answering"),
                None => write!(f, "norrlogd was killed before answering"),
            },
            Error::Spawn(e) => write!(f, "could not start norrlogd: {e}"),
            Error::Timeout { port, waited } => {
                write!(f, "norrlogd started but was not answering on port {port} after {waited:?}")
            }
            Error::Api { status, error } => write!(f, "norrlogd answered {status}: {error}"),
            Error::Decode(e) => write!(f, "norrlogd's answer did not decode: {e}"),
            Error::Http(e) => write!(f, "{e}"),
            Error::Socket(e) => write!(f, "event stream: {e}"),
        }
    }
}

impl std::error::Error for Error {}

/// A result whose error is this crate's [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// How to start a daemon when none is running.
#[derive(Debug, Clone)]
pub struct Spawn {
    /// The `norrlogd` binary.
    pub program: PathBuf,
    /// Arguments after `--port` and `--idle-exit`: `--log`, `--game-dir` and
    /// the like. Whichever app starts the daemon decides what it follows, so
    /// both apps should pass the same.
    pub args: Vec<OsString>,
    /// Environment set on the daemon on top of this process's own.
    pub env: Vec<(OsString, OsString)>,
    /// How long the daemon outlives its last client.
    pub idle_exit: Duration,
    /// How long to wait for a started daemon to answer. A daemon saying its
    /// initial parse has got further is answering: the wait starts again.
    /// One that repeats the same progress is not.
    pub wait: Duration,
    /// Return [`Error::Parsing`] as soon as the started daemon reports its
    /// parse, rather than waiting it out, for a caller that shows progress.
    pub report_parsing: bool,
}

impl Spawn {
    /// Start `program` with no further arguments or environment, an idle
    /// exit of 30 seconds and a 30-second wait.
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Spawn {
            program: program.into(),
            args: Vec::new(),
            env: Vec::new(),
            idle_exit: Duration::from_secs(30),
            wait: Duration::from_secs(30),
            report_parsing: false,
        }
    }
}

/// A daemon this has checked is an norrlogd speaking its API.
#[derive(Debug, Clone)]
pub struct Client {
    port: u16,
    http: reqwest::Client,
    hello: Hello,
    /// Whether this client started the daemon, as opposed to finding one.
    started: bool,
}

impl Client {
    /// Attach to the daemon on `port`, which must already be running.
    pub async fn attach(port: u16) -> Result<Client> {
        let http = http()?;
        let hello = hello_at(&http, port).await?;
        check(port, &hello)?;
        Ok(Client {
            port,
            http,
            hello,
            started: false,
        })
    }

    /// Attach to the daemon on `port`, starting one with `spawn` if nothing
    /// is listening.
    pub async fn attach_or_spawn(port: u16, spawn: &Spawn) -> Result<Client> {
        let http = http()?;
        match hello_at(&http, port).await {
            Ok(hello) => {
                check(port, &hello)?;
                return Ok(Client {
                    port,
                    http,
                    hello,
                    started: false,
                });
            }
            Err(Error::Unreachable { .. }) => {}
            // Somebody else's daemon, on its first parse: wait it out, as
            // a daemon that answered nothing until then used to be waited
            // out inside the hello's own deadline.
            Err(Error::Parsing { .. }) if !spawn.report_parsing => {
                return Self::await_parse(http, port, spawn.wait).await;
            }
            Err(e) => return Err(e),
        }

        let mut cmd = tokio::process::Command::new(&spawn.program);
        cmd.arg("--port")
            .arg(port.to_string())
            .arg("--idle-exit")
            .arg(spawn.idle_exit.as_secs().max(1).to_string())
            .args(&spawn.args)
            .envs(spawn.env.iter().map(|(k, v)| (k, v)))
            .stdin(std::process::Stdio::null())
            // Not ours to stop: the daemon outlives whoever started it for as
            // long as anybody else is attached.
            .kill_on_drop(false);
        // Windows: CREATE_NO_WINDOW, or the daemon opens a console window of
        // its own over the game; CREATE_NEW_PROCESS_GROUP, so a Ctrl+C meant
        // for whoever started it does not reach it too.
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000 | 0x0000_0200);
        let mut child = cmd.spawn().map_err(Error::Spawn)?;

        let mut stall = Stall::new(spawn.wait);
        let mut lost_race = false;
        loop {
            match hello_at(&http, port).await {
                Ok(hello) => {
                    check(port, &hello)?;
                    // Ours if ours is the one answering; a daemon that lost
                    // the race has already exited.
                    let started = !lost_race && hello.pid == child.id().unwrap_or(0);
                    return Ok(Client {
                        port,
                        http,
                        hello,
                        started,
                    });
                }
                Err(e @ Error::Parsing { .. }) if spawn.report_parsing => return Err(e),
                // Getting on with it, however long the log, so long as it
                // is getting further.
                Err(Error::Parsing { progress, .. }) => stall.heard(progress.read),
                // Busy is the daemon just started, on its initial parse.
                Err(Error::Unreachable { .. } | Error::Busy { .. }) => {}
                Err(e) => return Err(e),
            }
            if !lost_race {
                if let Ok(Some(status)) = child.try_wait() {
                    // Somebody else bound the port between our hello and our
                    // daemon's bind: theirs is the daemon, and it will answer
                    // once it is ready. Anything else is a real failure.
                    if status.code() == Some(EXIT_PORT_IN_USE) {
                        lost_race = true;
                    } else {
                        return Err(Error::DaemonExited {
                            status: status.code(),
                        });
                    }
                }
            }
            if stall.expired() {
                return Err(Error::Timeout {
                    port,
                    waited: spawn.wait,
                });
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Wait for the daemon on `port` to finish its first parse and attach.
    /// `wait` is how long it may go without saying it has got further.
    async fn await_parse(http: reqwest::Client, port: u16, wait: Duration) -> Result<Client> {
        let mut stall = Stall::new(wait);
        loop {
            match hello_at(&http, port).await {
                Ok(hello) => {
                    check(port, &hello)?;
                    return Ok(Client {
                        port,
                        http,
                        hello,
                        started: false,
                    });
                }
                Err(Error::Parsing { progress, .. }) => stall.heard(progress.read),
                Err(Error::Busy { .. }) => {}
                Err(e) => return Err(e),
            }
            if stall.expired() {
                return Err(Error::Timeout { port, waited: wait });
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// The port this client talks to.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// What `/api/hello` said when this attached.
    pub fn hello(&self) -> &Hello {
        &self.hello
    }

    /// Whether this client started the daemon it is attached to.
    pub fn started_daemon(&self) -> bool {
        self.started
    }

    /// Ask `/api/hello` again: who is attached, and what is being followed.
    pub async fn refresh_hello(&mut self) -> Result<&Hello> {
        self.hello = self.get("/api/hello").await?;
        Ok(&self.hello)
    }

    /// Put a panel up on the overlay, or refresh it. See
    /// [`norrlog_api::Panel`]: it lapses unless put again within its TTL.
    pub async fn put_panel(&self, id: &str, panel: &norrlog_api::Panel) -> Result<()> {
        let url = format!("http://127.0.0.1:{}/api/panels/{id}", self.port);
        let resp = self
            .http
            .put(&url)
            .json(panel)
            .send()
            .await
            .map_err(|e| Error::Http(e.to_string()))?;
        Self::status_only(resp).await
    }

    /// POST a JSON body, for the few settings the daemon takes that way
    /// (`/api/class-levels`, `/api/alerts`). Only the status matters: a change
    /// the daemon could not save answers with an error status, which comes
    /// back as [`Error::Api`] carrying its words, never as a success.
    pub async fn post_json(&self, path: &str, body: &serde_json::Value) -> Result<()> {
        let url = format!("http://127.0.0.1:{}{path}", self.port);
        let resp = self
            .http
            .post(&url)
            .json(body)
            .send()
            .await
            .map_err(|e| Error::Http(e.to_string()))?;
        Self::status_only(resp).await
    }

    /// PUT a JSON body and decode the answer as `T`.
    pub async fn put_for<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<T> {
        let url = format!("http://127.0.0.1:{}{path}", self.port);
        let resp = self
            .http
            .put(&url)
            .json(body)
            .send()
            .await
            .map_err(|e| Error::Http(e.to_string()))?;
        Self::decoded(path, resp).await
    }

    /// POST a JSON body and decode the answer as `T`.
    pub async fn post_for<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<T> {
        let url = format!("http://127.0.0.1:{}{path}", self.port);
        let resp = self
            .http
            .post(&url)
            .json(body)
            .send()
            .await
            .map_err(|e| Error::Http(e.to_string()))?;
        Self::decoded(path, resp).await
    }

    /// A response as `T`, or the daemon's error.
    async fn decoded<T: DeserializeOwned>(path: &str, resp: reqwest::Response) -> Result<T> {
        let status = resp.status();
        let bytes = resp.bytes().await.map_err(|e| Error::Http(e.to_string()))?;
        if !status.is_success() {
            let error = serde_json::from_slice::<norrlog_api::ApiError>(&bytes)
                .map(|e| e.error)
                .unwrap_or_else(|_| String::from_utf8_lossy(&bytes).into_owned());
            return Err(Error::Api {
                status: status.as_u16(),
                error,
            });
        }
        serde_json::from_slice(&bytes).map_err(|e| Error::Decode(format!("{path}: {e}")))
    }

    /// Take a panel down.
    pub async fn delete_panel(&self, id: &str) -> Result<()> {
        let url = format!("http://127.0.0.1:{}/api/panels/{id}", self.port);
        let resp = self
            .http
            .delete(&url)
            .send()
            .await
            .map_err(|e| Error::Http(e.to_string()))?;
        Self::status_only(resp).await
    }

    async fn status_only(resp: reqwest::Response) -> Result<()> {
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        let body = resp.bytes().await.unwrap_or_default();
        let error = serde_json::from_slice::<norrlog_api::ApiError>(&body)
            .map(|e| e.error)
            .unwrap_or_else(|_| String::from_utf8_lossy(&body).into_owned());
        Err(Error::Api {
            status: status.as_u16(),
            error,
        })
    }

    /// Any GET, decoded as `T`. For endpoints not yet typed in
    /// [`norrlog_api`], `T` can be `serde_json::Value`.
    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let url = format!("http://127.0.0.1:{}{path}", self.port);
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| Error::Http(e.to_string()))?;
        let status = resp.status();
        let body = resp.bytes().await.map_err(|e| Error::Http(e.to_string()))?;
        if !status.is_success() {
            let error = serde_json::from_slice::<norrlog_api::ApiError>(&body)
                .map(|e| e.error)
                .unwrap_or_else(|_| String::from_utf8_lossy(&body).into_owned());
            return Err(Error::Api {
                status: status.as_u16(),
                error,
            });
        }
        serde_json::from_slice(&body).map_err(|e| Error::Decode(format!("{path}: {e}")))
    }

    /// Any GET, as the raw body: an image, say `/api/item-icon`.
    pub async fn get_bytes(&self, path: &str) -> Result<Vec<u8>> {
        let url = format!("http://127.0.0.1:{}{path}", self.port);
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| Error::Http(e.to_string()))?;
        let status = resp.status();
        let body = resp.bytes().await.map_err(|e| Error::Http(e.to_string()))?;
        if !status.is_success() {
            return Err(Error::Api {
                status: status.as_u16(),
                error: String::from_utf8_lossy(&body).into_owned(),
            });
        }
        Ok(body.to_vec())
    }

    /// Open `/api/events`. The daemon counts this as a client for as long as
    /// the stream is held, so holding it is how an app keeps the daemon up.
    ///
    /// The stream ends when the daemon goes. An item that fails to decode is
    /// yielded as an error and the stream carries on.
    ///
    /// [`Event::Missed`] says this stream fell behind and lost events:
    /// anything a client builds from events should then be read again from
    /// the API.
    pub async fn events(&self) -> Result<impl Stream<Item = Result<Event>> + Unpin + use<>> {
        let url = format!("ws://127.0.0.1:{}/api/events", self.port);
        let (ws, _) = tokio_tungstenite::connect_async(url)
            .await
            .map_err(|e| Error::Socket(e.to_string()))?;
        use tokio_tungstenite::tungstenite::Message;
        Ok(Box::pin(ws.filter_map(|m| async move {
            match m {
                Ok(Message::Text(t)) => Some(
                    serde_json::from_str::<Event>(&t)
                        .map_err(|e| Error::Decode(format!("{e}: {t}"))),
                ),
                Ok(Message::Close(_)) => None,
                Ok(_) => None,
                Err(e) => Some(Err(Error::Socket(e.to_string()))),
            }
        })))
    }
}

impl Client {
    /// Open `/ws`: the full snapshot the parser's views draw from, once on
    /// connect and again on every change. Untyped, because the snapshot is
    /// the engine's own and still moves with it; read the fields a view
    /// needs. Like [`Client::events`], holding it counts as a client.
    pub async fn snapshots(
        &self,
    ) -> Result<impl Stream<Item = Result<serde_json::Value>> + Unpin + use<>> {
        let url = format!("ws://127.0.0.1:{}/ws", self.port);
        let (ws, _) = tokio_tungstenite::connect_async(url)
            .await
            .map_err(|e| Error::Socket(e.to_string()))?;
        use tokio_tungstenite::tungstenite::Message;
        Ok(Box::pin(ws.filter_map(|m| async move {
            match m {
                Ok(Message::Text(t)) => {
                    Some(serde_json::from_str(&t).map_err(|e| Error::Decode(format!("/ws: {e}"))))
                }
                Ok(Message::Close(_)) => None,
                Ok(_) => None,
                Err(e) => Some(Err(Error::Socket(e.to_string()))),
            }
        })))
    }
}

/// How long a daemon has gone without getting further with its initial
/// parse. Shared by both waits, so a daemon that keeps answering with the
/// same progress runs out of time however it was found.
struct Stall {
    last: Option<u64>,
    since: Instant,
    wait: Duration,
}

impl Stall {
    fn new(wait: Duration) -> Self {
        Stall {
            last: None,
            since: Instant::now(),
            wait,
        }
    }

    /// The daemon said it has read this far.
    fn heard(&mut self, read: u64) {
        if self.last != Some(read) {
            self.last = Some(read);
            self.since = Instant::now();
        }
    }

    fn expired(&self) -> bool {
        self.since.elapsed() >= self.wait
    }
}

fn http() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(2))
        .no_proxy()
        .build()
        .map_err(|e| Error::Http(e.to_string()))
}

/// How long `/api/hello` gets to answer before the port counts as busy.
const HELLO_WAIT: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(5)
};

/// How long a bare connection gets. Windows retries a refused connection to
/// a closed local port for about two seconds before saying so.
const CONNECT_WAIT: Duration = Duration::from_secs(4);

async fn hello_at(http: &reqwest::Client, port: u16) -> Result<Hello> {
    // Whether anything is listening, asked on its own. A daemon in its
    // initial parse is listening and accepts the connection; it just does not
    // answer yet, which is what Busy means. Asked through the HTTP request
    // alone, Windows' slow refusal of a closed port outlasted the reply
    // deadline, and nothing at all read as a daemon starting up.
    match tokio::time::timeout(
        CONNECT_WAIT,
        tokio::net::TcpStream::connect(("127.0.0.1", port)),
    )
    .await
    {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => {
            return Err(Error::Unreachable {
                port,
                why: e.to_string(),
            })
        }
        Err(_) => {
            return Err(Error::Unreachable {
                port,
                why: "the connection was never accepted".into(),
            })
        }
    }
    let url = format!("http://127.0.0.1:{port}/api/hello");
    let resp = match http.get(&url).timeout(HELLO_WAIT).send().await {
        Ok(r) => r,
        Err(e) if e.is_connect() => {
            return Err(Error::Unreachable {
                port,
                why: e.to_string(),
            })
        }
        Err(e) if e.is_timeout() => return Err(Error::Busy { port }),
        Err(e) => {
            return Err(Error::NotOurs {
                port,
                why: e.to_string(),
            })
        }
    };
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        // Every norrlogd answers `/api/snapshot`; one that predates the
        // shared daemon has no `/api/hello`. Most likely the parser app's own
        // daemon from before the rebuild, and it needs saying as that.
        let snap = format!("http://127.0.0.1:{port}/api/snapshot");
        if http
            .get(&snap)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
        {
            return Err(Error::Outdated { port });
        }
    }
    if !resp.status().is_success() {
        return Err(Error::NotOurs {
            port,
            why: format!("/api/hello answered {}", resp.status()),
        });
    }
    let hello = resp.json::<Hello>().await.map_err(|e| Error::NotOurs {
        port,
        why: format!("/api/hello: {e}"),
    })?;
    match hello.parsing {
        Some(progress) => Err(Error::Parsing {
            port,
            pid: hello.pid,
            progress,
        }),
        None => Ok(hello),
    }
}

fn check(port: u16, hello: &Hello) -> Result<()> {
    if hello.identity != IDENTITY && hello.identity != OLD_IDENTITY {
        return Err(Error::NotOurs {
            port,
            why: format!("it calls itself {:?}", hello.identity),
        });
    }
    if hello.api_version != API_VERSION {
        return Err(Error::Incompatible {
            port,
            daemon: Box::new(hello.clone()),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A listener that is bound and never answers, as norrlogd is during
    /// its initial parse, is busy, not a stranger.
    #[tokio::test]
    async fn a_port_that_accepts_and_says_nothing_is_busy() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let got = hello_at(&http().unwrap(), port).await;
        assert!(
            matches!(got, Err(Error::Busy { port: p }) if p == port),
            "{got:?}"
        );
        drop(l);
    }

    /// A daemon on its first parse answers hello with how far it has got,
    /// and that is what attaching hears, not a daemon to use yet.
    #[tokio::test]
    async fn a_daemon_still_parsing_says_how_far() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let mut h = hello(API_VERSION);
        h.parsing = Some(norrlog_api::ParseProgress {
            read: 512 * 1024 * 1024,
            total: 800 * 1024 * 1024,
        });
        let body = serde_json::to_string(&h).unwrap();
        std::thread::spawn(move || {
            // The probe connection, then the request.
            for _ in 0..2 {
                let (mut c, _) = l.accept().unwrap();
                let mut buf = [0u8; 1024];
                let _ = c.set_read_timeout(Some(Duration::from_millis(200)));
                if c.read(&mut buf).unwrap_or(0) == 0 {
                    continue;
                }
                let _ = write!(
                    c,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                    body.len()
                );
                return;
            }
        });
        let got = Client::attach(port).await;
        match got {
            Err(e @ Error::Parsing { pid: 42, .. }) => {
                assert_eq!(
                    e.to_string(),
                    "norrlogd is reading the log: 64% (512 of 800 MB)"
                )
            }
            other => panic!("{other:?}"),
        }
    }

    /// Answer every hello on `l` with the same parse progress, for as long
    /// as the test runs.
    fn parse_forever(l: std::net::TcpListener, read: u64) {
        use std::io::{Read, Write};
        let mut h = hello(API_VERSION);
        h.parsing = Some(norrlog_api::ParseProgress {
            read,
            total: read * 2,
        });
        let body = serde_json::to_string(&h).unwrap();
        std::thread::spawn(move || {
            for c in l.incoming() {
                let Ok(mut c) = c else { return };
                let mut buf = [0u8; 1024];
                let _ = c.set_read_timeout(Some(Duration::from_millis(200)));
                if c.read(&mut buf).unwrap_or(0) == 0 {
                    continue;
                }
                let _ = write!(
                    c,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
                    body.len()
                );
            }
        });
    }

    /// A daemon this started that keeps answering with the same progress is
    /// stalled, not getting on with it: the wait runs out, as it does for a
    /// daemon found mid-parse.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_started_daemon_repeating_its_progress_runs_out_of_time() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("norrlog-stall-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Stands in for norrlogd: it ignores its arguments and binds nothing;
        // the listener below answers for it.
        let program = dir.join("fake-norrlogd");
        std::fs::write(&program, "#!/bin/sh\nexec sleep 3\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();

        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let mut spawn = Spawn::new(&program);
        spawn.wait = Duration::from_millis(800);
        let attach = Client::attach_or_spawn(port, &spawn);
        let serve = async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            parse_forever(
                std::net::TcpListener::bind(("127.0.0.1", port)).unwrap(),
                1 << 20,
            );
            std::future::pending::<()>().await
        };
        let got = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::select! {
                got = attach => got,
                _ = serve => unreachable!(),
            }
        })
        .await;
        let _ = std::fs::remove_dir_all(&dir);
        match got {
            Ok(Err(Error::Timeout { port: p, .. })) => assert_eq!(p, port),
            other => panic!("still waiting, or not a timeout: {other:?}"),
        }
    }

    /// A daemon from before the rename is still ours.
    #[test]
    fn the_old_daemon_name_is_still_ours() {
        let mut h = hello(API_VERSION);
        h.identity = OLD_IDENTITY.into();
        assert!(check(1, &h).is_ok());
    }

    fn hello(api_version: u32) -> Hello {
        Hello {
            identity: IDENTITY.into(),
            version: "0.0.9".into(),
            api_version,
            pid: 42,
            port: 1,
            started_at: 0,
            game: "everquest-legends".into(),
            log: String::new(),
            character: String::new(),
            server: String::new(),
            game_dir: None,
            clients: 0,
            idle_exit_secs: None,
            clock_offset: None,
            zone: None,
            parsing: None,
        }
    }

    /// The refusal has to say which side is behind, or the person reading it
    /// updates the wrong thing.
    #[test]
    fn incompatible_names_the_side_to_update() {
        assert!(check(1, &hello(API_VERSION)).is_ok());
        let older = check(1, &hello(API_VERSION - 1)).unwrap_err().to_string();
        assert!(
            older.contains("the daemon is older") && older.contains("pid 42"),
            "{older}"
        );
        let newer = check(1, &hello(API_VERSION + 1)).unwrap_err().to_string();
        assert!(newer.contains("update this app"), "{newer}");
        let mut other = hello(API_VERSION);
        other.identity = "nginx".into();
        assert!(matches!(check(1, &other), Err(Error::NotOurs { .. })));
    }

    #[tokio::test]
    async fn nothing_listening_is_unreachable() {
        // Port 1 is privileged and never an norrlogd.
        assert!(matches!(
            Client::attach(1).await,
            Err(Error::Unreachable { .. })
        ));
    }
}
