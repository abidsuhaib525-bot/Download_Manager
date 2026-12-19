"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const path = require("node:path");
const q = require(path.resolve(__dirname, "..", "shared", "quality.js"));

const FIXTURE = {
  responseContext: { visitorData: "Cgt2aXNpdG9yLWRhdGE%3D" },
  streamingData: {
    formats: [
      { itag: 18, mimeType: "video/mp4; codecs=\"avc1.42001E, mp4a.40.2\"", height: 360, qualityLabel: "360p", bitrate: 600000 },
      { itag: 22, mimeType: "video/mp4; codecs=\"avc1.64001F, mp4a.40.2\"", height: 720, qualityLabel: "720p", bitrate: 2100000 }
    ],
    adaptiveFormats: [
      { itag: 140, mimeType: "audio/mp4; codecs=\"mp4a.40.2\"", bitrate: 130000, audioQuality: "AUDIO_QUALITY_MEDIUM" },
      { itag: 137, mimeType: "video/mp4; codecs=\"avc1.640028\"", height: 1080, qualityLabel: "1080p", bitrate: 4500000 },
      { itag: 248, mimeType: "video/webm; codecs=\"vp9\"", height: 1080, qualityLabel: "1080p", bitrate: 3800000 },
      { itag: 136, mimeType: "video/mp4; codecs=\"avc1.4d401f\"", height: 720, qualityLabel: "720p", bitrate: 2000000 },
      { itag: 251, mimeType: "audio/webm; codecs=\"opus\"", bitrate: 160000, audioQuality: "AUDIO_QUALITY_MEDIUM" },
      { itag: 137, mimeType: "video/mp4; codecs=\"avc1.640028\"", height: 1080, qualityLabel: "1080p-double" }
    ]
  }
};

test("quality options: drops audio, dedupes itag, sorts by height then mp4 then muxed", () => {
  const opts = q.buildQualityOptions(FIXTURE);
  assert.deepEqual(opts.map((o) => o.itag), [137, 248, 22, 136, 18]);
  assert.equal(opts[0].label, "1080p \u00b7 mp4 (video only)");
  assert.equal(opts[1].label, "1080p \u00b7 webm (video only)");
  assert.equal(opts[2].label, "720p \u00b7 mp4 (single file)");
  assert.equal(opts[2].kind, "muxed");
  assert.ok(!opts.some((o) => o.itag === 140 || o.itag === 251));
  assert.equal(q.buildQualityOptions({}).length, 0);
  assert.equal(q.buildQualityOptions(null).length, 0);
});

test("pickDefaultItag prefers highest muxed, else top video", () => {
  const opts = q.buildQualityOptions(FIXTURE);
  assert.equal(q.pickDefaultItag(opts), 137);

  const sameHeight = q.buildQualityOptions({
    streamingData: {
      formats: [{ itag: 18, mimeType: "video/mp4", height: 360, qualityLabel: "360p" }],
      adaptiveFormats: [{ itag: 134, mimeType: "video/mp4", height: 360, qualityLabel: "360p" }]
    }
  });
  assert.equal(sameHeight[0].itag, 18);
  assert.equal(q.pickDefaultItag(sameHeight), 18);
  assert.equal(q.pickDefaultItag([]), null);
});

test("visitorDataFrom reads responseContext", () => {
  assert.equal(q.visitorDataFrom(FIXTURE), "Cgt2aXNpdG9yLWRhdGE%3D");
  assert.equal(q.visitorDataFrom({}), "");
});
