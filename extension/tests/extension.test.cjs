"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const crypto = require("node:crypto");
const { execFileSync } = require("node:child_process");

const EXT = path.resolve(__dirname, "..");
const FF = path.resolve(EXT, "..", "extension-firefox");

function readJson(p) {
  return JSON.parse(fs.readFileSync(p, "utf8"));
}

function exists(p) {
  return fs.existsSync(path.join(EXT, p));
}

const quality = require(path.join(EXT, "shared", "quality.js"));
const links = require(path.join(EXT, "shared", "links.js"));

test("chrome manifest is MV3 and referenced files exist", () => {
  const m = readJson(path.join(EXT, "manifest.json"));
  assert.equal(m.manifest_version, 3);
  assert.equal(m.background.service_worker, "background.js");
  assert.ok(exists(m.background.service_worker));
  for (const p of ["nativeMessaging", "contextMenus", "cookies", "activeTab", "downloads", "webRequest", "tabs"]) {
    assert.ok(m.permissions.includes(p), "missing permission " + p);
  }
  assert.ok(m.host_permissions.includes("<all_urls>"));
  assert.equal(m.action.default_popup, "popup.html");
  assert.ok(exists("popup.html") && exists("popup.js") && exists("popup.css"));
  assert.ok(m.content_scripts.length >= 2);
  for (const cs of m.content_scripts) {
    for (const js of cs.js) assert.ok(exists(js), "missing content script " + js);
  }
  for (const war of m.web_accessible_resources) {
    for (const r of war.resources) assert.ok(exists(r), "missing web_accessible_resource " + r);
  }
  assert.deepEqual(m.web_accessible_resources[0].resources, ["page-bridge.js"]);
});

test("chrome manifest key pins the extension id", () => {
  const m = readJson(path.join(EXT, "manifest.json"));
  const der = Buffer.from(m.key, "base64");
  const hex = crypto.createHash("sha256").update(der).digest("hex").slice(0, 32);
  const id = Array.from(hex).map((ch) => String.fromCharCode(97 + parseInt(ch, 16))).join("");
  assert.equal(id, "cjjannbfiofdmndmniobmiljcjdocbel");
});

test("firefox manifest is MV2 webextension with gecko id and files exist", () => {
  const m = readJson(path.join(FF, "manifest.json"));
  assert.equal(m.manifest_version, 2);
  assert.equal(m.browser_specific_settings.gecko.id, "mydlm@mydlm.local");
  assert.deepEqual(m.background.scripts.slice(-1), ["background.js"]);
  for (const p of ["nativeMessaging", "contextMenus", "cookies"]) {
    assert.ok(m.permissions.includes(p), "missing permission " + p);
  }
  for (const cs of m.content_scripts) {
    for (const js of cs.js) assert.ok(fs.existsSync(path.join(FF, js)), "missing ff script " + js);
  }
  for (const f of ["background.js", "content.js", "takeover.js", "page-bridge.js", "shared/quality.js", "shared/links.js"]) {
    assert.ok(fs.existsSync(path.join(FF, f)), "missing ff file " + f);
  }
});

test("shared + logic scripts identical between chrome and firefox builds", () => {
  for (const f of ["background.js", "content.js", "takeover.js", "page-bridge.js", "shared/quality.js", "shared/links.js"]) {
    const a = fs.readFileSync(path.join(EXT, f), "utf8");
    const b = fs.readFileSync(path.join(FF, f), "utf8");
    assert.equal(a, b, f + " drifted between extension/ and extension-firefox/");
  }
  for (const f of ["tests/links.test.cjs", "tests/quality.test.cjs"]) {
    void f;
  }
});

test("all extension javascript passes node --check", () => {
  const files = [];
  for (const dir of [EXT, FF]) {
    for (const sub of ["", "shared"]) {
      const d = path.join(dir, sub);
      if (!fs.existsSync(d)) continue;
      for (const name of fs.readdirSync(d)) {
        if (name.endsWith(".js")) files.push(path.join(d, name));
      }
    }
  }
  assert.ok(files.length >= 10);
  for (const f of files) {
    execFileSync(process.execPath, ["--check", f], { stdio: "pipe" });
  }
});
