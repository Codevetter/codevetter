//! chromiumoxide-backed browser driver. Drives the user's installed Chrome
//! via CDP. We do not bundle Chromium — if Chrome isn't found, `launch`
//! returns a clear error and the caller surfaces it to the user.

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::{engine::general_purpose, Engine as _};
use chromiumoxide::cdp::browser_protocol::fetch::{
    ContinueRequestParams, EventRequestPaused, FailRequestParams,
};
use chromiumoxide::cdp::browser_protocol::network::{ErrorReason, EventWebSocketCreated};
use chromiumoxide::cdp::browser_protocol::page::{
    CaptureScreenshotFormat, CaptureScreenshotParams,
};
use chromiumoxide::cdp::js_protocol::runtime::{
    ConsoleApiCalledType, EventConsoleApiCalled, EventExceptionThrown, RemoteObject,
};
use chromiumoxide::{Browser as Cdp, BrowserConfig, Page};
use futures::StreamExt;
use serde::Deserialize;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

pub const DEFAULT_MAX_ELEMENTS: usize = 80;
const MAX_CONSOLE_ERRORS: usize = 20;
const MAX_CONSOLE_ERROR_CHARS: usize = 1_000;
const IGNORED_CONSOLE_ERRORS: [&str; 9] = [
    "TAURI_NOT_AVAILABLE",
    "__TAURI__",
    "ipc://localhost",
    "tauri://localhost",
    "[vite]",
    "Failed to fetch",
    "NetworkError",
    "net::ERR_",
    "ResizeObserver loop",
];

pub struct Browser {
    inner: Cdp,
    page: Page,
    handler: JoinHandle<()>,
    request_guard: Option<JoinHandle<()>>,
    guard_drain: mpsc::Sender<oneshot::Sender<()>>,
    blocked_requests: Arc<AtomicUsize>,
    interception_errors: Arc<AtomicUsize>,
    profile_dir: PathBuf,
}

#[derive(Debug, Clone)]
pub struct SnapshotOpts<'a> {
    /// Where to write the captured screenshot. `None` skips screenshot
    /// capture entirely — the right call for text-only providers (claude,
    /// gemini), where bytes get thrown away anyway.
    pub screenshot_path: Option<&'a Path>,
    /// Cap on interactable elements returned. Applied in the injected JS so
    /// huge pages don't waste serialization time.
    pub max_elements: usize,
}

impl Default for SnapshotOpts<'_> {
    fn default() -> Self {
        Self {
            screenshot_path: None,
            max_elements: DEFAULT_MAX_ELEMENTS,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PageState {
    pub url: String,
    pub title: String,
    /// One line per interactable element, prefixed by [idx]. Compact form
    /// the brain consumes alongside the screenshot (when available).
    pub element_list: String,
    pub screenshot_path: Option<PathBuf>,
    /// `data:image/jpeg;base64,…` form of the same screenshot. Filled when a
    /// screenshot was captured so the frontend can render it inline without
    /// configuring the asset:// protocol scope. JPEG q80 keeps payload small.
    pub screenshot_data_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct GenericPageSmoke {
    pub final_url: String,
    pub title: String,
    pub body_text_present: bool,
    pub body_visible: bool,
    pub response_status: Option<u16>,
    pub console_errors: Vec<String>,
    pub blocked_requests: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GenericPageProbe {
    body_text_present: bool,
    body_visible: bool,
    response_status: Option<u16>,
}

/// Builds the element-extraction JS with a cap inlined as `MAX`. Capping in
/// the page avoids serializing hundreds of elements over CDP and paying the
/// JSON parse cost on the Rust side. We sort by viewport-top so the cap
/// keeps the most-visible elements rather than truncating randomly.
fn extract_elements_js(max_elements: usize) -> String {
    format!(
        r#"
(() => {{
  const MAX = {max_elements};
  const out = [];
  const sel = 'a, button, input, textarea, select, [role="button"], [role="link"], [role="tab"], [role="menuitem"], [contenteditable="true"]';
  const nodes = document.querySelectorAll(sel);
  nodes.forEach((el) => {{
    const rect = el.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) return;
    const style = getComputedStyle(el);
    if (style.display === 'none' || style.visibility === 'hidden' || parseFloat(style.opacity) === 0) return;

    const tag = el.tagName.toLowerCase();
    const role = el.getAttribute('role') || tag;
    const aria = el.getAttribute('aria-label') || '';
    const placeholder = el.getAttribute('placeholder') || '';
    const value = (el.value || '').toString();
    const text = (el.innerText || el.textContent || '').trim().replace(/\s+/g, ' ').slice(0, 100);
    const label = (text || aria || placeholder || value).slice(0, 100);

    let sel = null;
    if (el.id) sel = '#' + CSS.escape(el.id);
    else if (el.getAttribute('data-testid')) sel = '[data-testid="' + el.getAttribute('data-testid') + '"]';
    else if (el.getAttribute('aria-label')) sel = tag + '[aria-label="' + el.getAttribute('aria-label') + '"]';
    else if (tag === 'a' && el.getAttribute('href')) sel = 'a[href="' + el.getAttribute('href') + '"]';

    out.push({{
      role,
      label,
      selector: sel,
      top: Math.round(rect.top),
    }});
  }});
  out.sort((a, b) => a.top - b.top);
  const clipped = out.slice(0, MAX);
  return JSON.stringify(clipped.map((it, idx) => ({{ idx, ...it }})));
}})()
"#,
    )
}

impl Browser {
    pub async fn launch() -> Result<Self, String> {
        Self::launch_with_policy(None).await
    }

    pub async fn launch_with_origin_guard(origin: reqwest::Url) -> Result<Self, String> {
        Self::launch_with_policy(Some(origin)).await
    }

    async fn launch_with_policy(allowed_origin: Option<reqwest::Url>) -> Result<Self, String> {
        // Unique profile dir per launch so concurrent Browser instances (e.g.
        // multiple agent runs queued back-to-back, or parallel test threads)
        // don't deadlock on chromiumoxide's default singleton lock.
        let profile_dir =
            std::env::temp_dir().join(format!("codevetter-chrome-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&profile_dir)
            .map_err(|e| format!("create profile dir {profile_dir:?}: {e}"))?;

        let mut builder = BrowserConfig::builder().user_data_dir(&profile_dir);
        // Fetch does not pause WebSocket handshakes. Route everything except
        // the pinned HTTP(S) origin to a local listener that never forwards.
        let deny_proxy = if let Some(origin) = &allowed_origin {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .map_err(|e| format!("bind local deny proxy: {e}"))?;
            let addr = listener
                .local_addr()
                .map_err(|e| format!("read deny proxy address: {e}"))?;
            let host = origin.host_str().ok_or("missing preview host")?;
            let port = origin
                .port_or_known_default()
                .ok_or("missing preview port")?;
            builder = builder
                .arg(format!("--proxy-server=http://{addr}"))
                .arg(format!(
                    "--proxy-bypass-list=<-loopback>;{}://{host}:{port}",
                    origin.scheme()
                ))
                .enable_request_intercept();
            Some(listener)
        } else {
            None
        };
        let config = builder
            .build()
            .map_err(|e| format!("BrowserConfig build failed: {e}"))?;

        let (mut inner, mut handler) = match Cdp::launch(config).await {
            Ok(launched) => launched,
            Err(error) => {
                let _ = std::fs::remove_dir_all(&profile_dir);
                return Err(format!(
                    "Failed to launch Chrome: {e}. CodeVetter relies on the Chrome \
                 you already have installed — install it from chrome.com if missing.",
                    e = error
                ));
            }
        };

        let handler_task = tokio::spawn(async move { while handler.next().await.is_some() {} });

        let page = inner
            .new_page("about:blank")
            .await
            .map_err(|e| format!("Failed to open new page: {e}"))?;

        let blocked_requests = Arc::new(AtomicUsize::new(0));
        let interception_errors = Arc::new(AtomicUsize::new(0));
        let (guard_drain, mut drains) = mpsc::channel::<oneshot::Sender<()>>(1);
        let request_guard = if let (Some(origin), Some(proxy)) = (allowed_origin, deny_proxy) {
            let mut sockets = page
                .event_listener::<EventWebSocketCreated>()
                .await
                .map_err(|e| format!("listen for WebSocket attempts: {e}"))?;
            let mut requests = match page.event_listener::<EventRequestPaused>().await {
                Ok(requests) => requests,
                Err(error) => {
                    let _ = inner.close().await;
                    handler_task.abort();
                    let _ = tokio::fs::remove_dir_all(&profile_dir).await;
                    return Err(format!("listen for browser requests: {error}"));
                }
            };
            let guard_page = page.clone();
            let blocked = blocked_requests.clone();
            let errors = interception_errors.clone();
            Some(tokio::spawn(async move {
                let mut pending: Option<oneshot::Sender<()>> = None;
                loop {
                    // Acknowledge only from the task that finishes the CDP command.
                    // Each additional request restarts the quiet period.
                    let event = tokio::select! {
                        biased;
                        socket = sockets.next() => {
                            if socket.is_none() { break; }
                            blocked.fetch_add(1, Ordering::Relaxed);
                            continue;
                        },
                        next = requests.next() => match next {
                            Some(event) => event,
                            None => break,
                        },
                        drain = drains.recv(), if pending.is_none() => {
                            let Some(reply) = drain else { break };
                            pending = Some(reply);
                            continue;
                        },
                        _ = tokio::time::sleep(Duration::from_millis(250)), if pending.is_some() => {
                            if let Some(reply) = pending.take() {
                                let _ = reply.send(());
                            }
                            continue;
                        },
                        accepted = proxy.accept() => {
                            if accepted.is_err() { break; }
                            // Drop the connection without reading or forwarding data.
                            continue;
                        },
                    };
                    let failed = if loopback_request_allowed(
                        &event.request.url,
                        &event.request.method,
                        &origin,
                    ) {
                        guard_page
                            .execute(ContinueRequestParams::new(event.request_id.clone()))
                            .await
                            .is_err()
                    } else {
                        blocked.fetch_add(1, Ordering::Relaxed);
                        guard_page
                            .execute(FailRequestParams::new(
                                event.request_id.clone(),
                                ErrorReason::BlockedByClient,
                            ))
                            .await
                            .is_err()
                    };
                    if failed {
                        // Chrome can cancel an individual paused request. Continue enforcing
                        // the policy for later requests and invalidate this route's evidence.
                        errors.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }))
        } else {
            None
        };

        Ok(Self {
            inner,
            page,
            handler: handler_task,
            request_guard,
            guard_drain,
            blocked_requests,
            interception_errors,
            profile_dir,
        })
    }

    pub async fn goto(&self, url: &str) -> Result<(), String> {
        self.page
            .goto(url)
            .await
            .map_err(|e| format!("goto({url}) failed: {e}"))?;
        // Best-effort settle. Some sites never fire load; cap the wait.
        let _ = tokio::time::timeout(Duration::from_secs(8), self.page.wait_for_navigation()).await;
        Ok(())
    }

    pub async fn snapshot(&self, opts: SnapshotOpts<'_>) -> Result<PageState, String> {
        let url = self
            .page
            .url()
            .await
            .map_err(|e| format!("page.url() failed: {e}"))?
            .unwrap_or_else(|| "about:blank".into());

        let title = self
            .page
            .get_title()
            .await
            .map_err(|e| format!("page.get_title() failed: {e}"))?
            .unwrap_or_default();

        let js = extract_elements_js(opts.max_elements);
        let raw_value = self
            .page
            .evaluate(js.as_str())
            .await
            .map_err(|e| format!("element-extraction JS failed: {e}"))?;
        let json_str: String = raw_value
            .into_value()
            .map_err(|e| format!("element-extraction value not a string: {e}"))?;
        let element_list = format_element_list(&json_str);

        let (screenshot_path, screenshot_data_url) = match opts.screenshot_path {
            Some(p) => {
                // JPEG q80 is ~5-10x smaller than PNG for typical screenshots
                // and the model doesn't care about exact pixel fidelity for
                // GUI navigation purposes.
                let params = CaptureScreenshotParams::builder()
                    .format(CaptureScreenshotFormat::Jpeg)
                    .quality(80)
                    .build();
                let bytes = self
                    .page
                    .screenshot(params)
                    .await
                    .map_err(|e| format!("screenshot failed: {e}"))?;
                tokio::fs::write(p, &bytes)
                    .await
                    .map_err(|e| format!("write screenshot {p:?}: {e}"))?;
                let encoded = general_purpose::STANDARD.encode(&bytes);
                (
                    Some(p.to_path_buf()),
                    Some(format!("data:image/jpeg;base64,{encoded}")),
                )
            }
            None => (None, None),
        };

        Ok(PageState {
            url,
            title,
            element_list,
            screenshot_path,
            screenshot_data_url,
        })
    }

    async fn drain_guard(&self) -> Result<(), String> {
        let (reply, ack) = oneshot::channel();
        let drained = tokio::time::timeout(Duration::from_secs(3), async {
            self.guard_drain.send(reply).await.ok()?;
            ack.await.ok()
        })
        .await;
        if !matches!(drained, Ok(Some(()))) {
            return Err("Browser request interception did not settle.".into());
        }
        Ok(())
    }

    pub async fn generic_page_smoke(&self, url: &str) -> Result<GenericPageSmoke, String> {
        if self.request_guard.is_some() {
            // A previous failed probe can leave a live document and timers.
            self.page
                .goto("about:blank")
                .await
                .map_err(|error| format!("reset guarded page: {error}"))?;
            self.drain_guard().await?;
        }
        let blocked_before = self.blocked_requests.load(Ordering::Relaxed);
        let errors_before = self.interception_errors.load(Ordering::Relaxed);
        let mut console_events = self
            .page
            .event_listener::<EventConsoleApiCalled>()
            .await
            .map_err(|error| format!("listen for console events: {error}"))?;
        let mut exception_events = self
            .page
            .event_listener::<EventExceptionThrown>()
            .await
            .map_err(|error| format!("listen for page exceptions: {error}"))?;

        self.page
            .goto(url)
            .await
            .map_err(|error| format!("goto({url}) failed: {error}"))?;
        let probe_value = self
            .page
            .evaluate(
                r#"
JSON.stringify((() => {
  const body = document.body;
  const navigation = performance.getEntriesByType('navigation')[0];
  return {
    bodyTextPresent: Boolean(body && body.innerText && body.innerText.trim()),
    bodyVisible: Boolean(body && body.getClientRects().length && getComputedStyle(body).visibility !== 'hidden'),
    responseStatus: Number.isFinite(navigation?.responseStatus) && navigation.responseStatus > 0
      ? navigation.responseStatus
      : null,
  };
})())
"#,
            )
            .await
            .map_err(|error| format!("generic page probe failed: {error}"))?;
        let probe_json: String = probe_value
            .into_value()
            .map_err(|error| format!("generic page probe returned invalid data: {error}"))?;
        let probe: GenericPageProbe = serde_json::from_str(&probe_json)
            .map_err(|error| format!("generic page probe returned invalid JSON: {error}"))?;

        // Give late microtasks a bounded window to surface console failures,
        // then drain only currently available events.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut console_errors = Vec::new();
        while console_errors.len() < MAX_CONSOLE_ERRORS {
            let event = tokio::time::timeout(Duration::from_millis(5), console_events.next()).await;
            let Ok(Some(event)) = event else {
                break;
            };
            if event.r#type != ConsoleApiCalledType::Error {
                continue;
            }
            let message = format_console_arguments(&event.args);
            if !ignored_console_error(&message) {
                console_errors.push(message);
            }
        }
        while console_errors.len() < MAX_CONSOLE_ERRORS {
            let event =
                tokio::time::timeout(Duration::from_millis(5), exception_events.next()).await;
            let Ok(Some(event)) = event else {
                break;
            };
            let message = event
                .exception_details
                .exception
                .as_ref()
                .and_then(|exception| exception.description.clone())
                .unwrap_or_else(|| event.exception_details.text.clone());
            let message = bounded_text(message);
            if !ignored_console_error(&message) && !console_errors.contains(&message) {
                console_errors.push(message);
            }
        }

        let final_url = self
            .page
            .url()
            .await
            .map_err(|error| format!("page.url() failed: {error}"))?
            .unwrap_or_else(|| url.to_string());
        let title = self
            .page
            .get_title()
            .await
            .map_err(|error| format!("page.get_title() failed: {error}"))?
            .unwrap_or_default();
        if self.request_guard.is_some() {
            self.drain_guard().await?;
            // Keep the document available for failure screenshots. The next
            // probe resets it and drains old events before taking its baseline.
        }
        if self
            .request_guard
            .as_ref()
            .is_some_and(JoinHandle::is_finished)
            || self.interception_errors.load(Ordering::Relaxed) != errors_before
        {
            return Err("Browser request interception could not verify this route.".into());
        }
        Ok(GenericPageSmoke {
            final_url,
            title,
            body_text_present: probe.body_text_present,
            body_visible: probe.body_visible,
            response_status: probe.response_status,
            console_errors,
            blocked_requests: self
                .blocked_requests
                .load(Ordering::Relaxed)
                .saturating_sub(blocked_before),
        })
    }

    pub async fn click(&self, selector: &str) -> Result<(), String> {
        let el = self
            .page
            .find_element(selector)
            .await
            .map_err(|e| format!("find_element({selector}): {e}"))?;
        el.click()
            .await
            .map_err(|e| format!("click({selector}): {e}"))?;
        Ok(())
    }

    pub async fn type_into(&self, selector: &str, text: &str) -> Result<(), String> {
        let el = self
            .page
            .find_element(selector)
            .await
            .map_err(|e| format!("find_element({selector}): {e}"))?;
        el.focus()
            .await
            .map_err(|e| format!("focus({selector}): {e}"))?;
        el.type_str(text)
            .await
            .map_err(|e| format!("type_str({selector}): {e}"))?;
        Ok(())
    }

    pub async fn press_key(&self, key: &str) -> Result<(), String> {
        // CDP Input.dispatchKeyEvent via evaluate is simplest for v0.
        let js = format!(
            r#"document.activeElement && document.activeElement.dispatchEvent(new KeyboardEvent('keydown', {{ key: {key:?}, bubbles: true }}))"#
        );
        self.page
            .evaluate(js.as_str())
            .await
            .map_err(|e| format!("press_key({key}): {e}"))?;
        Ok(())
    }

    pub async fn scroll(&self, delta: i32) -> Result<(), String> {
        let js = format!("window.scrollBy(0, {delta})");
        self.page
            .evaluate(js.as_str())
            .await
            .map_err(|e| format!("scroll({delta}): {e}"))?;
        Ok(())
    }

    pub async fn close(mut self) -> Result<(), String> {
        let close_result = self
            .inner
            .close()
            .await
            .map(|_| ())
            .map_err(|error| format!("close Chrome: {error}"));
        self.handler.abort();
        if let Some(request_guard) = self.request_guard.take() {
            request_guard.abort();
        }
        let _ = tokio::fs::remove_dir_all(&self.profile_dir).await;
        close_result
    }
}

fn loopback_request_allowed(raw_url: &str, method: &str, pinned_origin: &reqwest::Url) -> bool {
    if !matches!(method, "GET" | "HEAD") {
        return false;
    }
    reqwest::Url::parse(raw_url).is_ok_and(|candidate| {
        candidate.scheme() == pinned_origin.scheme()
            && candidate.origin() == pinned_origin.origin()
            && candidate.username().is_empty()
            && candidate.password().is_none()
    })
}

fn format_console_arguments(arguments: &[RemoteObject]) -> String {
    let mut message = arguments
        .iter()
        .take(8)
        .filter_map(|argument| {
            argument
                .value
                .as_ref()
                .map(ToString::to_string)
                .or_else(|| argument.description.clone())
        })
        .collect::<Vec<_>>()
        .join(" ");
    if message.is_empty() {
        message = "Console error without serializable arguments.".into();
    }
    bounded_text(message)
}

#[cfg(test)]
mod loopback_policy_tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    #[test]
    fn browser_policy_allows_only_safe_methods_on_the_pinned_origin() {
        let origin = reqwest::Url::parse("http://127.0.0.1:41880/").unwrap();
        assert!(loopback_request_allowed(
            "http://127.0.0.1:41880/page",
            "GET",
            &origin
        ));
        assert!(loopback_request_allowed(
            "http://127.0.0.1:41880/health",
            "HEAD",
            &origin
        ));
        assert!(!loopback_request_allowed(
            "http://127.0.0.2:41880/page",
            "GET",
            &origin
        ));
        assert!(!loopback_request_allowed(
            "http://127.0.0.1:41881/page",
            "GET",
            &origin
        ));
        assert!(!loopback_request_allowed(
            "http://user@127.0.0.1:41880/page",
            "GET",
            &origin
        ));
        assert!(!loopback_request_allowed(
            "http://127.0.0.1:41880/update",
            "POST",
            &origin
        ));
        assert!(!loopback_request_allowed(
            "https://127.0.0.1:41880/page",
            "GET",
            &origin
        ));
    }

    #[tokio::test]
    #[ignore = "requires installed headless Chrome"]
    async fn loopback_browser_reports_blocks_for_the_affected_route_only() {
        let preview = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let outside = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let preview_address = preview.local_addr().unwrap();
        let outside_address = outside.local_addr().unwrap();
        let preview_task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = preview.accept().await {
                tokio::spawn(async move {
                    let mut request = [0; 4096];
                    let length = stream.read(&mut request).await.unwrap();
                    let path = String::from_utf8_lossy(&request[..length]);
                    let body = if path.starts_with("GET /guarded ") {
                        format!(
                            "<p>Synthetic preview</p><script>setTimeout(() => new Image().src = 'http://{outside_address}/pixel', 200)</script>"
                        )
                    } else if path.starts_with("GET /socket ") {
                        format!("<p>Socket preview</p><script>new WebSocket('ws://{outside_address}/socket')</script>")
                    } else {
                        "<p>Synthetic clean preview</p>".into()
                    };
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                });
            }
        });
        let base = format!("http://{preview_address}");
        let origin = reqwest::Url::parse(&base).unwrap();
        let browser = Browser::launch_with_origin_guard(origin).await.unwrap();
        let guarded = browser.generic_page_smoke(&format!("{base}/guarded")).await;
        let captured = browser.snapshot(SnapshotOpts::default()).await;
        let socket = browser.generic_page_smoke(&format!("{base}/socket")).await;
        let clean = browser.generic_page_smoke(&format!("{base}/clean")).await;
        browser.close().await.unwrap();
        preview_task.abort();

        assert!(guarded.unwrap().blocked_requests >= 1);
        assert_eq!(captured.unwrap().url, format!("{base}/guarded"));
        assert!(socket.unwrap().blocked_requests >= 1);
        let clean = clean.unwrap();
        assert!(clean.body_visible && clean.body_text_present);
        assert_eq!(clean.blocked_requests, 0);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), outside.accept())
                .await
                .is_err()
        );
    }
}

fn bounded_text(mut value: String) -> String {
    if value.chars().count() <= MAX_CONSOLE_ERROR_CHARS {
        return value;
    }
    value = value.chars().take(MAX_CONSOLE_ERROR_CHARS).collect();
    value.push('…');
    value
}

fn ignored_console_error(value: &str) -> bool {
    IGNORED_CONSOLE_ERRORS
        .iter()
        .any(|pattern| value.contains(pattern))
}

/// Format the element list emitted by the injected JS into a compact
/// textual representation the brain consumes. Tight format ("0 button
/// \"Download\" #dl") saves ~50 chars/element vs the older fixed-width
/// layout — meaningful on dense pages where output tokens are 215x more
/// expensive than input tokens. Falls back to the raw JSON on parse error
/// so we don't lose information.
fn format_element_list(json_str: &str) -> String {
    #[derive(serde::Deserialize)]
    struct Item {
        idx: u32,
        role: String,
        label: String,
        selector: Option<String>,
        #[allow(dead_code)]
        top: i32,
    }
    let parsed: Result<Vec<Item>, _> = serde_json::from_str(json_str);
    match parsed {
        Ok(items) => {
            let mut out = String::new();
            for it in items {
                // "0 button \"Download for macOS\" #dl\n"
                // Selector is optional — omitted when we don't have a stable one.
                let label = it.label.replace('"', "'");
                match it.selector.as_deref() {
                    Some(sel) => {
                        out.push_str(&format!("{} {} \"{}\" {}\n", it.idx, it.role, label, sel))
                    }
                    None => out.push_str(&format!("{} {} \"{}\"\n", it.idx, it.role, label)),
                }
            }
            if out.is_empty() {
                "(no interactable elements visible)".into()
            } else {
                out
            }
        }
        Err(_) => json_str.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        bounded_text, format_element_list, ignored_console_error, Browser, SnapshotOpts,
        MAX_CONSOLE_ERROR_CHARS,
    };

    #[test]
    fn format_element_list_renders_compact_lines() {
        let json = r##"[
            {"idx":0,"role":"button","label":"Download","selector":"#dl","top":420},
            {"idx":1,"role":"a","label":"Pricing","selector":"a[href=\"/pricing\"]","top":80}
        ]"##;
        let out = format_element_list(json);
        // New compact format: `0 button "Download" #dl\n1 a "Pricing" a[href=...]`
        assert!(out.contains("0 button \"Download\" #dl"), "{out}");
        assert!(out.contains("1 a \"Pricing\""), "{out}");
    }

    #[test]
    fn format_element_list_omits_selector_when_absent() {
        let json = r##"[{"idx":0,"role":"button","label":"Click","selector":null,"top":0}]"##;
        let out = format_element_list(json);
        assert_eq!(out.trim(), "0 button \"Click\"");
    }

    #[test]
    fn format_element_list_escapes_inner_quotes() {
        let json =
            r##"[{"idx":0,"role":"button","label":"Press \"Go\"","selector":"#g","top":0}]"##;
        let out = format_element_list(json);
        assert!(out.contains("\"Press 'Go'\""), "{out}");
    }

    #[test]
    fn format_element_list_handles_empty_list() {
        let out = format_element_list("[]");
        assert_eq!(out, "(no interactable elements visible)");
    }

    #[test]
    fn console_diagnostics_are_bounded_and_known_noise_is_ignored() {
        let bounded = bounded_text("x".repeat(MAX_CONSOLE_ERROR_CHARS + 100));
        assert_eq!(bounded.chars().count(), MAX_CONSOLE_ERROR_CHARS + 1);
        assert!(bounded.ends_with('…'));
        assert!(ignored_console_error("[vite] hot update failed"));
        assert!(ignored_console_error("ResizeObserver loop limit exceeded"));
        assert!(!ignored_console_error(
            "Uncaught TypeError: checkout is undefined"
        ));
    }

    #[test]
    fn format_element_list_falls_back_on_bad_json() {
        let out = format_element_list("not-json-here");
        assert_eq!(out, "not-json-here");
    }

    /// End-to-end integration test against a real Chrome. Ignored by default;
    /// run with `cargo test -- --ignored agent::browser::tests::e2e` when you
    /// want to verify chromiumoxide wiring against the installed browser.
    #[tokio::test]
    #[ignore]
    async fn e2e_snapshot_and_click_against_real_chrome() {
        // Inline data: URL so the test is self-contained — no fixture files
        // and no network access required.
        let url = concat!(
            "data:text/html;charset=utf-8,",
            "%3Ctitle%3ETest%20Page%3C%2Ftitle%3E",
            "%3Cbutton%20id=%22b1%22%3EClick%20me%3C%2Fbutton%3E",
            "%3Ca%20id=%22home%22%20href=%22%2F%22%3EHome%3C%2Fa%3E",
        );
        let browser = Browser::launch().await.expect("launch chrome");
        browser.goto(url).await.expect("goto data:url");
        let state = browser
            .snapshot(SnapshotOpts::default())
            .await
            .expect("snapshot");
        assert_eq!(state.title, "Test Page", "title should populate");
        assert!(
            state.element_list.contains("Click me"),
            "expected button text in element list: {}",
            state.element_list,
        );
        assert!(
            state.element_list.contains("Home"),
            "expected link text in element list",
        );
        browser.click("#b1").await.expect("click button");
        browser.close().await.expect("close");
    }

    #[tokio::test]
    #[ignore]
    async fn e2e_generic_smoke_captures_visible_content() {
        let browser = Browser::launch().await.expect("launch chrome");
        let result = browser
            .generic_page_smoke(
                "data:text/html;charset=utf-8,%3Ctitle%3ESmoke%3C%2Ftitle%3E%3Cbody%3EReady%3C%2Fbody%3E",
            )
            .await
            .expect("generic smoke");
        assert_eq!(result.title, "Smoke");
        assert!(result.body_visible);
        assert!(result.body_text_present);
        assert!(result.console_errors.is_empty());
        browser.close().await.expect("close");
    }
}
