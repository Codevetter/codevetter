// App Health browser logs. Public, origin-pinned key; nothing here is secret.
// Logs form submits, clicks on [data-log] elements, and client errors to the
// Logs tab at health.sassmaker.com. window.appHealthLog(event, options) is
// available for custom events. Source: app-health/examples/dropin-log-client.
(function () {
  var KEY = "ahk_pub_43b8473a6373800b1c7fac50ccac5c3d5ab760ea53b4f80e65dd981871bfae3f", ENV = "production", URL = "https://ingest.sassmaker.com/v1/logs";
  function id() { return crypto.randomUUID(); }
  function send(event, o) {
    o = o || {};
    var props = {}, src = o.props || {};
    for (var k in src) if (src[k] !== undefined) props[k] = typeof src[k] === "string" ? src[k].slice(0, 500) : src[k];
    var body = JSON.stringify({ public_key: KEY, batch_id: id(), schema_version: "v1", environment: ENV,
      logs: [{ log_id: id(), timestamp: Date.now(), event: event, level: o.level || "info", title: o.title, description: o.description, icon: o.icon, props: props }] });
    if (document.visibilityState === "hidden" && navigator.sendBeacon) { navigator.sendBeacon(URL, new Blob([body], { type: "text/plain" })); return; }
    fetch(URL, { method: "POST", headers: { "content-type": "text/plain" }, body: body, keepalive: true }).catch(function () {});
  }
  window.appHealthLog = send;
  document.addEventListener("submit", function (e) {
    var f = e.target; if (!f || f.tagName !== "FORM") return;
    send("form.submitted", { title: f.id || f.getAttribute("name") || f.getAttribute("action") || "form", props: { page: location.pathname } });
  }, true);
  // Keep existing capture attribution, but let page handlers cancel navigation first.
  var handoffs = new WeakMap();
  var activations = new Set([
    "download.intent", "benchmark_opened", "repo_unpack_opened",
    "repo_unpack_scan_guide_opened", "verification_recipe_opened",
    "verification_proof_opened", "verification_install_opened", "verification_pilot_opened"
  ]);
  document.addEventListener("click", function (e) {
    var t = e.target && e.target.closest ? e.target.closest("[data-log]") : null;
    var name = t && t.getAttribute("data-log");
    if (name) {
      send(name, { title: (t.textContent || "").trim().slice(0, 120) || name, props: { page: location.pathname } });
      try {
        var tracker = window.appHealth;
        if (!tracker || typeof tracker.track !== "function") return;
        tracker.track(name);
        if (activations.has(name) && t.tagName === "A" && typeof tracker.flushForNavigation === "function") {
          handoffs.set(e, { link: t, tracker: tracker });
        }
      } catch (_) {}
    }
  }, true);
  window.addEventListener("click", async function (e) {
    var pending = handoffs.get(e);
    if (!pending || !e.cancelable || e.defaultPrevented || e.button !== 0 ||
        e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
    var link = pending.link;
    if (!link.isConnected || !link.matches("a[href]") ||
        link.matches("[download],[target],[ping],[referrerpolicy],[rel~=noreferrer],[attributionsrc]") ||
        document.querySelector("base[target]")) return;
    var url = link.href;
    if (!/^https?:/i.test(url) || url.split("#")[0] === location.href.split("#")[0]) return;

    e.preventDefault();
    var timer;
    try {
      var limit = new Promise(function (resolve) { timer = setTimeout(resolve, 180); });
      var sent = await Promise.race([pending.tracker.flushForNavigation(), limit]);
      // Reuse the same queued batch on explicit refusal, never re-track the click.
      if (sent === false && typeof pending.tracker.flush === "function") {
        await Promise.race([pending.tracker.flush(), limit]);
      }
    } catch (_) {
      // Analytics must never block the link.
    } finally {
      clearTimeout(timer);
      location.assign(url);
    }
  });
  window.addEventListener("error", function (e) {
    send("client.error", { level: "error", title: String(e.message || "error").slice(0, 200), props: { page: location.pathname } });
  });
  window.addEventListener("unhandledrejection", function (e) {
    var r = e.reason && e.reason.message ? e.reason.message : String(e.reason);
    send("client.error", { level: "error", title: r.slice(0, 200), props: { page: location.pathname, kind: "rejection" } });
  });
})();
