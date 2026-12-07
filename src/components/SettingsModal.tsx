import { useEffect, useState } from "react";
import { Check, Copy, RefreshCw, ShieldAlert, Trash2, X } from "lucide-react";
import type { UiSettings } from "../types";
import {
  deleteQuarantineFile,
  getIpcToken,
  listQuarantineFiles,
  regenerateIpcToken,
  updateSettings,
} from "../lib/tauri";

interface Props {
  open: boolean;
  settings: UiSettings;
  onClose: () => void;
  onSettingsChange: (next: UiSettings) => void;
}

export function SettingsModal({
  open,
  settings,
  onClose,
  onSettingsChange,
}: Props) {
  const [token, setToken] = useState("");
  const [copied, setCopied] = useState(false);
  const [quarantine, setQuarantine] = useState<string[]>([]);

  useEffect(() => {
    if (!open) return;
    void getIpcToken().then(setToken);
    void listQuarantineFiles().then(setQuarantine);
  }, [open]);

  if (!open) return null;

  const copyToken = async () => {
    await navigator.clipboard.writeText(token);
    setCopied(true);
    setTimeout(() => setCopied(false), 1800);
  };

  const handleRegenerate = async () => {
    const fresh = await regenerateIpcToken();
    setToken(fresh);
  };

  const handleDeleteQuarantined = async (name: string) => {
    await deleteQuarantineFile(name);
    setQuarantine((prev) => prev.filter((item) => item !== name));
  };

  const toggleSetting = async (key: "use_clamav" | "opt_in_hash_lookup") => {
    const next = { ...settings, [key]: !settings[key] };
    const saved = await updateSettings(next);
    onSettingsChange(saved);
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4 backdrop-blur-xs">
      <div className="w-full max-w-xl rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-panel)] p-6 shadow-2xl">
        <div className="mb-5 flex items-center justify-between">
          <h2 className="text-lg font-semibold">Security &amp; Pairing Settings</h2>
          <button
            onClick={onClose}
            className="rounded-lg p-1.5 text-[var(--text-muted)] hover:bg-[var(--bg-elevated)]"
          >
            <X className="h-5 w-5" />
          </button>
        </div>

        <div className="space-y-5">
          <section className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] p-4">
            <h3 className="text-sm font-medium text-amber-400">
              Browser Extension Pairing (256-bit Bearer Token)
            </h3>
            <p className="mt-1 text-xs text-[var(--text-muted)]">
              Paste this secret into the Kestrel Browser Extension to authenticate local
              127.0.0.1 IPC requests.
            </p>
            <div className="mt-3 flex items-center gap-2">
              <code className="tabular-mono flex-1 truncate rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3 py-2 text-xs">
                {token || "Loading..."}
              </code>
              <button
                onClick={() => void copyToken()}
                className="flex items-center gap-1.5 rounded-md bg-amber-500 px-3 py-2 text-xs font-medium text-slate-950 hover:bg-amber-400"
              >
                {copied ? <Check className="h-3.5 w-3.5" /> : <Copy className="h-3.5 w-3.5" />}
                {copied ? "Copied" : "Copy"}
              </button>
              <button
                onClick={() => void handleRegenerate()}
                title="Regenerate Token"
                className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-panel)] p-2 hover:bg-[var(--bg-canvas)]"
              >
                <RefreshCw className="h-3.5 w-3.5" />
              </button>
            </div>
          </section>

          <section className="space-y-3 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] p-4">
            <h3 className="text-sm font-medium">Malware &amp; Privacy Guardrails</h3>
            <label className="flex cursor-pointer items-center justify-between text-sm">
              <div>
                <div className="font-medium">Local ClamAV Scan (via PATH)</div>
                <div className="text-xs text-[var(--text-muted)]">
                  Runs clamdscan / clamscan offline after download completion
                </div>
              </div>
              <input
                type="checkbox"
                checked={settings.use_clamav}
                onChange={() => void toggleSetting("use_clamav")}
                className="h-4 w-4 accent-amber-500"
              />
            </label>

            <label className="flex cursor-pointer items-center justify-between text-sm">
              <div>
                <div className="font-medium">Opt-in SHA-256 Threat Lookup</div>
                <div className="text-xs text-[var(--text-muted)]">
                  Queries threat intel using SHA-256 hash only (never uploads files)
                </div>
              </div>
              <input
                type="checkbox"
                checked={settings.opt_in_hash_lookup}
                onChange={() => void toggleSetting("opt_in_hash_lookup")}
                className="h-4 w-4 accent-amber-500"
              />
            </label>
          </section>

          <section className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] p-4">
            <div className="mb-2 flex items-center gap-2 text-sm font-medium">
              <ShieldAlert className="h-4 w-4 text-rose-400" />
              Quarantine Manager ({quarantine.length})
            </div>
            {quarantine.length === 0 ? (
              <p className="text-xs text-[var(--text-muted)]">
                No quarantined files. Suspicious or disguised executables are isolated here
                with 0000 permissions.
              </p>
            ) : (
              <ul className="max-h-32 space-y-1.5 overflow-y-auto text-xs">
                {quarantine.map((file) => (
                  <li
                    key={file}
                    className="flex items-center justify-between rounded bg-[var(--bg-canvas)] px-2.5 py-1.5"
                  >
                    <span className="tabular-mono truncate">{file}</span>
                    <button
                      onClick={() => void handleDeleteQuarantined(file)}
                      className="text-rose-400 hover:text-rose-300"
                      title="Delete permanently"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </section>
        </div>
      </div>
    </div>
  );
}
