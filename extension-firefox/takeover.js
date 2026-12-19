// Generic pages: media-link click takeover + "grab media links" responder.
(function () {
  "use strict";

  function request(payload) {
    return new Promise(function (resolve) {
      try {
        chrome.runtime.sendMessage({ type: "MYDLM_REQUEST", payload: payload }, function (resp) {
          void chrome.runtime.lastError;
          resolve(resp || { ok: false, error: "no response" });
        });
      } catch (e) {
        resolve({ ok: false, error: String(e) });
      }
    });
  }

  function toast(text) {
    try {
      var t = document.createElement("div");
      t.textContent = text;
      t.style.cssText = "position:fixed;right:16px;bottom:16px;z-index:2147483647;background:#1b1b1b;color:#fff;padding:8px 12px;border-radius:6px;font:13px sans-serif;box-shadow:0 2px 10px rgba(0,0,0,.4);max-width:360px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap";
      document.documentElement.appendChild(t);
      setTimeout(function () { t.remove(); }, 3500);
    } catch (e) {}
  }

  try {
    chrome.runtime.onMessage.addListener(function (msg, sender, sendResponse) {
      if (!msg || msg.type !== "MYDLM_GRAB_LINKS") return;
      var links = MyDLMLinks.collectMediaLinks(document, location.href);
      sendResponse({ links: links });
    });
  } catch (e) {}

  if (window.top !== window) return;

  document.addEventListener("click", function (ev) {
    if (ev.defaultPrevented || ev.button !== 0 || ev.ctrlKey || ev.shiftKey || ev.altKey || ev.metaKey) return;
    var el = ev.target;
    while (el && el !== document && !(el.tagName && el.tagName.toLowerCase() === "a")) el = el.parentNode;
    if (!el || el === document || !el.getAttribute) return;
    var href = el.getAttribute("href");
    if (!href) return;
    var abs = MyDLMLinks.absoluteUrl(href, location.href);
    if (!abs || abs === location.href) return;
    var isDownloadAttr = el.hasAttribute && el.hasAttribute("download");
    if (!MyDLMLinks.isDownloadLink(abs) && !isDownloadAttr) return;
    if (MyDLMLinks.isYouTubeWatchUrl(abs)) return;
    ev.preventDefault();
    ev.stopPropagation();
    request({ action: "add_generic", url: abs, headers: { Referer: location.href } }).then(function (resp) {
      var msg = resp && resp.ok
        ? "MyDLM: queued " + (resp.jobId || "")
        : "MyDLM: " + ((resp && resp.error) || "failed");
      toast(msg);
    });
  }, true);
})();
