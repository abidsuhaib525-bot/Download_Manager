"use strict";
// Drives extension/background.js with mocked downloads/webRequest/storage APIs
// to prove browser download takeover + page media sniffing.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const EXT = path.resolve(__dirname, "..");

function loadBg(opts, root) {
  opts = opts || {};
  root = root || EXT;
  const ports = [];
  let messageListener = null;
  let onCreated = null;
  let onBefore = null;
  let onHeaders = null;
  const cancelled = [];
  const erased = [];
  const stored = Object.assign({ takeover: true, sniff: true }, opts.settings || {});

  const chrome = {
    runtime: {
      lastError: null,
      connectNative(name) {
        const listeners = { message: [], disconnect: [] };
        const port = {
          name,
          posted: [],
          onMessage: { addListener: (f) => listeners.message.push(f) },
          onDisconnect: { addListener: (f) => listeners.disconnect.push(f) },
          postMessage(m) {
            this.posted.push(m);
            const reply = opts.reply || { ok: true, jobId: "job-1" };
            queueMicrotask(() => port.emit(reply));
          },
          disconnect() {},
          emit(m) { for (const f of [...listeners.message]) f(m); }
        };
        ports.push(port);
        return port;
      },
      onMessage: { addListener: (f) => { messageListener = f; } },
      onInstalled: { addListener: () => {} },
      onStartup: { addListener: () => {} }
    },
    contextMenus: {
      removeAll(cb) { cb(); },
      create() {},
      onClicked: { addListener: () => {} }
    },
    cookies: {
      getAll(filter, cb) {
        if (filter && filter.url) cb([{ name: "SID", value: "s1" }, { name: "csrftoken", value: "c1" }]);
        else cb([]);
      }
    },
    storage: {
      local: {
        get(defaults, cb) {
          const result = () => {
            if (opts.storageError) chrome.runtime.lastError = { message: "storage unavailable" };
            cb(Object.assign({}, defaults, stored));
            chrome.runtime.lastError = null;
          };
          if (opts.delaySettings) setTimeout(result, opts.delaySettings);
          else result();
        },
        set(v) { Object.assign(stored, v); }
      }
    },
    downloads: {
      onCreated: { addListener: (f) => { onCreated = f; } },
      cancel(id, cb) { cancelled.push(id); if (cb) cb(); },
      erase(q, cb) { erased.push(q.id); if (cb) cb(); }
    },
    webRequest: {
      onBeforeRequest: { addListener: (f) => { onBefore = f; } },
      onHeadersReceived: { addListener: (f) => { onHeaders = f; } }
    },
    tabs: {
      onRemoved: { addListener: () => {} },
      onUpdated: { addListener: () => {} },
      sendMessage(tabId, msg, cb) { cb({ links: [] }); }
    },
    action: { setBadgeText() {}, setBadgeBackgroundColor() {} }
  };
  const sandbox = {
    chrome,
    console,
    navigator: { userAgent: "Mozilla/5.0 MyDLMTest" },
    URL,
    Promise,
    setTimeout,
    clearTimeout,
    Date
  };
  sandbox.globalThis = sandbox;
  vm.createContext(sandbox);
  for (const f of ["shared/links.js", "background.js"]) {
    vm.runInContext(fs.readFileSync(path.join(root, f), "utf8"), sandbox, { filename: f });
  }
  return {
    sandbox, ports, cancelled, erased, stored,
    messageListener: () => messageListener,
    onCreated: () => onCreated,
    onBefore: () => onBefore,
    onHeaders: () => onHeaders
  };
}

const settle = () => new Promise((r) => setTimeout(r, 15));

test("browser download is cancelled and handed to host with referer + cookies", async () => {
  const env = loadBg();
  await settle();
  env.onCreated()({
    id: 9,
    url: "https://cdn.test/files/movie.mp4",
    referrer: "https://site.test/watch",
    filename: "C:\\Users\\x\\Downloads\\movie.mp4"
  });
  await settle();
  assert.deepEqual(env.cancelled, [9]);
  assert.deepEqual(env.erased, [9]);
  assert.equal(env.ports.length, 1);
  const sent = env.ports[0].posted[0];
  assert.equal(sent.action, "add_generic");
  assert.equal(sent.url, "https://cdn.test/files/movie.mp4");
  assert.equal(sent.headers.Referer, "https://site.test/watch");
  assert.equal(sent.headers.Cookie, "SID=s1; csrftoken=c1");
  assert.equal(sent.headers["User-Agent"], "Mozilla/5.0 MyDLMTest");
});

test("startup does not take over downloads before saved preferences load", async () => {
  const env = loadBg({ delaySettings: 50, settings: { takeover: false } });
  env.onCreated()({ id: 40, url: "https://cdn.test/movie.mp4", filename: "movie.mp4" });
  assert.deepEqual(env.cancelled, []);
  await new Promise((resolve) => setTimeout(resolve, 70));
  env.onCreated()({ id: 41, url: "https://cdn.test/movie.mp4", filename: "movie.mp4" });
  await settle();
  assert.deepEqual(env.cancelled, []);
});

test("storage errors disable takeover rather than cancel browser downloads", async () => {
  const env = loadBg({ storageError: true, settings: { takeover: true } });
  await settle();
  env.onCreated()({ id: 44, url: "https://cdn.test/movie.mp4", filename: "movie.mp4" });
  await settle();
  assert.deepEqual(env.cancelled, []);
});

test("Firefox startup also waits for persisted takeover preferences", async () => {
  const firefoxRoot = path.resolve(__dirname, "../../extension-firefox");
  const env = loadBg({ delaySettings: 50, settings: { takeover: false } }, firefoxRoot);
  env.onCreated()({ id: 42, url: "https://cdn.test/movie.mp4", filename: "movie.mp4" });
  assert.deepEqual(env.cancelled, []);
  await new Promise((resolve) => setTimeout(resolve, 70));
  env.onCreated()({ id: 43, url: "https://cdn.test/movie.mp4", filename: "movie.mp4" });
  await settle();
  assert.deepEqual(env.cancelled, []);
});

test("youtube referrer routes to add_youtube instead of generic", async () => {
  const env = loadBg();
  await settle();
  env.onCreated()({
    id: 3,
    url: "https://rr1.googlevideo.com/videoplayback?itag=18",
    referrer: "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
    filename: "video.mp4"
  });
  await settle();
  const sent = env.ports[0].posted[0];
  assert.equal(sent.action, "add_youtube");
  assert.equal(sent.pageUrl, "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
});

test("nonzero blob/data downloads are left to the browser", async () => {
  const env = loadBg();
  await settle();
  env.onCreated()({ id: 4, url: "blob:https://site.test/abc", filename: "x.bin" });
  await settle();
  assert.deepEqual(env.cancelled, []);
  assert.equal(env.ports.length, 0);
});

test("takeover can be turned off via message and persists", async () => {
  const env = loadBg();
  await settle();
  await new Promise((resolve) => {
    env.messageListener()({ type: "MYDLM_SET_SETTINGS", settings: { takeover: false } }, {}, resolve);
  });
  assert.equal(env.stored.takeover, false);
  env.onCreated()({ id: 5, url: "https://cdn.test/a.zip", referrer: "https://site.test/", filename: "a.zip" });
  await settle();
  assert.deepEqual(env.cancelled, []);
});

test("media sniffer records media urls and headers, skips hls segments", async () => {
  const env = loadBg();
  await settle();
  env.onBefore()({ tabId: 11, url: "https://cdn.test/clip.mp4?token=1" });
  env.onBefore()({ tabId: 11, url: "https://cdn.test/seg-001.ts" });
  env.onHeaders()({
    tabId: 11,
    url: "https://cdn.test/stream?x=1",
    statusCode: 206,
    responseHeaders: [
      { name: "Content-Type", value: "video/webm; codecs=vp9" },
      { name: "Content-Length", value: "2048" }
    ]
  });
  env.onHeaders()({
    tabId: 11,
    url: "https://cdn.test/live.m3u8",
    statusCode: 200,
    responseHeaders: [{ name: "Content-Type", value: "application/vnd.apple.mpegurl" }]
  });
  let got = null;
  await new Promise((resolve) => {
    env.messageListener()({ type: "MYDLM_GET_MEDIA", tabId: 11 }, {}, (resp) => { got = resp; resolve(); });
  });
  assert.equal(got.ok, true);
  assert.equal(got.media.length, 2);
  const urls = got.media.map((m) => m.url).sort();
  assert.deepEqual([...urls], ["https://cdn.test/clip.mp4?token=1", "https://cdn.test/stream?x=1"]);
  const webm = got.media.find((m) => m.url.includes("/stream"));
  assert.equal(webm.kind, "video");
  assert.equal(webm.size, 2048);
});
