export type Theme = 'light' | 'dark' | 'system';

export interface AppConfig {
  port: number;
  exclude_patterns: string[];
  last_src: string | null;
  last_dst: string | null;
  theme: Theme;
  /** Scroll the tree panels to the directory being synced during a run. */
  follow_active: boolean;
  /** Folder levels the tree shows after a preview; deeper ones start collapsed. 0 shows all. */
  tree_levels: number;
}

// The user-editable part of AppConfig. last_src/last_dst are recorded by the
// server on every preview and are not accepted here: sending the whole config
// back used to regress them to whatever the page loaded with.
export interface ConfigPatch {
  port?: number;
  exclude_patterns?: string[];
  theme?: Theme;
  follow_active?: boolean;
  tree_levels?: number;
}

export type SyncStatus =
  | 'idle'
  | 'previewing'
  | 'running'
  | 'paused'
  | 'done'
  | 'cancelled';

export type Badge = '+' | '–' | '→' | '↻' | '⇢' | '~';

export type LogLevel = 'info' | 'warning' | 'error';

export interface LogEntry {
  level: LogLevel;
  message: string;
  run: number;
}

export interface OpEntry {
  kind: 'copy' | 'overwrite' | 'move' | 'delete' | 'dir-rename' | 'case-rename' | 'symlink' | 'touch';
  rel_path: string;
  size: number;
  badge: Badge;
  hash?: string;
  from_path?: string;
}

export interface PlanSummary {
  copy_count: number;
  move_count: number;
  delete_count: number;
  overwrite_count: number;
  identical_count: number;
  symlink_count: number;
  total_bytes: number;
  total_ops: number;
  ops: OpEntry[];
  /** SRC was empty while DST was not: running deletes everything in DST. */
  src_empty: boolean;
}

export interface ProgressSnapshot {
  done_bytes: number;
  total_bytes: number;
  current_file: string | null;
  current_file_done: number;
  current_file_size: number;
  current_file_pct: number;
  current_dir: string | null;
  speed_mbps: number;
  elapsed_secs: number;
  eta_secs: number | null;
  ops_done: number;
  ops_total: number;
  status: SyncStatus;
}

export interface BrowseEntry {
  name: string;
  path: string;
  is_dir: boolean;
}

// WebSocket events from server
export type ScanProgressPhase =
  | 'walking_src'
  | 'walking_dst'
  | 'hashing'
  | 'planning';

export type WsEvent =
  | ({ type: 'progress_update' } & ProgressSnapshot)
  | { type: 'status_changed'; status: SyncStatus }
  // A failed op. `path` is DST-relative with forward slashes: the same shape
  // as OpEntry.rel_path and the ops_completed paths, so it keys a row directly.
  | { type: 'error_occurred'; path: string; message: string }
  // The preview itself failed (bad path, walk error): no plan follows.
  | { type: 'preview_failed'; message: string }
  | { type: 'ops_completed'; rel_paths: string[] }
  | { type: 'scan_update'; side: 'src' | 'dst'; file_count: number }
  | { type: 'scan_progress'; phase: ScanProgressPhase; path: string | null }
  | { type: 'drive_mode'; hdd: boolean }
  | ({ type: 'plan_ready' } & PlanSummary)
  | { type: 'shutdown' }
  | ({ type: 'log_entry' } & LogEntry);
