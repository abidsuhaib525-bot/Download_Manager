(function (root) {
  "use strict";

  function containerOf(mimeType) {
    var m = String(mimeType || "");
    if (m.indexOf("video/mp4") === 0 || m.indexOf("audio/mp4") === 0) return "mp4";
    if (m.indexOf("video/webm") === 0 || m.indexOf("audio/webm") === 0) return "webm";
    if (m.indexOf("video/3gpp") === 0) return "3gp";
    return "other";
  }

  function buildQualityOptions(playerResponse) {
    var sd = playerResponse && playerResponse.streamingData;
    if (!sd) return [];
    var seen = {};
    var out = [];

    function add(f, kind) {
      if (!f || f.itag === undefined || f.itag === null) return;
      var itag = Number(f.itag);
      if (!isFinite(itag) || seen[itag]) return;
      var mime = String(f.mimeType || "");
      if (kind === "adaptive" && mime.indexOf("audio/") === 0) return;
      var container = containerOf(mime);
      var height = Number(f.height) || 0;
      var label = f.qualityLabel || (height ? height + "p" : "") || f.quality || ("itag " + itag);
      seen[itag] = true;
      out.push({
        itag: itag,
        kind: kind,
        container: container,
        height: height,
        bitrate: Number(f.bitrate) || 0,
        label: label + " \u00b7 " + container + (kind === "muxed" ? " (single file)" : " (video only)")
      });
    }

    (sd.formats || []).forEach(function (f) { add(f, "muxed"); });
    (sd.adaptiveFormats || []).forEach(function (f) { add(f, "adaptive"); });

    var containerRank = { mp4: 0, webm: 1, "3pg": 2, "3gp": 2, other: 3 };
    out.sort(function (a, b) {
      if (b.height !== a.height) return b.height - a.height;
      if (a.kind !== b.kind) return a.kind === "muxed" ? -1 : 1;
      var ca = containerRank[a.container] === undefined ? 3 : containerRank[a.container];
      var cb = containerRank[b.container] === undefined ? 3 : containerRank[b.container];
      if (ca !== cb) return ca - cb;
      return b.bitrate - a.bitrate;
    });
    return out;
  }

  function pickDefaultItag(options) {
    if (!options || !options.length) return null;
    var topHeight = options[0].height || 0;
    for (var i = 0; i < options.length; i++) {
      var o = options[i];
      if (o.kind === "muxed" && o.height >= topHeight) return o.itag;
    }
    return options[0].itag;
  }

  function visitorDataFrom(playerResponse) {
    var rc = playerResponse && playerResponse.responseContext;
    return (rc && rc.visitorData) || "";
  }

  var api = {
    buildQualityOptions: buildQualityOptions,
    pickDefaultItag: pickDefaultItag,
    visitorDataFrom: visitorDataFrom,
    containerOf: containerOf
  };
  root.MyDLMQuality = api;
  if (typeof module !== "undefined" && module.exports) module.exports = api;
})(typeof globalThis !== "undefined" ? globalThis : this);
