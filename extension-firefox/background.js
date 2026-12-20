// MyDLM extension background: Chrome MV3 service worker + Firefox event page.
"use strict";

if (typeof importScripts === "function" && typeof globalThis.MyDLMLinks === "undefined") {
  importScripts("shared/links.js");
}

var HOST_NAME = "com.mydlm.host";
var TIMEOUT_DEFAULT_MS = 20000;
var TIMEOUT_YOUTUBE_MS = 10 * 60 * 1000;
var MAX_MEDIA_PER_TAB = 60;
var SNIFF_EXT_RE = /\.(mp4|m4v|mkv|webm|mov|mp3|m4a|flac|wav|ogg|oga|opus|aac)([?#]|$)/i;
var BAD_MEDIA_RE = /\.(m3u8|mpd|ts|m4s)([?#]|$)/i;
var MEDIA_TYPES = /^(video|audio)\//i;
var STREAM_TYPES = /^(application\/(vnd\.apple\.mpegurl|x-mpegurl|dash\+xml)|video\/mp2t)$/i;

var nativePort = null;
var queue = Promise.resolve();
var settings = { takeover: true, sniff: true };
var settingsReady = false;
var mediaByTab = {};

function loadSettings() {
  try {
    if (typeof chrome.storage !== "undefined" && chrome.storage.local) {
      chrome.storage.local.get({ takeover: true, sniff: true }, function (v) {
        if (settingsReady) return;
        if (chrome.runtime.lastError || !v) {
          settings.takeover = false;
          settingsReady = true;
          return;
        }
        settings.takeover = v.takeover !== false;
        settings.sniff = v.sniff !== false;
        settingsReady = true;
      });
    } else {
      settingsReady = true;
    }
  } catch (e) {
    settings.takeover = false;
    settingsReady = true;
  }
}
loadSettings();

function saveSettings(next) {
  settings.takeover = next.takeover !== false;
  settings.sniff = next.sniff !== false;
  settingsReady = true;
  try {
    if (typeof chrome.storage !== "undefined" && chrome.storage.local) {
      chrome.storage.local.set({ takeover: settings.takeover, sniff: settings.sniff });
    }
  } catch (e) {}
}

function dropPort() {
  if (nativePort) {
    try { nativePort.disconnect(); } catch (e) {}
    nativePort = null;
  }
}

function connectPort() {
  if (nativePort) return nativePort;
  var port = chrome.runtime.connectNative(HOST_NAME);
  port.onDisconnect.addListener(function () {
    if (nativePort === port) nativePort = null;
    void (chrome.runtime.lastError && chrome.runtime.lastError.message);
  });
  nativePort = port;
  return port;
}

function sendNativeOnce(payload, timeoutMs) {
  return new Promise(function (resolve, reject) {
    var port;
    try {
      port = connectPort();
    } catch (e) {
      reject(new Error("native connect failed: " + e.message));
      return;
    }
    var done = false;
    var timer = setTimeout(function () {
      if (done) return;
      done = true;
      cleanup();
      dropPort();
      reject(new Error("native host timeout"));
    }, timeoutMs);
    function cleanup() {
      clearTimeout(timer);
      try { port.onMessage.removeListener(onMessage); } catch (e) {}
      try { port.onDisconnect.removeListener(onDisconnect); } catch (e) {}
    }
    function onMessage(msg) {
      if (done) return;
      done = true;
      cleanup();
      resolve(msg);
    }
    function onDisconnect() {
      if (done) return;
      done = true;
      cleanup();
      var err = chrome.runtime.lastError && chrome.runtime.lastError.message;
      if (nativePort === port) nativePort = null;
      reject(new Error("native host disconnected" + (err ? ": " + err : "")));
    }
    port.onMessage.addListener(onMessage);
    port.onDisconnect.addListener(onDisconnect);
    try {
      port.postMessage(payload);
    } catch (e) {
      if (!done) {
        done = true;
        cleanup();
        dropPort();
        reject(e);
      }
    }
  });
}

// Serialize requests because the host reads one stdio message at a time.
// Retry only idempotent pings after a disconnect; enqueue replies may be lost
// after the host has already accepted the job.
function sendNative(payload, timeoutMs) {
  var ms = timeoutMs || TIMEOUT_DEFAULT_MS;
  var run = queue.then(function () {
    return sendNativeOnce(payload, ms).catch(function (firstErr) {
      dropPort();
      // Replaying a timed-out enqueue can create a duplicate job if the host
      // accepted it before its response was lost. Only retry idempotent pings.
      if (!payload || payload.action !== "ping") throw firstErr;
      return sendNativeOnce(payload, ms).catch(function () { throw firstErr; });
    });
  });
  queue = run.then(function () {}, function () {});
  return run;
}

function getYouTubeCookies() {
  return new Promise(function (resolve) {
    try {
      chrome.cookies.getAll({ domain: "youtube.com" }, function (list) {
        if (chrome.runtime.lastError || !Array.isArray(list)) {
          resolve("");
          return;
        }
        resolve(list.map(function (c) { return c.name + "=" + c.value; }).join("; "));
      });
    } catch (e) {
      resolve("");
    }
  });
}

function getCookiesForUrl(url) {
  return new Promise(function (resolve) {
    try {
      if (typeof chrome.cookies === "undefined" || !chrome.cookies.getAll) { resolve(""); return; }
      chrome.cookies.getAll({ url: url }, function (list) {
        if (chrome.runtime.lastError || !Array.isArray(list)) { resolve(""); return; }
        resolve(list.map(function (c) { return c.name + "=" + c.value; }).join("; "));
      });
    } catch (e) { resolve(""); }
  });
}

function processRequest(payload) {
  var action = payload && payload.action;
  if (action === "add_youtube") {
    var out = {
      action: "add_youtube",
      pageUrl: payload.pageUrl,
      cookies: payload.cookies || "",
      visitorData: payload.visitorData || "",
      userAgent: payload.userAgent || (typeof navigator !== "undefined" ? navigator.userAgent : "")
    };
    if (payload.itag !== undefined && payload.itag !== null && payload.itag !== "") {
      out.itag = Number(payload.itag);
    }
    if (payload.maxHeight !== undefined && payload.maxHeight !== null && payload.maxHeight !== "") {
      out.maxHeight = Number(payload.maxHeight);
    }
    if (payload.destination) out.destination = payload.destination;
    return getYouTubeCookies().then(function (cookieStr) {
      if (cookieStr) out.cookies = out.cookies ? out.cookies + "; " + cookieStr : cookieStr;
      return sendNative(out, TIMEOUT_YOUTUBE_MS);
    });
  }
  if (action === "add_generic" || action === "ping") {
    return sendNative(payload, TIMEOUT_DEFAULT_MS);
  }
  return Promise.resolve({ ok: false, error: "unsupported action: " + action });
}

function dispatchDownload(url, referer) {
  if (typeof MyDLMLinks !== "undefined" && MyDLMLinks.isYouTubeWatchUrl(url)) {
    return processRequest({
      action: "add_youtube",
      pageUrl: url,
      userAgent: navigator.userAgent
    });
  }
  var payload = { action: "add_generic", url: url };
  if (referer) payload.headers = { Referer: referer };
  return processRequest(payload);
}

// ---------------- page media sniffing (webRequest) ----------------

function mediaLabel(url) {
  try {
    var u = new URL(url);
    var seg = u.pathname.split("/").filter(Boolean).pop() || u.hostname;
    return decodeURIComponent(seg).slice(0, 80);
  } catch (e) {
    return String(url).slice(0, 80);
  }
}

function kindOf(url, mime) {
  var m = MEDIA_TYPES.exec(String(mime || ""));
  if (m) return m[1].toLowerCase();
  var ext = /\.([a-z0-9]+)([?#]|$)/i.exec(String(url || ""));
  if (!ext) return "file";
  var e = ext[1].toLowerCase();
  if (e === "mp3" || e === "m4a" || e === "flac" || e === "wav" || e === "ogg" || e === "oga" || e === "opus" || e === "aac") return "audio";
  return "video";
}

function recordMedia(tabId, url, mime, size) {
  if (!settings.sniff || tabId === undefined || tabId === null || tabId < 0) return;
  if (!/^https?:/i.test(url) || BAD_MEDIA_RE.test(url)) return;
  var list = mediaByTab[tabId] || (mediaByTab[tabId] = []);
  for (var i = 0; i < list.length; i++) {
    if (list[i].url === url) {
      if (mime && !list[i].mime) list[i].mime = mime;
      if (size && !list[i].size) list[i].size = size;
      return;
    }
  }
  if (list.length >= MAX_MEDIA_PER_TAB) list.shift();
  list.push({
    url: url,
    label: mediaLabel(url),
    kind: kindOf(url, mime),
    mime: mime || "",
    size: size || 0,
    time: Date.now()
  });
}

function mediaList(tabId) {
  var list = mediaByTab[tabId] || [];
  return list.slice().sort(function (a, b) { return b.time - a.time; });
}

function setupSniffer() {
  if (typeof chrome.webRequest === "undefined" || !chrome.webRequest.onBeforeRequest) return;
  var filter = { urls: ["http://*/*", "https://*/*"], types: ["media", "xmlhttprequest", "object", "other"] };
  try {
    chrome.webRequest.onBeforeRequest.addListener(function (d) {
      if (d.tabId === undefined || d.tabId < 0) return;
      if (SNIFF_EXT_RE.test(d.url)) recordMedia(d.tabId, d.url, "", 0);
    }, filter);
    chrome.webRequest.onHeadersReceived.addListener(function (d) {
      if (d.tabId === undefined || d.tabId < 0) return;
      if (d.statusCode !== 200 && d.statusCode !== 206) return;
      var ct = "", cl = 0;
      (d.responseHeaders || []).forEach(function (h) {
        var n = String(h.name || "").toLowerCase();
        if (n === "content-type") ct = String(h.value || "").split(";")[0].trim();
        if (n === "content-length") cl = Number(h.value) || 0;
      });
      if (STREAM_TYPES.test(ct)) return;
      if (MEDIA_TYPES.test(ct) || SNIFF_EXT_RE.test(d.url)) recordMedia(d.tabId, d.url, ct, cl);
    }, filter, ["responseHeaders"]);
  } catch (e) {}
  if (chrome.tabs && chrome.tabs.onRemoved) {
    chrome.tabs.onRemoved.addListener(function (tabId) { delete mediaByTab[tabId]; });
  }
  if (chrome.tabs && chrome.tabs.onUpdated) {
    chrome.tabs.onUpdated.addListener(function (tabId, change) {
      if (change && change.url) delete mediaByTab[tabId];
    });
  }
}
setupSniffer();

// ---------------- browser download takeover ----------------

function setBadge(text, color) {
  try {
    if (chrome.action && chrome.action.setBadgeText) {
      chrome.action.setBadgeText({ text: text || "" });
      if (color && chrome.action.setBadgeBackgroundColor) {
        chrome.action.setBadgeBackgroundColor({ color: color });
      }
    }
  } catch (e) {}
}

function isBrowserDownloadCandidate(item) {
  if (!item || !item.url) return false;
  if (!/^https?:/i.test(item.url)) return false;
  if (item.filename && /\.(crdownload|tmp)$/i.test(item.filename)) return false;
  return true;
}

function handleBrowserDownload(item) {
  if (!settingsReady || !settings.takeover || !isBrowserDownloadCandidate(item)) return;
  chrome.downloads.cancel(item.id, function () {
    void chrome.runtime.lastError;
    chrome.downloads.erase({ id: item.id }, function () { void chrome.runtime.lastError; });
  });
  var referer = item.referrer || "";
  var finish;
  if (typeof MyDLMLinks !== "undefined" && MyDLMLinks.isYouTubeWatchUrl(referer)) {
    finish = processRequest({
      action: "add_youtube",
      pageUrl: referer,
      userAgent: navigator.userAgent
    });
  } else {
    finish = getCookiesForUrl(item.url).then(function (cookie) {
      var headers = {};
      if (referer) headers.Referer = referer;
      if (cookie) headers.Cookie = cookie;
      headers["User-Agent"] = navigator.userAgent;
      return processRequest({ action: "add_generic", url: item.url, headers: headers });
    });
  }
  finish.then(function (resp) {
    if (resp && resp.ok) {
      setBadge("", "");
    } else {
      setBadge("!", "#d93025");
    }
  }, function () {
    setBadge("!", "#d93025");
  });
}

function setupDownloadTakeover() {
  if (typeof chrome.downloads === "undefined" || !chrome.downloads.onCreated) return;
  chrome.downloads.onCreated.addListener(function (item) {
    try { handleBrowserDownload(item); } catch (e) {}
  });
}
setupDownloadTakeover();

function setupMenus() {
  try {
    chrome.contextMenus.removeAll(function () {
      void chrome.runtime.lastError;
      chrome.contextMenus.create({
        id: "mydlm-download",
        title: "Download with MyDLM",
        contexts: ["link", "video", "audio", "image", "page"]
      });
      chrome.contextMenus.create({
        id: "mydlm-grab",
        title: "Grab media links on page with MyDLM",
        contexts: ["page"]
      });
      chrome.contextMenus.create({
        id: "mydlm-youtube",
        title: "Download YouTube video with MyDLM",
        contexts: ["page", "link", "video"],
        documentUrlPatterns: ["https://*.youtube.com/*"],
        targetUrlPatterns: [
          "https://*.youtube.com/watch*",
          "https://*.youtube.com/shorts/*",
          "https://*.youtube.com/embed/*",
          "https://*.youtube.com/live/*",
          "https://youtu.be/*"
        ]
      });
    });
  } catch (e) {
    console.warn("MyDLM: menu setup failed", e);
  }
}

if (chrome.runtime.onInstalled) chrome.runtime.onInstalled.addListener(setupMenus);
if (chrome.runtime.onStartup) chrome.runtime.onStartup.addListener(setupMenus);

if (chrome.contextMenus && chrome.contextMenus.onClicked) {
  chrome.contextMenus.onClicked.addListener(function (info, tab) {
    var tabUrl = (tab && tab.url) || info.pageUrl || "";
    if (info.menuItemId === "mydlm-grab") {
      if (!tab || tab.id === undefined) return;
      chrome.tabs.sendMessage(tab.id, { type: "MYDLM_GRAB_LINKS" }, function (resp) {
        void chrome.runtime.lastError;
        var links = (resp && resp.links) || [];
        links.slice(0, 50).reduce(function (chain, url) {
          return chain.then(function () { return dispatchDownload(url, tabUrl); });
        }, Promise.resolve());
      });
      return;
    }
    if (info.menuItemId === "mydlm-youtube") {
      var yt = info.linkUrl && MyDLMLinks.isYouTubeWatchUrl(info.linkUrl)
        ? info.linkUrl
        : (MyDLMLinks.isYouTubeWatchUrl(tabUrl) ? tabUrl : info.linkUrl || tabUrl);
      if (!MyDLMLinks.isYouTubeWatchUrl(yt)) return;
      processRequest({ action: "add_youtube", pageUrl: yt, userAgent: navigator.userAgent });
      return;
    }
    var target = info.srcUrl || info.linkUrl || info.frameUrl || tabUrl;
    if (!target) return;
    dispatchDownload(target, tabUrl);
  });
}

chrome.runtime.onMessage.addListener(function (msg, sender, sendResponse) {
  if (!msg || typeof msg.type !== "string") return;
  if (msg.type === "MYDLM_GET_MEDIA") {
    sendResponse({ ok: true, media: mediaList(msg.tabId), settings: settings });
    return;
  }
  if (msg.type === "MYDLM_SET_SETTINGS") {
    saveSettings(msg.settings || {});
    sendResponse({ ok: true, settings: settings });
    return;
  }
  if (msg.type !== "MYDLM_REQUEST") return;
  processRequest(msg.payload || {}).then(function (resp) {
    sendResponse(resp);
  }, function (err) {
    sendResponse({ ok: false, error: String((err && err.message) || err) });
  });
  return true;
});
