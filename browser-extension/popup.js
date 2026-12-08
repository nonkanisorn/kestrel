const api = globalThis.browser ?? globalThis.chrome;
const IPC_BASE = "http://127.0.0.1:17890";

async function checkDaemonHealth() {
  const el = document.getElementById("status");
  try {
    const resp = await fetch(`${IPC_BASE}/v1/health`);
    if (resp.ok) {
      el.textContent = "Connected";
      el.style.color = "#10b981";
      return;
    }
  } catch {
    // Offline
  }
  el.textContent = "Offline";
  el.style.color = "#ef4444";
}

async function loadState() {
  const data = await api.storage.local.get(["kestrelToken", "interceptEnabled"]);
  document.getElementById("token").value = data.kestrelToken || "";
  document.getElementById("intercept").checked = data.interceptEnabled !== false;

  const [tab] = await api.tabs.query({ active: true, currentWindow: true });
  if (!tab?.id) return;

  try {
    await api.tabs.sendMessage(tab.id, { type: "SCAN_PAGE_MEDIA" });
  } catch {
    // Page may not allow content scripts (e.g., about:blank)
  }

  api.runtime.sendMessage({ type: "GET_TAB_STREAMS", tabId: tab.id }, (res) => {
    const container = document.getElementById("streams");
    const streams = res?.streams || [];
    if (streams.length === 0) {
      container.innerHTML = '<div class="muted">No .m3u8 streams detected on this tab.</div>';
      return;
    }
    container.innerHTML = "";
    for (const s of streams) {
      const wrap = document.createElement("div");
      wrap.style.marginBottom = "8px";
      const urlDiv = document.createElement("div");
      urlDiv.className = "stream-url";
      urlDiv.textContent = `${s.isHls ? "[HLS] " : "[MP4] "}${s.url}`;
      const btn = document.createElement("button");
      btn.textContent = "Send to Kestrel";
      btn.onclick = () => {
        api.runtime.sendMessage(
          {
            type: "SEND_TO_KESTREL",
            payload: { url: s.url, headers: s.headers, isHls: Boolean(s.isHls) },
          },
          (result) => {
            btn.textContent = result?.ok ? "Queued!" : "Error";
          }
        );
      };
      wrap.appendChild(urlDiv);
      wrap.appendChild(btn);
      container.appendChild(wrap);
    }
  });
}

document.getElementById("save").addEventListener("click", async () => {
  const token = document.getElementById("token").value.trim();
  const interceptEnabled = document.getElementById("intercept").checked;
  await api.storage.local.set({ kestrelToken: token, interceptEnabled });
  document.getElementById("save").textContent = "Saved";
  setTimeout(() => {
    document.getElementById("save").textContent = "Save";
  }, 1200);
});

void checkDaemonHealth();
void loadState();
