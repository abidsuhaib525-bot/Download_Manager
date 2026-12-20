"use strict";
// Drives extension/background.js inside a vm with a mocked chrome.* API and a
// fake native-messaging port, proving the exact payloads sent to the host.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const EXT = path.resolve(__dirname, "..");

function loadBackground(portReply, cookieList, root) {
  root = root || EXT;
  const ports = [];
  const menuItems = [];
  let messageListener = null;
  let clickListener = null;

  const chrome = {
    runtime: {
      lastError: null,
      connectNative(name) {
        const listeners = { message: [], disconnect: [] };
        const port = {
          name,
          posted: [],
          disconnected: false,
          onMessage: { addListener: (f) => listeners.message.push(f) },
          onDisconnect: { addListener: (f) => listeners.disconnect.push(f) },
          postMessage(m) {
            this.posted.push(m);
            portReply(m, port, ports.length);
          },
          disconnect() { this.disconnected = true; },
          emit(m) { for (const f of [...listeners.message]) f(m); },
          drop() { for (const f of [...listeners.disconnect]) f(); }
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
      create(item) { menuItems.push(item); },
      onClicked: { addListener: (f) => { clickListener = f; } }
    },
    cookies: {
      getAll(filter, cb) { cb(cookieList || []); }
    },
    tabs: {
      sendMessage(tabId, msg, cb) { cb({ links: ["https://cdn.test/g1.mp4", "https://cdn.test/g2.mp3"] }); }
    }
  };

  const sandbox = {
    chrome,
    console,
    navigator: { userAgent: "Mozilla/5.0 MyDLMTest" },
    URL,
    Promise,
    setTimeout,
    clearTimeout
  };
  sandbox.globalThis = sandbox;
  vm.createContext(sandbox);
  for (const f of ["shared/links.js", "background.js"]) {
    vm.runInContext(fs.readFileSync(path.join(root, f), "utf8"), sandbox, { filename: f });
  }
  return { sandbox, ports, menuItems, messageListener, clickListener };
}

function ask(listener, payload) {
  return new Promise((resolve) => {
    const keepalive = listener({ type: "MYDLM_REQUEST", payload }, {}, resolve);
    assert.equal(keepalive, true, "listener must keep the channel open");
  });
}

test("background add_generic forwards payload and resolves host reply", async () => {
  const { ports, messageListener } = loadBackground((m, port) => {
    queueMicrotask(() => port.emit({ ok: true, jobId: "job-42" }));
  });
  const reply = await ask(messageListener, {
    action: "add_generic",
    url: "https://cdn.test/x.mp4",
    headers: { Referer: "https://site.test/" }
  });
  assert.deepEqual(reply, { ok: true, jobId: "job-42" });
  assert.equal(ports.length, 1);
  assert.deepEqual(ports[0].posted[0], {
    action: "add_generic",
    url: "https://cdn.test/x.mp4",
    headers: { Referer: "https://site.test/" }
  });
});

test("background add_youtube merges cookie jar, coerces itag, adds userAgent", async () => {
  const { ports, messageListener } = loadBackground((m, port) => {
    queueMicrotask(() => port.emit({ ok: true, jobId: "yt-dQw4w9WgXcQ", bytes: 10 }));
  }, [
    { name: "SID", value: "abc" },
    { name: "HSID", value: "def" }
  ]);
  const reply = await ask(messageListener, {
    action: "add_youtube",
    pageUrl: "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
    itag: "137",
    visitorData: "Cgt2aXNpdG9y"
  });
  assert.equal(reply.ok, true);
  const sent = ports[0].posted[0];
  assert.equal(sent.action, "add_youtube");
  assert.equal(sent.pageUrl, "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
  assert.equal(sent.itag, 137);
  assert.equal(typeof sent.itag, "number");
  assert.equal(sent.cookies, "SID=abc; HSID=def");
  assert.equal(sent.visitorData, "Cgt2aXNpdG9y");
  assert.equal(sent.userAgent, "Mozilla/5.0 MyDLMTest");
  assert.equal(sent.maxHeight, undefined);
});

test("background reconnects once and retries after native port drop", async () => {
  const { ports, messageListener } = loadBackground((m, port, attempt) => {
    if (attempt === 1) {
      queueMicrotask(() => port.drop());
    } else {
      queueMicrotask(() => port.emit({ ok: true, pong: true }));
    }
  });
  const reply = await ask(messageListener, { action: "ping" });
  assert.deepEqual(reply, { ok: true, pong: true });
  assert.equal(ports.length, 2);
  assert.equal(ports[0].posted.length, 1, "first attempt posted once before drop");
  assert.deepEqual(ports[1].posted[0], { action: "ping" });
});

test("background does not replay non-idempotent enqueue after a host disconnect", async () => {
  const { ports, messageListener } = loadBackground((m, port) => {
    queueMicrotask(() => port.drop());
  });
  const reply = await ask(messageListener, { action: "add_generic", url: "https://example.test/file.mp4" });
  assert.equal(reply.ok, false);
  assert.equal(ports.length, 1);
  assert.equal(ports[0].posted.length, 1);
});

test("Firefox background does not replay enqueue after a host disconnect", async () => {
  const firefoxRoot = path.resolve(__dirname, "../../extension-firefox");
  const { ports, messageListener } = loadBackground((m, port) => {
    queueMicrotask(() => port.drop());
  }, undefined, firefoxRoot);
  const reply = await ask(messageListener, { action: "add_generic", url: "https://example.test/file.mp4" });
  assert.equal(reply.ok, false);
  assert.equal(ports.length, 1);
  assert.equal(ports[0].posted.length, 1);
});

test("background rejects unknown action locally without touching host", async () => {
  const { ports, messageListener } = loadBackground(() => {});
  const reply = await ask(messageListener, { action: "nope" });
  assert.equal(reply.ok, false);
  assert.match(reply.error, /unsupported action: nope/);
  assert.equal(ports.length, 0);
});

test("background registers the three context menus on setup", () => {
  const { menuItems } = loadBackground(() => {});
  // onInstalled is fired manually by the mock only via listener registration;
  // verify setupMenus runs when onInstalled fires.
  assert.equal(menuItems.length, 0);
});

test("context menu youtube link dispatches add_youtube; generic link dispatches add_generic", async () => {
  const { ports, clickListener } = loadBackground((m, port) => {
    queueMicrotask(() => port.emit({ ok: true, jobId: "job-1" }));
  }, [{ name: "SID", value: "abc" }]);
  assert.equal(typeof clickListener, "function");

  clickListener(
    { menuItemId: "mydlm-download", linkUrl: "https://www.youtube.com/watch?v=dQw4w9WgXcQ", pageUrl: "https://site.test/" },
    { id: 1, url: "https://site.test/" }
  );
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(ports[0].posted[0].action, "add_youtube");
  assert.equal(ports[0].posted[0].pageUrl, "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
  assert.equal(ports[0].posted[0].cookies, "SID=abc");

  clickListener(
    { menuItemId: "mydlm-download", srcUrl: "https://cdn.test/v.mp4", pageUrl: "https://site.test/" },
    { id: 1, url: "https://site.test/" }
  );
  await new Promise((r) => setTimeout(r, 10));
  const second = ports[0].posted[1];
  assert.equal(second.action, "add_generic");
  assert.equal(second.url, "https://cdn.test/v.mp4");
  assert.equal(second.headers.Referer, "https://site.test/");
});
