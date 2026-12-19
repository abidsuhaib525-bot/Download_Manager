(function (root) {
  "use strict";

  var MEDIA_EXT = "mp4|m4v|mkv|webm|mov|avi|flv|wmv|mpg|mpeg|ts|m3u8|mp3|m4a|flac|wav|ogg|oga|opus|aac|zip|rar|7z|tar|gz|tgz|iso|img|exe|msi|msix|dmg|apk|pdf";
  var MEDIA_RE = new RegExp("\\.(" + MEDIA_EXT + ")([?#]|$)", "i");
  var BAD_SCHEME_RE = /^\s*(javascript|mailto|tel|data|blob|about):/i;
  var MAX_LINKS = 200;

  function absoluteUrl(href, base) {
    if (!href) return null;
    var s = String(href).trim();
    if (!s || BAD_SCHEME_RE.test(s)) return null;
    try {
      var origin = base || (typeof location !== "undefined" ? location.href : "https://example.invalid/");
      var u = new URL(s, origin);
      if (u.protocol !== "http:" && u.protocol !== "https:") return null;
      return u.href;
    } catch (e) {
      return null;
    }
  }

  function isDownloadLink(href, base) {
    var u = absoluteUrl(href, base);
    if (!u) return false;
    return MEDIA_RE.test(u);
  }

  function extractYouTubeVideoId(url) {
    var u = absoluteUrl(url, "https://www.youtube.com/");
    if (!u) return null;
    var parsed;
    try { parsed = new URL(u); } catch (e) { return null; }
    var host = parsed.hostname.toLowerCase();
    if (host === "youtu.be" || host === "www.youtu.be") {
      var id = parsed.pathname.slice(1).split("/")[0];
      return /^[A-Za-z0-9_-]{11}$/.test(id) ? id : null;
    }
    if (host === "youtube.com" || host.slice(-12) === ".youtube.com") {
      if (parsed.pathname === "/watch") {
        var v = parsed.searchParams.get("v");
        return v && /^[A-Za-z0-9_-]{11}$/.test(v) ? v : null;
      }
      var m = parsed.pathname.match(/^\/(shorts|embed|live|v)\/([A-Za-z0-9_-]{11})/);
      if (m) return m[2];
    }
    return null;
  }

  function isYouTubeWatchUrl(url) {
    return extractYouTubeVideoId(url) !== null;
  }

  function collectMediaLinks(doc, base) {
    var d = doc || (typeof document !== "undefined" ? document : null);
    if (!d || typeof d.querySelectorAll !== "function") return [];
    var b = base || (typeof location !== "undefined" ? location.href : undefined);
    var nodes;
    try {
      nodes = d.querySelectorAll("a[href], video[src], audio[src], source[src], embed[src], object[data]");
    } catch (e) {
      return [];
    }
    var seen = {};
    var out = [];
    for (var i = 0; i < nodes.length && out.length < MAX_LINKS; i++) {
      var el = nodes[i];
      var raw = el.getAttribute
        ? (el.getAttribute("href") || el.getAttribute("src") || el.getAttribute("data"))
        : null;
      if (!raw && el.href) raw = el.href;
      var abs = absoluteUrl(raw, b);
      if (!abs || seen[abs]) continue;
      var tag = String(el.tagName || "").toLowerCase();
      var isMediaTag = tag === "video" || tag === "audio" || tag === "source" || tag === "embed" || tag === "object";
      if (!isMediaTag && !MEDIA_RE.test(abs)) continue;
      if (isMediaTag && /\.(html?|php|aspx?)([?#]|$)/i.test(abs)) continue;
      seen[abs] = true;
      out.push(abs);
    }
    return out;
  }

  var api = {
    MEDIA_EXT: MEDIA_EXT,
    MEDIA_RE: MEDIA_RE,
    absoluteUrl: absoluteUrl,
    isDownloadLink: isDownloadLink,
    isYouTubeWatchUrl: isYouTubeWatchUrl,
    extractYouTubeVideoId: extractYouTubeVideoId,
    collectMediaLinks: collectMediaLinks
  };
  root.MyDLMLinks = api;
  if (typeof module !== "undefined" && module.exports) module.exports = api;
})(typeof globalThis !== "undefined" ? globalThis : this);
