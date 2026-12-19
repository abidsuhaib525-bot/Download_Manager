// YouTube page: "MyDLM" download button + quality dropdown in the player.
(function () {
  "use strict";
  if (location.hostname.indexOf("youtube.com") === -1) return;

  var playerResponse = null;
  var panel = null;
  var busy = false;

  function request(payload) {
    return new Promise(function (resolve) {
      try {
        chrome.runtime.sendMessage({ type: "MYDLM_REQUEST", payload: payload }, function (resp) {
          var err = chrome.runtime.lastError;
          if (err) { resolve({ ok: false, error: err.message }); return; }
          resolve(resp || { ok: false, error: "no response" });
        });
      } catch (e) {
        resolve({ ok: false, error: String(e) });
      }
    });
  }

  function injectBridge() {
    try {
      var s = document.createElement("script");
      s.src = chrome.runtime.getURL("page-bridge.js");
      s.onload = function () { s.remove(); };
      (document.head || document.documentElement).appendChild(s);
    } catch (e) {}
  }

  function postToBridge() {
    try { window.postMessage({ source: "mydlm-content", type: "GET_PLAYER_RESPONSE" }, "*"); } catch (e) {}
  }

  window.addEventListener("message", function (ev) {
    if (ev.source !== window || !ev.data || ev.data.source !== "mydlm-page") return;
    if (ev.data.type === "PLAYER_RESPONSE") {
      playerResponse = ev.data.payload || null;
      render();
    }
  });

  function buildPanel(hostPlayer) {
    var p = document.createElement("div");
    p.id = "mydlm-yt-panel";
    p.style.cssText = "position:absolute;top:8px;right:8px;z-index:2147483646;display:flex;gap:6px;align-items:center;background:rgba(20,20,20,.85);padding:4px 6px;border-radius:6px;font:12px sans-serif;color:#fff";
    var btn = document.createElement("button");
    btn.type = "button";
    btn.id = "mydlm-yt-download";
    btn.textContent = "MyDLM";
    btn.style.cssText = "cursor:pointer;background:#e8452c;color:#fff;border:0;border-radius:4px;padding:4px 8px;font:bold 12px sans-serif";
    var sel = document.createElement("select");
    sel.id = "mydlm-yt-quality";
    sel.style.cssText = "max-width:190px;font:12px sans-serif;background:#111;color:#fff;border:1px solid #444;border-radius:4px;padding:3px";
    var status = document.createElement("span");
    status.id = "mydlm-yt-status";
    status.style.cssText = "max-width:220px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;color:#ddd";
    p.appendChild(btn);
    p.appendChild(sel);
    p.appendChild(status);
    btn.addEventListener("click", onDownload);
    hostPlayer.appendChild(p);
    return p;
  }

  function render() {
    var hostPlayer = document.querySelector("#movie_player");
    if (!hostPlayer) return;
    if (!panel || !document.body.contains(panel)) {
      panel = buildPanel(hostPlayer);
    }
    var sel = panel.querySelector("#mydlm-yt-quality");
    var prev = sel.value;
    while (sel.firstChild) sel.removeChild(sel.firstChild);
    var quality = playerResponse ? MyDLMQuality.buildQualityOptions(playerResponse) : [];
    if (!quality.length) {
      var o = document.createElement("option");
      o.value = "";
      o.textContent = "Best available";
      sel.appendChild(o);
      sel.disabled = true;
    } else {
      sel.disabled = false;
      quality.forEach(function (q) {
        var opt = document.createElement("option");
        opt.value = String(q.itag);
        opt.textContent = q.label;
        sel.appendChild(opt);
      });
      var hasPrev = quality.some(function (q) { return String(q.itag) === prev; });
      sel.value = hasPrev ? prev : String(MyDLMQuality.pickDefaultItag(quality));
    }
  }

  function onDownload() {
    if (busy || !panel) return;
    var sel = panel.querySelector("#mydlm-yt-quality");
    var status = panel.querySelector("#mydlm-yt-status");
    var payload = {
      action: "add_youtube",
      pageUrl: location.href,
      userAgent: navigator.userAgent,
      visitorData: MyDLMQuality.visitorDataFrom(playerResponse || {})
    };
    if (sel && !sel.disabled && sel.value) payload.itag = Number(sel.value);
    busy = true;
    status.textContent = "sending...";
    request(payload).then(function (resp) {
      busy = false;
      if (resp && resp.ok) {
        status.textContent = "done: " + (resp.file || resp.jobId || "queued");
        status.title = status.textContent;
      } else {
        status.textContent = "error: " + ((resp && resp.error) || "unknown");
        status.title = status.textContent;
      }
    });
  }

  // YouTube is a SPA: reset and re-detect when the URL changes.
  var lastHref = location.href;
  setInterval(function () {
    if (location.href !== lastHref) {
      lastHref = location.href;
      playerResponse = null;
      if (panel) { panel.remove(); panel = null; }
      setTimeout(function () { postToBridge(); render(); }, 600);
    }
    if (location.href !== lastHref === false && !panel) render();
  }, 1000);

  injectBridge();
  setTimeout(postToBridge, 400);
  setTimeout(postToBridge, 1800);
  setTimeout(render, 800);
})();
