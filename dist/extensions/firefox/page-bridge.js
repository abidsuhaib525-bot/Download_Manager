// Runs in the YouTube page context: trims the player response and hands it
// to the isolated content script over window.postMessage.
(function () {
  "use strict";

  function trimFormat(f) {
    if (!f) return null;
    return {
      itag: f.itag,
      mimeType: f.mimeType,
      width: f.width,
      height: f.height,
      quality: f.quality,
      qualityLabel: f.qualityLabel,
      bitrate: f.bitrate,
      contentLength: f.contentLength,
      audioQuality: f.audioQuality
    };
  }

  function collect() {
    var pr = null;
    try {
      var p = document.querySelector("#movie_player");
      if (p && typeof p.getPlayerResponse === "function") {
        var r = p.getPlayerResponse();
        if (r && r.streamingData) pr = r;
      }
    } catch (e) {}
    if (!pr && window.ytInitialPlayerResponse) pr = window.ytInitialPlayerResponse;
    if (!pr) return null;
    var sd = pr.streamingData || {};
    return {
      playabilityStatus: pr.playabilityStatus
        ? { status: pr.playabilityStatus.status, reason: pr.playabilityStatus.reason }
        : null,
      videoDetails: pr.videoDetails
        ? { videoId: pr.videoDetails.videoId, title: pr.videoDetails.title }
        : null,
      responseContext: {
        visitorData: (pr.responseContext && pr.responseContext.visitorData) || ""
      },
      streamingData: {
        formats: (sd.formats || []).map(trimFormat),
        adaptiveFormats: (sd.adaptiveFormats || []).map(trimFormat)
      }
    };
  }

  function post() {
    try {
      var payload = collect();
      if (payload) {
        window.postMessage({ source: "mydlm-page", type: "PLAYER_RESPONSE", payload: payload }, "*");
      }
    } catch (e) {}
  }

  window.addEventListener("message", function (ev) {
    if (ev.source === window && ev.data && ev.data.source === "mydlm-content" && ev.data.type === "GET_PLAYER_RESPONSE") {
      post();
    }
  });

  post();
})();
