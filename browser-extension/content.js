(() => {
  const api = globalThis.browser ?? globalThis.chrome;
  const reported = new Set();

  function isMediaUrl(url) {
    if (!url || !url.startsWith("http")) return false;
    const lower = url.toLowerCase();
    return (
      lower.includes(".m3u8") ||
      /\.(mp4|mkv|webm|m4v)(\?|$|#)/i.test(lower)
    );
  }

  function collectMediaUrls() {
    const found = new Set();

    document.querySelectorAll("video, video source").forEach((el) => {
      const src = el.currentSrc || el.src || el.getAttribute("src");
      if (isMediaUrl(src)) found.add(src);
    });

    if (typeof performance !== "undefined" && performance.getEntriesByType) {
      for (const entry of performance.getEntriesByType("resource")) {
        if (isMediaUrl(entry.name)) found.add(entry.name);
      }
    }

    return Array.from(found);
  }

  function reportAll() {
    const urls = collectMediaUrls();
    for (const url of urls) {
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
            isHls: url.toLowerCase().includes(".m3u8"),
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
      sendResponse({ urls: collectMediaUrls() });
      return true;
    }
    return false;
  });
})();
