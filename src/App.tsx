import { useEffect, useMemo, useState, type DragEvent } from "react";
import {
  Archive,
  CheckCircle2,
  Cpu,
  Download,
  FileText,
  Film,
  Folder,
  Gauge,
  Moon,
  Music,
  Pause,
  Play,
  Plus,
  RefreshCw,
  Settings,
  ShieldAlert,
  Sun,
  Trash2,
} from "lucide-react";
import type { DownloadRecord, EngineEvent, UiSettings } from "./types";
import {
  deleteDownload,
  enqueueDownload,
  getSettings,
  listDownloads,
  pauseDownload,
  refreshDownloadUrl,
  resumeDownload,
  setSpeedLimit,
  subscribeEngineEvents,
} from "./lib/tauri";
import { SpeedSparkline } from "./components/SpeedSparkline";
import { SettingsModal } from "./components/SettingsModal";

const CATEGORIES = ["All", "Video", "Audio", "Compressed", "Programs", "Documents", "Other"];

function formatBytes(bytes: number | null): string {
  if (bytes === null) return "—";
  if (bytes === 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const idx = Math.min(units.length - 1, Math.floor(Math.log(bytes) / Math.log(1024)));
  return `${(bytes / 1024 ** idx).toFixed(idx === 0 ? 0 : 1)} ${units[idx]}`;
}

export function App() {
  const [downloads, setDownloads] = useState<DownloadRecord[]>([]);
  const [speeds, setSpeeds] = useState<Record<string, number>>({});
  const [speedHistory, setSpeedHistory] = useState<number[]>(new Array(30).fill(0));
  const [category, setCategory] = useState("All");
  const [dark, setDark] = useState(true);
  const [urlInput, setUrlInput] = useState("");
  const [showAddModal, setShowAddModal] = useState(false);
  const [showSettings, setShowSettings] = useState(false);
  const [dragActive, setDragActive] = useState(false);
  const [errorBanner, setErrorBanner] = useState<string | null>(null);
  const [settings, setSettings] = useState<UiSettings>({
    speed_limit_bps: 0,
    default_connections: 16,
    use_clamav: false,
    opt_in_hash_lookup: false,
  });

  useEffect(() => {
    document.documentElement.classList.toggle("dark", dark);
  }, [dark]);

  useEffect(() => {
    void listDownloads().then(setDownloads);
    void getSettings().then(setSettings);

    let unlisten: (() => void) | undefined;
    void subscribeEngineEvents(
      (ev: EngineEvent) => {
        setDownloads((prev) => {
          const exists = prev.some((d) => d.id === ev.id);
          if (!exists) {
            void listDownloads().then(setDownloads);
            return prev;
          }
          return prev.map((d) =>
            d.id === ev.id
              ? {
                  ...d,
                  status: ev.status,
                  downloaded_bytes: ev.downloaded_bytes,
                  total_bytes: ev.total_bytes ?? d.total_bytes,
                }
              : d
          );
        });
        setSpeeds((prev) => ({ ...prev, [ev.id]: ev.speed_bps }));
        setSpeedHistory((prev) => [...prev.slice(1), ev.speed_bps]);
      },
      () => {
        void listDownloads().then(setDownloads);
      },
      (msg) => {
        setErrorBanner(msg);
      }
    ).then((fn) => {
      unlisten = fn;
    });

    return () => {
      unlisten?.();
    };
  }, []);

  const filtered = useMemo(() => {
    if (category === "All") return downloads;
    return downloads.filter((d) => d.category === category);
  }, [downloads, category]);

  const totalSpeed = useMemo(
    () => Object.values(speeds).reduce((acc, v) => acc + v, 0),
    [speeds]
  );

  const handleStartUrl = async (rawUrl: string) => {
    const trimmed = rawUrl.trim();
    if (!trimmed) return;
    await enqueueDownload({ url: trimmed, connections: settings.default_connections });
    setUrlInput("");
    setShowAddModal(false);
    setDownloads(await listDownloads());
  };

  const handleDrop = (e: DragEvent<HTMLDivElement>) => {
    e.preventDefault();
    setDragActive(false);
    const droppedUrl = e.dataTransfer.getData("text/uri-list") || e.dataTransfer.getData("text/plain");
    if (droppedUrl.startsWith("http://") || droppedUrl.startsWith("https://")) {
      void handleStartUrl(droppedUrl);
    }
  };

  const handleLimitChange = async (mbps: number) => {
    const bps = mbps * 1024 * 1024;
    await setSpeedLimit(bps);
    setSettings((prev) => ({ ...prev, speed_limit_bps: bps }));
  };

  const handleRefreshUrl = async (id: string) => {
    const fresh = window.prompt("Enter refreshed URL:");
    if (!fresh) return;
    await refreshDownloadUrl(id, fresh);
    setDownloads(await listDownloads());
  };

  return (
    <div
      onDragOver={(e) => {
        e.preventDefault();
        setDragActive(true);
      }}
      onDragLeave={() => setDragActive(false)}
      onDrop={handleDrop}
      className="flex h-screen overflow-hidden bg-[var(--bg-canvas)] text-[var(--text-primary)]"
    >
      {/* Sidebar */}
      <aside className="flex w-56 flex-col border-r border-[var(--border-subtle)] bg-[var(--bg-panel)] p-4">
        <div className="mb-6 flex items-center gap-2.5">
          <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-amber-500 font-bold text-slate-950">
            K
          </div>
          <div>
            <div className="text-sm font-bold tracking-tight">Kestrel</div>
            <div className="text-[11px] text-[var(--text-muted)]">v0.1.0 • Safe Engine</div>
          </div>
        </div>

        <nav className="flex-1 space-y-1">
          {CATEGORIES.map((cat) => {
            const Icon =
              cat === "Video"
                ? Film
                : cat === "Audio"
                  ? Music
                  : cat === "Compressed"
                    ? Archive
                    : cat === "Programs"
                      ? Cpu
                      : cat === "Documents"
                        ? FileText
                        : Folder;
            const active = category === cat;
            return (
              <button
                key={cat}
                onClick={() => setCategory(cat)}
                className={`flex w-full items-center gap-2.5 rounded-lg px-3 py-2 text-xs font-medium transition ${
                  active
                    ? "bg-amber-500/15 text-amber-400"
                    : "text-[var(--text-muted)] hover:bg-[var(--bg-elevated)] hover:text-[var(--text-primary)]"
                }`}
              >
                <Icon className="h-4 w-4" />
                {cat}
              </button>
            );
          })}
        </nav>

        <button
          onClick={() => setShowSettings(true)}
          className="mt-4 flex items-center gap-2 rounded-lg border border-[var(--border-subtle)] px-3 py-2 text-xs font-medium hover:bg-[var(--bg-elevated)]"
        >
          <Settings className="h-4 w-4" />
          Security &amp; Pairing
        </button>
      </aside>

      {/* Main Content */}
      <main className="flex flex-1 flex-col overflow-hidden">
        <header className="flex items-center justify-between border-b border-[var(--border-subtle)] bg-[var(--bg-panel)] px-6 py-3.5">
          <div className="flex items-center gap-3">
            <button
              onClick={() => setShowAddModal(true)}
              className="flex items-center gap-1.5 rounded-lg bg-amber-500 px-3.5 py-2 text-xs font-semibold text-slate-950 hover:bg-amber-400"
            >
              <Plus className="h-4 w-4" />
              Add URL
            </button>

            <div className="flex items-center gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-3 py-1.5 text-xs">
              <Gauge className="h-3.5 w-3.5 text-sky-400" />
              <select
                value={Math.round(settings.speed_limit_bps / (1024 * 1024))}
                onChange={(e) => void handleLimitChange(Number(e.target.value))}
                className="bg-transparent outline-none"
                aria-label="Global speed limit"
              >
                <option value={0}>Unlimited</option>
                <option value={5}>5 MB/s</option>
                <option value={20}>20 MB/s</option>
                <option value={50}>50 MB/s</option>
              </select>
            </div>
          </div>

          <div className="flex items-center gap-4">
            <div className="flex items-center gap-3">
              <div className="text-right">
                <div className="text-[10px] uppercase tracking-wider text-[var(--text-muted)]">
                  Aggregate Speed
                </div>
                <div className="tabular-mono text-sm font-semibold text-sky-400">
                  {formatBytes(totalSpeed)}/s
                </div>
              </div>
              <SpeedSparkline samples={speedHistory} />
            </div>

            <button
              onClick={() => setDark((d) => !d)}
              className="rounded-lg border border-[var(--border-subtle)] p-2 hover:bg-[var(--bg-elevated)]"
              title="Toggle theme"
            >
              {dark ? <Sun className="h-4 w-4" /> : <Moon className="h-4 w-4" />}
            </button>
          </div>
        </header>

        {/* Queue Table */}
        <div className="relative flex-1 overflow-y-auto p-6">
          {errorBanner && (
            <div className="mb-4 flex items-center justify-between rounded-lg border border-rose-500/40 bg-rose-500/15 px-4 py-2.5 text-xs text-rose-300">
              <span>{errorBanner}</span>
              <button
                onClick={() => setErrorBanner(null)}
                className="ml-4 font-semibold hover:text-white"
              >
                Dismiss
              </button>
            </div>
          )}
          {dragActive && (
            <div className="pointer-events-none absolute inset-4 z-30 flex items-center justify-center rounded-xl border-2 border-dashed border-amber-400 bg-amber-500/10 text-sm font-semibold text-amber-300">
              Drop HTTP/HTTPS or .m3u8 URL here to download
            </div>
          )}

          {filtered.length === 0 ? (
            <div className="flex h-full flex-col items-center justify-center text-center">
              <Download className="mb-3 h-10 w-10 text-[var(--text-muted)]" />
              <p className="text-sm font-medium">No downloads in {category}</p>
              <p className="mt-1 text-xs text-[var(--text-muted)]">
                Click &ldquo;Add URL&rdquo; or drag &amp; drop a link anywhere in this window.
              </p>
            </div>
          ) : (
            <div className="space-y-2.5">
              {filtered.map((item) => {
                const pct =
                  item.total_bytes && item.total_bytes > 0
                    ? Math.min(100, (item.downloaded_bytes / item.total_bytes) * 100)
                    : 0;
                const speed = speeds[item.id] ?? 0;
                return (
                  <div
                    key={item.id}
                    className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-panel)] p-4 transition hover:border-sky-500/40"
                  >
                    <div className="flex items-center justify-between gap-4">
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-2">
                          <span className="truncate text-sm font-semibold">{item.filename}</span>
                          <span className="rounded bg-[var(--bg-elevated)] px-2 py-0.5 text-[10px] font-medium text-[var(--text-muted)]">
                            {item.category}
                          </span>
                          {item.status === "Quarantined" && (
                            <span className="flex items-center gap-1 rounded bg-rose-500/15 px-2 py-0.5 text-[10px] font-semibold text-rose-400">
                              <ShieldAlert className="h-3 w-3" /> Quarantined
                            </span>
                          )}
                          {item.status === "Completed" && (
                            <span className="flex items-center gap-1 rounded bg-emerald-500/15 px-2 py-0.5 text-[10px] font-semibold text-emerald-400">
                              <CheckCircle2 className="h-3 w-3" /> Clean
                            </span>
                          )}
                        </div>
                        <div className="tabular-mono mt-1 flex items-center gap-3 text-xs text-[var(--text-muted)]">
                          <span>
                            {formatBytes(item.downloaded_bytes)} / {formatBytes(item.total_bytes)}
                          </span>
                          <span>{pct.toFixed(1)}%</span>
                          {item.status === "Downloading" && (
                            <span className="text-sky-400">{formatBytes(speed)}/s</span>
                          )}
                          <span>{item.status}</span>
                        </div>
                      </div>

                      <div className="flex items-center gap-2">
                        {item.status === "Downloading" && (
                          <button
                            onClick={() => void pauseDownload(item.id)}
                            className="rounded-lg border border-[var(--border-subtle)] p-2 hover:bg-[var(--bg-elevated)]"
                            title="Pause"
                          >
                            <Pause className="h-4 w-4" />
                          </button>
                        )}
                        {(item.status === "Paused" || item.status === "Failed") && (
                          <button
                            onClick={() => void resumeDownload(item.id)}
                            className="rounded-lg border border-[var(--border-subtle)] p-2 hover:bg-[var(--bg-elevated)]"
                            title="Resume"
                          >
                            <Play className="h-4 w-4" />
                          </button>
                        )}
                        {item.status === "NeedsUrlRefresh" && (
                          <button
                            onClick={() => void handleRefreshUrl(item.id)}
                            className="flex items-center gap-1 rounded-lg bg-amber-500/20 px-2.5 py-1.5 text-xs font-medium text-amber-400"
                          >
                            <RefreshCw className="h-3.5 w-3.5" /> Refresh URL
                          </button>
                        )}
                        <button
                          onClick={() => void deleteDownload(item.id).then(() => listDownloads().then(setDownloads))}
                          className="rounded-lg border border-[var(--border-subtle)] p-2 text-rose-400 hover:bg-rose-500/15"
                          title="Cancel & Delete"
                        >
                          <Trash2 className="h-4 w-4" />
                        </button>
                      </div>
                    </div>

                    <div className="mt-3 h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-elevated)]">
                      <div
                        className={`h-full transition-all duration-150 ${
                          item.status === "Completed"
                            ? "bg-emerald-500"
                            : item.status === "Quarantined" || item.status === "Failed"
                              ? "bg-rose-500"
                              : "bg-sky-400"
                        }`}
                        style={{ width: `${pct}%` }}
                      />
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </main>

      {/* Add URL Modal */}
      {showAddModal && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4 backdrop-blur-xs">
          <div className="w-full max-w-md rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-panel)] p-6 shadow-2xl">
            <h2 className="text-base font-semibold">New Download</h2>
            <p className="mt-1 text-xs text-[var(--text-muted)]">
              Enter an HTTP/HTTPS file URL or `.m3u8` HLS stream URL.
            </p>
            <input
              type="url"
              value={urlInput}
              onChange={(e) => setUrlInput(e.target.value)}
              placeholder="https://example.com/archive.tar.gz"
              className="mt-4 w-full rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3 py-2 text-sm outline-none focus:border-amber-500"
              autoFocus
            />
            <div className="mt-4 flex justify-end gap-2">
              <button
                onClick={() => setShowAddModal(false)}
                className="rounded-lg border border-[var(--border-subtle)] px-3.5 py-2 text-xs font-medium hover:bg-[var(--bg-elevated)]"
              >
                Cancel
              </button>
              <button
                onClick={() => void handleStartUrl(urlInput)}
                className="rounded-lg bg-amber-500 px-4 py-2 text-xs font-semibold text-slate-950 hover:bg-amber-400"
              >
                Start Download
              </button>
            </div>
          </div>
        </div>
      )}

      <SettingsModal
        open={showSettings}
        settings={settings}
        onClose={() => setShowSettings(false)}
        onSettingsChange={setSettings}
      />
    </div>
  );
}
export default App;
