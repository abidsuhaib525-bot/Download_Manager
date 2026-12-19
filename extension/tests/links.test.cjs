"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const path = require("node:path");
const L = require(path.resolve(__dirname, "..", "shared", "links.js"));

test("isDownloadLink accepts media/file urls and rejects non-http or non-media", () => {
  assert.equal(L.isDownloadLink("https://cdn.test/v.mp4"), true);
  assert.equal(L.isDownloadLink("https://cdn.test/v.mp4?token=1#t=2"), true);
  assert.equal(L.isDownloadLink("//cdn.test/a.MKV"), true);
  assert.equal(L.isDownloadLink("/files/song.mp3"), true);
  assert.equal(L.isDownloadLink("https://site.test/page.html"), false);
  assert.equal(L.isDownloadLink("javascript:void(0)"), false);
  assert.equal(L.isDownloadLink("mailto:a@b.test"), false);
  assert.equal(L.isDownloadLink(""), false);
  assert.equal(L.isDownloadLink(null), false);
});

test("youtube url parsing", () => {
  assert.equal(L.extractYouTubeVideoId("https://www.youtube.com/watch?v=dQw4w9WgXcQ"), "dQw4w9WgXcQ");
  assert.equal(L.extractYouTubeVideoId("https://youtu.be/dQw4w9WgXcQ?t=10"), "dQw4w9WgXcQ");
  assert.equal(L.extractYouTubeVideoId("https://www.youtube.com/shorts/abcdefghijk"), "abcdefghijk");
  assert.equal(L.extractYouTubeVideoId("https://www.youtube.com/embed/abcdefghijk"), "abcdefghijk");
  assert.equal(L.extractYouTubeVideoId("https://www.youtube.com/live/abcdefghijk"), "abcdefghijk");
  assert.equal(L.extractYouTubeVideoId("https://www.youtube.com/watch?v=short"), null);
  assert.equal(L.extractYouTubeVideoId("https://example.test/watch?v=dQw4w9WgXcQ"), null);
  assert.equal(L.isYouTubeWatchUrl("https://www.youtube.com/watch?v=dQw4w9WgXcQ"), true);
  assert.equal(L.isYouTubeWatchUrl("https://www.youtube.com/feed/subscriptions"), false);
});

function fakeEl(tagName, attrs) {
  return { tagName, getAttribute: (k) => (k in attrs ? attrs[k] : null) };
}

test("collectMediaLinks dedupes, resolves, skips junk, bounded", () => {
  const nodes = [
    fakeEl("A", { href: "/files/a.mp4" }),
    fakeEl("A", { href: "https://site.test/files/a.mp4" }),
    fakeEl("A", { href: "/about" }),
    fakeEl("A", { href: "javascript:void(0)" }),
    fakeEl("A", { href: "mailto:x@y.test" }),
    fakeEl("VIDEO", { src: "https://cdn.test/stream.webm" }),
    fakeEl("SOURCE", { src: "https://cdn.test/audio.ogg" }),
    fakeEl("SOURCE", { src: "https://cdn.test/player.php" }),
    fakeEl("EMBED", { src: "https://cdn.test/embed.mp4" }),
    fakeEl("A", { href: "//cdn.test/b.zip" })
  ];
  const doc = { querySelectorAll: () => nodes };
  const got = L.collectMediaLinks(doc, "https://site.test/page");
  assert.deepEqual(got, [
    "https://site.test/files/a.mp4",
    "https://cdn.test/stream.webm",
    "https://cdn.test/audio.ogg",
    "https://cdn.test/embed.mp4",
    "https://cdn.test/b.zip"
  ]);

  const many = [];
  for (let i = 0; i < 260; i++) many.push(fakeEl("A", { href: "https://cdn.test/f" + i + ".mp4" }));
  assert.equal(L.collectMediaLinks({ querySelectorAll: () => many }, "https://site.test/").length, 200);
  assert.deepEqual(L.collectMediaLinks(null, "https://site.test/"), []);
});
