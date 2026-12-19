// MyDLM toolbar popup: native host status, takeover toggle, grabbed media list.
(function () {
  "use strict";

  var takeEl = document.getElementById("takeover");
  var hostEl = document.getElementById("host");
  var listEl = document.getElementById("list");
  var emptyEl = document.getElementById("empty");
  var countEl = document.getElementById("count");
  var noteEl = document.getElementById("note");
  var grabEl = document.getElementById("grab");

  var tabId = null;
  var pageUrl = "";
  var media = [];

  function fmtSize(n) {
    if (!n) return "";
    var units = ["B", "KB", "MB", "GB"];
    var i = 0, v = n;
    while (v >= 1024 && i < units.length - 1) { v /= 1024; i++; }
    return (i === 0 ? v : v.toFixed(1)) + " " + units[i];
  }

  function setNote(text, cls) {
    noteEl.textContent = text || "";
    noteEl.className = "note" + (cls ? " " + cls : "");
  }

  function send(payload) {
    return new Promise(function (resolve) {
      try {
        chrome.runtime.sendMessage({ type: "MYDLM_REQUEST", payload: payload }, function (resp) {
          if (chrome.runtime.lastError) {
            resolve({ ok: false, error: chrome.runtime.lastError.message });
            return;
          }
          resolve(resp || { ok: false, error: "no response" });
        });
      } catch (e) {
        resolve({ ok: false, error: String(e) });
      }
    });
  }

  function pingHost() {
    hostEl.className = "pill checking";
    hostEl.textContent = "checking";
    send({ action: "ping" }).then(function (resp) {
      if (resp && resp.ok && resp.pong) {
        hostEl.className = "pill ok";
        hostEl.textContent = "connected";
      } else {
        hostEl.className = "pill bad";
        hostEl.textContent = "host offline";
        setNote((resp && resp.error) || "Native host did not answer", "bad");
      }
    });
  }

  function render() {
    countEl.textContent = media.length + (media.length === 1 ? " media found" : " media found");
    emptyEl.style.display = media.length ? "none" : "block";
    Array.prototype.slice.call(listEl.querySelectorAll(".item")).forEach(function (n) { n.remove(); });
    media.forEach(function (m) {
      var row = document.createElement("div");
      row.className = "item";
      var kind = document.createElement("span");
      kind.className = "kind" + (m.kind === "audio" ? " audio" : "");
      kind.textContent = m.kind || "file";
      var meta = document.createElement("div");
      meta.className = "meta";
      var name = document.createElement("div");
      name.className = "name";
      name.textContent = m.label || m.url;
      name.title = m.url;
      var size = document.createElement("div");
      size.className = "size";
      size.textContent = [fmtSize(m.size), m.mime].filter(Boolean).join(" \u00b7 ");
      meta.appendChild(name);
      meta.appendChild(size);
      var btn = document.createElement("button");
      btn.className = "dl";
      btn.type = "button";
      btn.textContent = "Download";
      btn.addEventListener("click", function () {
        btn.disabled = true;
        btn.textContent = "Sending";
        send({
          action: "add_generic",
          url: m.url,
          headers: { Referer: pageUrl, "User-Agent": navigator.userAgent }
        }).then(function (resp) {
          if (resp && resp.ok) {
            btn.textContent = "Queued";
            setNote("Queued: " + (m.label || m.url), "ok");
          } else {
            btn.disabled = false;
            btn.textContent = "Download";
            setNote("Failed: " + ((resp && resp.error) || "unknown"), "bad");
          }
        });
      });
      row.appendChild(kind);
      row.appendChild(meta);
      row.appendChild(btn);
      listEl.appendChild(row);
    });
  }

  function refreshMedia() {
    if (tabId === null) return;
    chrome.runtime.sendMessage({ type: "MYDLM_GET_MEDIA", tabId: tabId }, function (resp) {
      if (chrome.runtime.lastError || !resp) return;
      if (resp.settings) takeEl.checked = resp.settings.takeover !== false;
      media = resp.media || [];
      render();
    });
  }

  takeEl.addEventListener("change", function () {
    chrome.runtime.sendMessage({
      type: "MYDLM_SET_SETTINGS",
      settings: { takeover: takeEl.checked }
    }, function (resp) {
      if (resp && resp.ok) setNote(takeEl.checked ? "Download takeover on" : "Download takeover off", "ok");
    });
  });

  grabEl.addEventListener("click", function () {
    if (tabId === null) return;
    setNote("Scanning page...", "");
    chrome.tabs.sendMessage(tabId, { type: "MYDLM_GRAB_LINKS" }, function (resp) {
      if (chrome.runtime.lastError || !resp || !resp.links || !resp.links.length) {
        setNote("No page links found", "");
        return;
      }
      var links = resp.links.slice(0, 50);
      links.reduce(function (chain, url) {
        return chain.then(function () {
          return send({ action: "add_generic", url: url, headers: { Referer: pageUrl } });
        });
      }, Promise.resolve()).then(function () {
        setNote("Queued " + links.length + " link(s)", "ok");
      });
    });
  });

  chrome.tabs.query({ active: true, currentWindow: true }, function (tabs) {
    var tab = tabs && tabs[0];
    if (tab) {
      tabId = tab.id;
      pageUrl = tab.url || "";
    }
    pingHost();
    refreshMedia();
  });
})();
