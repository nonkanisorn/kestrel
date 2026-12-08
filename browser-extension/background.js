const api = globalThis.browser ?? globalThis.chrome;
const IPC_BASE = "http://127.0.0.1:17890";
const MIN_INTERCEPT_BYTES = 5 * 1024 * 1024; // 5 MiB

// Track detected .m3u8 streams per tabId: Map<tabId, Array<{ url, headers, ts }>>
const tabStreams = new Map();

async function getConfig() {
  const data = await api.storage.local.get(["kestrelToken", "interceptEnabled"]);
  return {
    token: data.kestrelToken || "",
    interceptEnabled: data.interceptEnabled !== false,
  };
}

async function sendToKestrel({ url, filename, headers = {}, isHls = false }) {
  const { token } = await getConfig();
  if (!token) {
    return { ok: false, error: "Bearer token not configured in Kestrel extension" };
  }

  const resp = await fetch(`${IPC_BASE}/v1/downloads`, {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      Authorization: `Bearer ${token}`,
    },
    body: JSON.stringify({
      url,
      filename: filename || null,
      headers,
      is_hls: isHls,
    }),
  });

  if (!resp.ok) {
    const text = await resp.text();
    return { ok: false, error: `HTTP ${resp.status}: ${text}` };
  }
  return { ok: true };
}

// Right-click context menu ("Download with Kestrel") — primary handoff flow for Safari
if (api.contextMenus) {
  api.runtime.onInstalled.addListener(() => {
    api.contextMenus.create({
      id: "kestrel-download-target",
      title: "Download with Kestrel",
      contexts: ["link", "video", "audio"],
    });
  });

  api.contextMenus.onClicked.addListener(async (info, tab) => {
    if (info.menuItemId !== "kestrel-download-target") return;
    const targetUrl = info.linkUrl || info.srcUrl;
    if (!targetUrl) return;
    const headers = {};
    if (tab?.url) headers.Referer = tab.url;
    try {
      await sendToKestrel({
        url: targetUrl,
        headers,
        isHls: targetUrl.includes(".m3u8"),
      });
    } catch {
      // Daemon offline
    }
  });
}

// Detect .m3u8 requests and capture Referer / User-Agent / Cookie headers
if (api.webRequest?.onBeforeSendHeaders) {
  api.webRequest.onBeforeSendHeaders.addListener(
    (details) => {
      if (!details.url.includes(".m3u8") || details.tabId < 0) return;

      const captured = {};
      for (const h of details.requestHeaders || []) {
        const lower = h.name.toLowerCase();
        if (lower === "referer" || lower === "user-agent" || lower === "cookie") {
          captured[h.name] = h.value || "";
        }
      }

      const existing = tabStreams.get(details.tabId) || [];
      if (!existing.some((item) => item.url === details.url)) {
        existing.unshift({ url: details.url, headers: captured, ts: Date.now() });
        tabStreams.set(details.tabId, existing.slice(0, 15));
      }
    },
    { urls: ["<all_urls>"] },
    ["requestHeaders"]
  );
}

// Intercept large file downloads (Chrome / Brave / Firefox; guarded for Safari)
if (api.downloads?.onCreated) {
  api.downloads.onCreated.addListener(async (item) => {
    const { token, interceptEnabled } = await getConfig();
    if (!token || !interceptEnabled) return;

    const targetUrl = item.finalUrl || item.url;
    if (!targetUrl || (!targetUrl.startsWith("http://") && !targetUrl.startsWith("https://"))) {
      return;
    }

    const largeEnough = typeof item.fileSize === "number" && item.fileSize >= MIN_INTERCEPT_BYTES;
    const archiveOrInstaller = /\.(zip|tar\.gz|tgz|7z|rar|iso|dmg|pkg|deb|AppImage|exe|mp4|mkv)(\?|$)/i.test(
      targetUrl
    );

    if (!largeEnough && !archiveOrInstaller) return;

    const headers = {};
    if (item.referrer) {
      headers.Referer = item.referrer;
    }

    try {
      const res = await sendToKestrel({
        url: targetUrl,
        filename: item.filename ? item.filename.split(/[/\\]/).pop() : undefined,
        headers,
        isHls: false,
      });
      if (res.ok) {
        await api.downloads.cancel(item.id);
      }
    } catch {
      // Keep browser download running if local Kestrel daemon is offline
    }
  });
}

api.tabs.onRemoved.addListener((tabId) => {
  tabStreams.delete(tabId);
});

api.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
  if (msg.type === "GET_TAB_STREAMS") {
    sendResponse({ streams: tabStreams.get(msg.tabId) || [] });
    return true;
  }
  if (msg.type === "SEND_TO_KESTREL") {
    void sendToKestrel(msg.payload).then(sendResponse);
    return true;
  }
  return false;
});
