(() => {
  const api = globalThis.browser ?? globalThis.chrome;
  const reported = new Set();

  function isHlsUrl(url) {
    if (!url || !url.startsWith("http")) return false;
    const lower = url.toLowerCase();
    return lower.includes(".m3u8") || lower.includes(".m3u");
  }

  function isDirectVideoUrl(url) {
    if (!url || !url.startsWith("http")) return false;
    return /\.(mp4|mkv|webm|m4v)(\?|$|#)/i.test(url.toLowerCase());
  }

  function isLikelyBannerAdVideo(el) {
    const isLoopingMuted = el.loop && el.muted;
    const rect = el.getBoundingClientRect ? el.getBoundingClientRect() : null;
    const smallBanner = rect && (rect.width < 260 || rect.height < 160);
    return Boolean(isLoopingMuted || smallBanner);
  }

  function collectMediaUrls() {
    const found = new Map(); // url -> isHls

    document.querySelectorAll("video").forEach((video) => {
      const ad = isLikelyBannerAdVideo(video);
      const candidates = [
        video.currentSrc,
        video.src,
        video.getAttribute("src"),
        ...Array.from(video.querySelectorAll("source")).map(
          (s) => s.src || s.getAttribute("src")
        ),
      ];
      for (const src of candidates) {
        if (!src) continue;
        if (isHlsUrl(src)) {
          found.set(src, true);
        } else if (!ad && isDirectVideoUrl(src)) {
          found.set(src, false);
        }
      }
    });

    if (typeof performance !== "undefined" && performance.getEntriesByType) {
      for (const entry of performance.getEntriesByType("resource")) {
        if (isHlsUrl(entry.name)) {
          found.set(entry.name, true);
        } else if (isDirectVideoUrl(entry.name) && entry.initiatorType === "video") {
          found.set(entry.name, false);
        }
      }
    }

    return Array.from(found.entries()).map(([url, isHls]) => ({ url, isHls }));
  }

  function reportAll() {
    for (const { url, isHls } of collectMediaUrls()) {
      if (reported.has(url)) continue;
      reported.add(url);
      try {
        api.runtime.sendMessage({
          type: "REPORT_MEDIA",
          payload: {
            url,
            headers: {
              Referer: location.href,
              "User-Agent": navigator.userAgent,
            },
            isHls,
          },
        });
      } catch {
        // Extension context invalidated
      }
    }
  }

  reportAll();
  setInterval(reportAll, 2000);

  api.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
    if (msg.type === "SCAN_PAGE_MEDIA") {
      reportAll();
      sendResponse({ items: collectMediaUrls() });
      return true;
    }
    return false;
  });
})();
