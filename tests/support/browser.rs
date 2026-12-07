//! A real browser for the page tests: `chrome-headless-shell` of Chrome for Testing, driven
//! directly over the Chrome `DevTools` Protocol (`CDP`) WebSocket.
//!
//! One browser process (or an already running one named by `CHROME_CDP_URL`) is shared across
//! tests; each test gets its own isolated `BrowserContext` via [`Browser::new_page`] so tests
//! can run in parallel without sharing cookies, storage, viewport size, or color-scheme media.
//! `bin/browser` fetches the pinned `chrome-headless-shell` into the user's cache.
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::File,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::{connect_async, tungstenite::Message};

use crate::cdp::{chrome_args, key_code, normalize_cdp_url, parse_ws_url, truthy, wrap_js};

/// How long [`Page::until`] waits for what it waits for.
const PATIENCE: Duration = Duration::from_secs(5);
/// How often polling checks again.
const AGAIN: Duration = Duration::from_millis(10);
/// How long browser startup waits for `DevTools` to print its WebSocket URL.
const START_PATIENCE: Duration = Duration::from_secs(15);
/// How long a single CDP command waits for a response.
const COMMAND_PATIENCE: Duration = Duration::from_secs(30);
/// How long [`Page::open`] waits for `Page.loadEventFired`.
const NAVIGATE_PATIENCE: Duration = Duration::from_secs(15);
/// Optional environment variable pointing to an existing CDP WebSocket endpoint (`ws://...`).
const CDP_URL_ENV: &str = "CHROME_CDP_URL";

/// Where `bin/browser` keeps `chrome-headless-shell`, fetching it when not cached yet.
fn fetched() -> PathBuf {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/bin/browser");
    let ran = Command::new("python3")
        .arg("-B")
        .arg(script)
        .stderr(Stdio::inherit())
        .output()
        .unwrap_or_else(|error| panic!("{script} could not be run: {error}"));
    assert!(
        ran.status.success(),
        "{script} did not fetch the browser ({})",
        ran.status
    );
    PathBuf::from(String::from_utf8(ran.stdout).unwrap().trim())
}

/// Lock helper that recovers the inner value if another task panicked while holding it.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A managed `chrome-headless-shell` child process and its temporary profile directory.
struct OwnedProcess {
    child: Child,
    ended: bool,
    /// Temporary profile and stderr log directory; removed after `end()` on drop.
    _scratch: tempfile::TempDir,
}

impl OwnedProcess {
    fn end(&mut self) {
        if self.ended {
            return;
        }
        let group = format!("-{}", self.child.id());
        let _ = Command::new("kill")
            .args(["-TERM", "--", &group])
            .stderr(Stdio::null())
            .status();
        let _ = self.child.wait();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Command::new("kill")
            .args(["-0", "--", &group])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
            && Instant::now() < deadline
        {
            std::thread::sleep(AGAIN);
        }
        let _ = Command::new("kill")
            .args(["-KILL", "--", &group])
            .stderr(Stdio::null())
            .status();
        self.ended = true;
    }
}

impl Drop for OwnedProcess {
    fn drop(&mut self) {
        self.end();
    }
}

type PendingMap = HashMap<u64, oneshot::Sender<Result<Value, String>>>;
type LoadMap = HashMap<String, watch::Sender<u64>>;

/// Multiplexed CDP WebSocket connection shared across all [`Page`] instances of a [`Browser`].
struct Cdp {
    tx: mpsc::UnboundedSender<String>,
    next_id: AtomicU64,
    pending: Arc<Mutex<PendingMap>>,
    loads: Arc<Mutex<LoadMap>>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Cdp {
    async fn connect(ws_url: &str) -> Arc<Self> {
        let (ws, _) = connect_async(ws_url)
            .await
            .unwrap_or_else(|error| panic!("could not connect to CDP at {ws_url}: {error}"));
        let (mut write, mut read) = ws.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let pending = Arc::new(Mutex::new(PendingMap::new()));
        let loads = Arc::new(Mutex::new(LoadMap::new()));

        let pending_task = Arc::clone(&pending);
        let loads_task = Arc::clone(&loads);
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    outgoing = rx.recv() => {
                        let Some(text) = outgoing else {
                            let _ = write.send(Message::Close(None)).await;
                            break;
                        };
                        if write.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    incoming = read.next() => {
                        let Some(Ok(message)) = incoming else {
                            break;
                        };
                        match message {
                            Message::Text(text) => {
                                Self::dispatch(&text, &pending_task, &loads_task);
                            }
                            Message::Ping(payload) => {
                                if write.send(Message::Pong(payload)).await.is_err() {
                                    break;
                                }
                            }
                            Message::Close(_) => break,
                            Message::Binary(_) | Message::Pong(_) | Message::Frame(_) => {}
                        }
                    }
                }
            }
            for (_, waiter) in lock(&pending_task).drain() {
                let _ = waiter.send(Err("CDP connection closed".to_owned()));
            }
        });

        Arc::new(Self {
            tx,
            next_id: AtomicU64::new(1),
            pending,
            loads,
            task: Mutex::new(Some(handle)),
        })
    }

    fn dispatch(text: &str, pending: &Mutex<PendingMap>, loads: &Mutex<LoadMap>) {
        let Ok(msg) = serde_json::from_str::<Value>(text) else {
            return;
        };
        if let Some(id) = msg.get("id").and_then(Value::as_u64) {
            if let Some(waiter) = lock(pending).remove(&id) {
                let outcome = msg.get("error").map_or_else(
                    || Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                    |error| Err(error.to_string()),
                );
                let _ = waiter.send(outcome);
            }
            return;
        }
        if msg.get("method").and_then(Value::as_str) == Some("Page.loadEventFired")
            && let Some(session_id) = msg.get("sessionId").and_then(Value::as_str)
            && let Some(sender) = lock(loads).get(session_id)
        {
            sender.send_modify(|count| *count += 1);
        }
    }

    fn register_session(&self, session_id: &str) -> watch::Receiver<u64> {
        let (tx, rx) = watch::channel(0u64);
        lock(&self.loads).insert(session_id.to_owned(), tx);
        rx
    }

    fn unregister_session(&self, session_id: &str) {
        lock(&self.loads).remove(session_id);
    }

    async fn call(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut payload = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session_id {
            payload["sessionId"] = Value::String(session.to_owned());
        }
        let encoded = serde_json::to_string(&payload).map_err(|error| error.to_string())?;
        let (waiter, answer) = oneshot::channel();
        lock(&self.pending).insert(id, waiter);
        if self.tx.send(encoded).is_err() {
            lock(&self.pending).remove(&id);
            return Err("CDP connection closed".to_owned());
        }
        match tokio::time::timeout(COMMAND_PATIENCE, answer).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_)) => Err("CDP response channel closed".to_owned()),
            Err(_) => {
                lock(&self.pending).remove(&id);
                Err(format!("{method} timed out after {COMMAND_PATIENCE:?}"))
            }
        }
    }

    async fn shutdown(&self) {
        let handle = lock(&self.task).take();
        if let Some(handle) = handle {
            handle.abort();
            let _ = handle.await;
        }
    }
}

/// One `chrome-headless-shell` browser shared by every test in a run.
pub struct Browser {
    cdp: Arc<Cdp>,
    owned: Option<OwnedProcess>,
}

impl Browser {
    /// Connects to `CHROME_CDP_URL` when set, otherwise starts one `chrome-headless-shell`
    /// process pinned by `bin/browser`.
    pub async fn start() -> Self {
        let external = std::env::var(CDP_URL_ENV).ok();
        if let Some(ws_url) =
            normalize_cdp_url(external.as_deref()).unwrap_or_else(|message| panic!("{message}"))
        {
            let cdp = Cdp::connect(&ws_url).await;
            return Self { cdp, owned: None };
        }

        let place = fetched();
        let binary = place.join("chrome-headless-shell-linux64/chrome-headless-shell");
        let scratch = tempfile::tempdir().unwrap();
        let profile = scratch.path().join("profile");
        let log_path = scratch.path().join("chrome.log");
        let log_file = File::create(&log_path).unwrap();

        let mut child = Command::new(&binary)
            .args(chrome_args(&profile))
            .stdout(Stdio::null())
            .stderr(Stdio::from(log_file))
            // its own group, so that every renderer and helper process ends with it
            .process_group(0)
            .spawn()
            .unwrap_or_else(|error| panic!("could not start {}: {error}", binary.display()));

        let deadline = Instant::now() + START_PATIENCE;
        let ws_url = loop {
            let log = std::fs::read_to_string(&log_path).unwrap_or_default();
            if let Some(url) = parse_ws_url(&log) {
                break url;
            }
            if let Some(status) = child.try_wait().unwrap() {
                panic!("chrome-headless-shell exited early ({status}):\n{log}");
            }
            assert!(
                Instant::now() < deadline,
                "chrome-headless-shell did not print a DevTools URL within {START_PATIENCE:?}:\n{log}"
            );
            tokio::time::sleep(AGAIN).await;
        };

        let owned = OwnedProcess {
            child,
            ended: false,
            _scratch: scratch,
        };
        let cdp = Cdp::connect(&ws_url).await;
        Self {
            cdp,
            owned: Some(owned),
        }
    }

    /// Opens an isolated `BrowserContext` and page that runs `scripts` first in every document.
    pub async fn new_page(&self, scripts: &[&str]) -> Page {
        let created_ctx = self
            .cdp
            .call(
                None,
                "Target.createBrowserContext",
                json!({"disposeOnDetach": true}),
            )
            .await
            .unwrap_or_else(|error| panic!("Target.createBrowserContext failed: {error}"));
        let context_id = created_ctx["browserContextId"].as_str().unwrap().to_owned();

        let created_target = self
            .cdp
            .call(
                None,
                "Target.createTarget",
                json!({
                    "url": "about:blank",
                    "browserContextId": context_id,
                    "width": 1280,
                    "height": 800,
                }),
            )
            .await
            .unwrap_or_else(|error| panic!("Target.createTarget failed: {error}"));
        let target_id = created_target["targetId"].as_str().unwrap().to_owned();

        let attached = self
            .cdp
            .call(
                None,
                "Target.attachToTarget",
                json!({"targetId": target_id, "flatten": true}),
            )
            .await
            .unwrap_or_else(|error| panic!("Target.attachToTarget failed: {error}"));
        let session_id = attached["sessionId"].as_str().unwrap().to_owned();

        let loads = self.cdp.register_session(&session_id);
        let page = Page {
            cdp: Arc::clone(&self.cdp),
            context_id,
            session_id,
            loads,
            closed: AtomicBool::new(false),
        };
        page.cdp("Page.enable", json!({})).await;
        for script in scripts {
            page.cdp(
                "Page.addScriptToEvaluateOnNewDocument",
                json!({"source": script}),
            )
            .await;
        }
        page
    }

    /// Closes the CDP connection, and stops the browser if this runner started it.
    pub async fn close(mut self) {
        if let Some(mut owned) = self.owned.take() {
            let _ = self.cdp.call(None, "Browser.close", json!({})).await;
            self.cdp.shutdown().await;
            owned.end();
        } else {
            self.cdp.shutdown().await;
        }
    }
}

/// One isolated page inside its own `BrowserContext`, safe to run concurrently with sibling pages.
pub struct Page {
    cdp: Arc<Cdp>,
    context_id: String,
    session_id: String,
    loads: watch::Receiver<u64>,
    closed: AtomicBool,
}

impl Page {
    /// Sends a CDP command to this page's session and returns its result.
    async fn cdp(&self, command: &str, params: Value) -> Value {
        self.cdp
            .call(Some(&self.session_id), command, params)
            .await
            .unwrap_or_else(|error| panic!("{command} failed: {error}"))
    }

    /// Disposes this page's `BrowserContext` so its storage and renderer are freed promptly.
    pub async fn close(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.cdp.unregister_session(&self.session_id);
        let _ = self
            .cdp
            .call(
                None,
                "Target.disposeBrowserContext",
                json!({"browserContextId": self.context_id}),
            )
            .await;
    }

    /// Opens `url`, and returns once the browser has fired the document's `load` event.
    pub async fn open(&self, url: &str) {
        let mut loads = self.loads.clone();
        let before = *loads.borrow_and_update();
        let result = self.cdp("Page.navigate", json!({"url": url})).await;
        if let Some(error) = result.get("errorText").and_then(Value::as_str) {
            panic!("could not open {url}: {error}");
        }
        if result.get("loaderId").is_some() {
            let waited =
                tokio::time::timeout(NAVIGATE_PATIENCE, loads.wait_for(|&count| count > before))
                    .await;
            assert!(
                matches!(waited, Ok(Ok(_))),
                "page did not finish loading {url} within {NAVIGATE_PATIENCE:?}"
            );
        }
    }

    /// Runs `script` as the body of an async function on the page with `args` bound to
    /// `arguments`, and returns its resolved JSON value.
    pub async fn js(&self, script: &str, args: Value) -> Value {
        let expression = wrap_js(script, &args);
        let result = self
            .cdp(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "awaitPromise": true,
                    "returnByValue": true,
                }),
            )
            .await;
        if let Some(details) = result.get("exceptionDetails") {
            let message = details["exception"]["description"]
                .as_str()
                .or_else(|| details["text"].as_str())
                .map_or_else(|| details.to_string(), str::to_owned);
            panic!("the page could not run `{script}`: {message}");
        }
        result["result"]
            .get("value")
            .cloned()
            .unwrap_or(Value::Null)
    }

    /// Runs `script` (as [`Page::js`] does) every 10ms until it returns what JavaScript takes
    /// for true, and answers with that. After 5 seconds the test fails, saying `what` was
    /// waited for and what came back last.
    pub async fn until(&self, what: &str, script: &str, args: Value) -> Value {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let value = self.js(script, args.clone()).await;
            if truthy(&value) {
                return value;
            }
            assert!(
                Instant::now() < deadline,
                "{what}: not so after {PATIENCE:?} (last: {value})"
            );
            tokio::time::sleep(AGAIN).await;
        }
    }

    /// Has the page shown in `theme` ("dark" or "light", as the system would prefer it) in a
    /// window `width` by `height`, and waits until the page has taken the size.
    pub async fn look(&self, theme: &str, width: u32, height: u32) {
        self.cdp(
            "Emulation.setEmulatedMedia",
            json!({"features": [{"name": "prefers-color-scheme", "value": theme}]}),
        )
        .await;
        self.cdp(
            "Emulation.setDeviceMetricsOverride",
            json!({"width": width, "height": height, "deviceScaleFactor": 1, "mobile": false}),
        )
        .await;
        self.until(
            &format!("the window is {width} by {height} in the {theme}"),
            "const [width, height, theme] = arguments; \
             return innerWidth === width && innerHeight === height \
                 && matchMedia(`(prefers-color-scheme: ${theme})`).matches;",
            json!([width, height, theme]),
        )
        .await;
    }

    /// A key pressed and let go, as a person presses it: `Tab` or `ArrowRight`. The browser
    /// does what the key does there: it moves the focus, or scrolls what has it.
    pub async fn key(&self, key: &str) {
        let code = key_code(key).unwrap_or_else(|| panic!("the key {key} is not known here"));
        for kind in ["rawKeyDown", "keyUp"] {
            self.cdp(
                "Input.dispatchKeyEvent",
                json!({"type": kind, "key": key, "code": key, "windowsVirtualKeyCode": code}),
            )
            .await;
        }
    }

    /// Captures a PNG screenshot of the viewport and writes it to `path`.
    pub async fn screenshot(&self, path: &std::path::Path) {
        use base64::Engine as _;
        let res = self
            .cdp("Page.captureScreenshot", json!({"format": "png"}))
            .await;
        let data = res["data"].as_str().expect("screenshot base64 data");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .expect("valid base64 screenshot");
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(path, bytes).expect("write screenshot");
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.cdp.unregister_session(&self.session_id);
        let cdp = Arc::clone(&self.cdp);
        let context_id = self.context_id.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = cdp
                    .call(
                        None,
                        "Target.disposeBrowserContext",
                        json!({"browserContextId": context_id}),
                    )
                    .await;
            });
        }
    }
}
