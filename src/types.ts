export type DownloadStatus =
  | "Queued"
  | "Downloading"
  | "Paused"
  | "NeedsUrlRefresh"
  | "Muxing"
  | "Verifying"
  | "Scanning"
  | "Quarantined"
  | "Completed"
  | "Failed";

export type ScanStatus = "NotScanned" | "Clean" | "Quarantined" | "Skipped";

export interface DownloadRecord {
  id: string;
  url: string;
  final_path: string;
  filename: string;
  category: string;
  total_bytes: number | null;
  downloaded_bytes: number;
  etag: string | null;
  last_modified: string | null;
  expected_checksum: string | null;
  scan_status: ScanStatus;
  status: DownloadStatus;
  error_message: string | null;
  headers: Record<string, string>;
  created_at: number;
  updated_at: number;
}

export interface EngineEvent {
  id: string;
  status: DownloadStatus;
  downloaded_bytes: number;
  total_bytes: number | null;
  speed_bps: number;
}

export interface UiSettings {
  speed_limit_bps: number;
  default_connections: number;
  use_clamav: boolean;
  opt_in_hash_lookup: boolean;
}

export interface EnqueueArgs {
  url: string;
  filename?: string;
  checksum?: string;
  connections?: number;
  headers?: Record<string, string>;
  is_hls?: boolean;
}
