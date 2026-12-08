import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { DownloadRecord, EngineEvent, EnqueueArgs, UiSettings } from "../types";

const isTauri = (): boolean =>
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

export async function listDownloads(): Promise<DownloadRecord[]> {
  if (!isTauri()) return [];
  return invoke<DownloadRecord[]>("list_downloads");
}

export async function enqueueDownload(args: EnqueueArgs): Promise<string> {
  return invoke<string>("enqueue_download", { args });
}

export async function pauseDownload(id: string): Promise<void> {
  return invoke<void>("pause_download", { id });
}

export async function resumeDownload(id: string): Promise<void> {
  return invoke<void>("resume_download", { id });
}

export async function deleteDownload(id: string): Promise<void> {
  return invoke<void>("delete_download", { id });
}

export async function refreshDownloadUrl(
  id: string,
  newUrl: string
): Promise<DownloadRecord> {
  return invoke<DownloadRecord>("refresh_download_url", { id, newUrl });
}

export async function setSpeedLimit(bytesPerSec: number): Promise<void> {
  if (!isTauri()) return;
  return invoke<void>("set_speed_limit", { bytesPerSec });
}

export async function getIpcToken(): Promise<string> {
  if (!isTauri()) return "dev-preview-token-not-running-in-tauri";
  return invoke<string>("get_ipc_token");
}

export async function regenerateIpcToken(): Promise<string> {
  return invoke<string>("regenerate_ipc_token");
}

export async function listQuarantineFiles(): Promise<string[]> {
  if (!isTauri()) return [];
  return invoke<string[]>("list_quarantine_files");
}

export async function deleteQuarantineFile(filename: string): Promise<void> {
  return invoke<void>("delete_quarantine_file", { filename });
}

export async function getSettings(): Promise<UiSettings> {
  if (!isTauri()) {
    return {
      speed_limit_bps: 0,
      default_connections: 16,
      use_clamav: false,
      opt_in_hash_lookup: false,
    };
  }
  return invoke<UiSettings>("get_settings");
}

export async function updateSettings(next: UiSettings): Promise<UiSettings> {
  if (!isTauri()) return next;
  return invoke<UiSettings>("update_settings", { next });
}

export async function subscribeEngineEvents(
  handler: (ev: EngineEvent) => void,
  onRefresh?: () => void,
  onError?: (msg: string) => void
): Promise<UnlistenFn> {
  if (!isTauri()) return () => {};
  const unlistenEv = await listen<EngineEvent>("kestrel://event", (event) =>
    handler(event.payload)
  );
  const unlistenRefresh = onRefresh
    ? await listen("kestrel://refresh", () => onRefresh())
    : () => {};
  const unlistenErr = onError
    ? await listen<string>("kestrel://error", (event) => onError(event.payload))
    : () => {};
  return () => {
    unlistenEv();
    unlistenRefresh();
    unlistenErr();
  };
}
