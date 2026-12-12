use crate::config::AppConfig;
use crate::gui::state::AppState;
use crate::progress::LogLevel;
use crate::sync::SyncEngine;
use crate::sync::planner::SyncPlan;
use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

// ---------- Config ----------

pub async fn get_config(State(state): State<Arc<AppState>>) -> Json<AppConfig> {
    Json(state.config.read().unwrap().clone())
}

/// The user-editable subset of `AppConfig`. `last_src`/`last_dst` are owned
/// by the server (`post_preview` records them) and are deliberately absent:
/// a whole-config PUT built from the client's mount-time snapshot used to
/// regress them after any theme toggle or exclusion prompt.
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ConfigPatch {
    pub port: Option<u16>,
    pub exclude_patterns: Option<Vec<String>>,
    pub theme: Option<crate::config::Theme>,
    pub follow_active: Option<bool>,
    pub tree_levels: Option<u8>,
}

pub async fn put_config(
    State(state): State<Arc<AppState>>,
    Json(patch): Json<ConfigPatch>,
) -> Result<Json<AppConfig>, (StatusCode, String)> {
    if let Some(port) = patch.port
        && let Err(e) = crate::config::validate_port(port)
    {
        return Err((StatusCode::BAD_REQUEST, e));
    }
    // Saved while the write lock is held, like post_preview's save: saving
    // a clone after releasing it let an interleaved preview's newer
    // last_src/last_dst be overwritten on disk by this older snapshot.
    let state2 = state.clone();
    let merged = tokio::task::spawn_blocking(move || {
        let mut cfg = state2.config.write().unwrap();
        if let Some(port) = patch.port {
            cfg.port = port;
        }
        if let Some(patterns) = patch.exclude_patterns {
            cfg.exclude_patterns = patterns;
        }
        if let Some(theme) = patch.theme {
            cfg.theme = theme;
        }
        if let Some(follow) = patch.follow_active {
            cfg.follow_active = follow;
        }
        if let Some(levels) = patch.tree_levels {
            cfg.tree_levels = levels;
        }
        cfg.save().map(|()| cfg.clone())
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(merged))
}

// ---------- Preview ----------

#[derive(Deserialize)]
pub struct PreviewRequest {
    pub src: String,
    pub dst: String,
    pub excludes: Vec<String>,
}

#[derive(Serialize, Clone)]
pub struct PlanSummary {
    pub copy_count: usize,
    pub move_count: usize,
    pub delete_count: usize,
    pub overwrite_count: usize,
    pub identical_count: usize,
    pub symlink_count: usize,
    pub total_bytes: u64,
    pub total_ops: usize,
    pub ops: Vec<OpEntry>,
    /// See `SyncPlan::src_empty`: the client asks for confirmation before
    /// running such a plan.
    pub src_empty: bool,
}

#[derive(Serialize, Clone)]
pub struct OpEntry {
    pub kind: String,
    pub rel_path: String,
    pub size: u64,
    pub badge: String,
    /// Hex-encoded SHA-256 of the source file, if it was computed during matching.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    /// For move ops: the old relative path (forward-slash, relative to dst_root).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_path: Option<String>,
}

/// GUI log style: fixed 1 decimal, capped at GB.
fn format_bytes(bytes: u64) -> String {
    crate::fmt::fmt_bytes_styled(bytes, Some(1), None, crate::fmt::UNIT_GB)
}

fn plan_log_message(plan: &crate::sync::planner::SyncPlan) -> String {
    use crate::fmt::fmt_count;
    if plan.is_noop() {
        return "Nothing to do.".to_owned();
    }
    let mut parts: Vec<String> = Vec::new();
    if plan.copy_count > 0 {
        parts.push(format!(
            "{} cop{}",
            fmt_count(plan.copy_count),
            if plan.copy_count == 1 { "y" } else { "ies" }
        ));
    }
    if plan.overwrite_count > 0 {
        parts.push(format!(
            "{} overwrite{}",
            fmt_count(plan.overwrite_count),
            if plan.overwrite_count == 1 { "" } else { "s" }
        ));
    }
    if plan.move_count > 0 {
        parts.push(format!(
            "{} move{}",
            fmt_count(plan.move_count),
            if plan.move_count == 1 { "" } else { "s" }
        ));
    }
    if plan.delete_count > 0 {
        parts.push(format!(
            "{} delete{}",
            fmt_count(plan.delete_count),
            if plan.delete_count == 1 { "" } else { "s" }
        ));
    }
    if plan.symlink_count > 0 {
        parts.push(format!(
            "{} symlink{}",
            fmt_count(plan.symlink_count),
            if plan.symlink_count == 1 { "" } else { "s" }
        ));
    }
    if plan.touch_count > 0 {
        parts.push(format!(
            "{} timestamp update{}",
            fmt_count(plan.touch_count),
            if plan.touch_count == 1 { "" } else { "s" }
        ));
    }
    let line = if parts.is_empty() {
        // MkDir/RmDir-only plans still execute work; never claim "Nothing to do."
        format!("{} ops", fmt_count(plan.ops.len()))
    } else {
        parts.join(". ")
    };
    if plan.total_bytes > 0 {
        format!("{line}. {} to transfer.", format_bytes(plan.total_bytes))
    } else {
        format!("{line}.")
    }
}

pub async fn post_preview(
    State(state): State<Arc<AppState>>,
    Json(body): Json<PreviewRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), (StatusCode, String)> {
    // Validate paths before touching any state or spawning work.
    for (label, raw) in [("SRC", &body.src), ("DST", &body.dst)] {
        if !raw.ends_with('/') && !raw.ends_with('\\') {
            return Err((
                StatusCode::BAD_REQUEST,
                format!(
                    "{label} path must end with a directory separator ('/' or '\\'). Got: {raw}"
                ),
            ));
        }
    }
    let src = PathBuf::from(&body.src);
    let dst = PathBuf::from(&body.dst);
    // Canonicalizes before the security checks so that `..` traversal forms
    // (e.g. `C:\Users\..\Windows\`) are resolved before `is_system_critical`
    // does its prefix matching, then rejects nested SRC/DST pairs. Shared with
    // CLI mode: see `crate::paths`.
    // canonicalize/metadata block for the full OS timeout on a dead share:
    // keep them off the async workers that drive the progress stream.
    let (canon_src, canon_dst) = {
        let (src, dst, yolo) = (src.clone(), dst.clone(), state.yolo);
        tokio::task::spawn_blocking(move || crate::paths::validate_endpoints(&src, &dst, yolo))
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
            .map_err(|e| (StatusCode::BAD_REQUEST, e))?
    };

    // Claim Previewing under the same write-lock discipline as post_run's run
    // claim. Without it a preview started mid-run reset the executor's shared
    // pause/cancel channels (silently resuming a paused run or erasing a
    // pending cancel), racing previews could overwrite last_plan after a newer
    // plan was confirmed, and a preview finishing mid-run wrote Idle over
    // Running: letting a second executor start. Serializing previews and
    // rejecting them during runs closes all three.
    let previous = {
        let mut status = state.progress.status.write().unwrap();
        let previous = status.clone();
        match *status {
            crate::progress::SyncStatus::Running | crate::progress::SyncStatus::Paused => {
                return Err((
                    StatusCode::CONFLICT,
                    "A sync is running: cannot preview".into(),
                ));
            }
            crate::progress::SyncStatus::Previewing => {
                return Err((
                    StatusCode::CONFLICT,
                    "A preview is already in progress".into(),
                ));
            }
            _ => {}
        }
        *status = crate::progress::SyncStatus::Previewing;
        previous
    };

    // Another dirsync window must not be using these folders. Claimed after
    // the status claim, so a preview rejected for running concurrently does
    // not move this window's registered pair.
    {
        let state2 = state.clone();
        let claimed =
            tokio::task::spawn_blocking(move || state2.claim_pair(&canon_src, &canon_dst))
                .await
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if let Err(msg) = claimed {
            *state.progress.status.write().unwrap() = previous;
            // 423, not 409: the frontend retries a 409 ("busy") quietly.
            return Err((StatusCode::LOCKED, msg));
        }
    }

    let mut config = state.config.read().unwrap().clone();
    config = config.with_extra_excludes(body.excludes);

    // Save last used paths (blocking file I/O, under the config lock so a
    // concurrent PUT /config cannot roll it back on disk).
    {
        let (state, src, dst) = (state.clone(), src.clone(), dst.clone());
        let _ = tokio::task::spawn_blocking(move || {
            let mut cfg = state.config.write().unwrap();
            cfg.last_src = Some(src);
            cfg.last_dst = Some(dst);
            let _ = cfg.save();
        })
        .await;
    }

    // Safe now: the claim above guarantees no executor holds these channels.
    state.reset_control();
    let progress = state.progress.clone();
    let cancel_rx = state.cancel_rx();
    progress.next_run();

    tokio::spawn(async move {
        // Drive detection happens inside preview(); it emits the DriveMode
        // event and log line through the shared progress channel.
        let engine = SyncEngine::new(src, dst, Arc::new(config));
        let deliver_state = state.clone();
        let deliver_progress = progress.clone();
        // The plan is stored and announced *before* the preview releases its
        // Previewing claim: an Idle arriving first showed an empty plan and
        // re-enabled Preview while plan_ready was still in flight.
        let result = engine
            .preview_with(
                Some(progress.clone()),
                Some(cancel_rx),
                Box::new(move |plan| {
                    let log_msg = plan_log_message(&plan);
                    *deliver_state.last_plan.write().unwrap() = Some(plan);
                    deliver_progress.emit(crate::progress::ProgressEvent::PlanReady);
                    deliver_progress.emit_log(LogLevel::Info, log_msg);
                }),
            )
            .await;
        if let Err(e) = result {
            if e.to_string() == "cancelled" {
                // preview() already released the Previewing claim; without
                // a log line a cancelled preview leaves no trace at all.
                progress.emit_log(LogLevel::Info, "Preview cancelled.".to_owned());
                return;
            }
            progress.emit(crate::progress::ProgressEvent::PreviewFailed {
                message: e.to_string(),
            });
            // Release the preview claim so the frontend clears the scanning
            // indicator: compare-and-set, never a blind write that could
            // clobber another actor's status.
            {
                let mut status = progress.status.write().unwrap();
                if *status == crate::progress::SyncStatus::Previewing {
                    *status = crate::progress::SyncStatus::Idle;
                } else {
                    return;
                }
            }
            progress.emit(crate::progress::ProgressEvent::StatusChanged {
                status: crate::progress::SyncStatus::Idle,
            });
        }
    });

    Ok((StatusCode::ACCEPTED, Json(serde_json::json!({}))))
}

fn hex_encode(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn plan_to_summary(plan: &SyncPlan) -> PlanSummary {
    use crate::sync::planner::SyncOp;

    // Strip the DST root prefix and normalise to forward slashes for the frontend.
    let rel = |p: &std::path::Path| -> String { crate::paths::rel_to_root(p, &plan.dst_root) };

    let ops: Vec<OpEntry> = plan
        .ops
        .iter()
        .filter_map(|op| match op {
            SyncOp::Copy {
                dst, size, hash, ..
            } => Some(OpEntry {
                kind: "copy".into(),
                rel_path: rel(dst),
                size: *size,
                badge: "+".into(),
                hash: hash.as_ref().map(hex_encode),
                from_path: None,
            }),
            SyncOp::Overwrite {
                dst, size, hash, ..
            } => Some(OpEntry {
                kind: "overwrite".into(),
                rel_path: rel(dst),
                size: *size,
                badge: "↻".into(),
                hash: hash.as_ref().map(hex_encode),
                from_path: None,
            }),
            SyncOp::Move {
                from,
                to,
                is_dir: false,
            } => Some(OpEntry {
                kind: "move".into(),
                rel_path: rel(to),
                size: 0,
                badge: "→".into(),
                hash: None,
                from_path: Some(rel(from)),
            }),
            SyncOp::Move {
                from,
                to,
                is_dir: true,
            } => Some(OpEntry {
                kind: "dir-rename".into(),
                rel_path: rel(to),
                size: 0,
                badge: "→".into(),
                hash: None,
                from_path: Some(rel(from)),
            }),
            SyncOp::Delete { path, size } => Some(OpEntry {
                kind: "delete".into(),
                rel_path: rel(path),
                size: *size,
                badge: "–".into(),
                hash: None,
                from_path: None,
            }),
            SyncOp::Symlink { dst, .. } => Some(OpEntry {
                kind: "symlink".into(),
                rel_path: rel(dst),
                size: 0,
                badge: "⇢".into(),
                hash: None,
                from_path: None,
            }),
            SyncOp::CaseRename { from, to, .. } => Some(OpEntry {
                kind: "case-rename".into(),
                rel_path: rel(to),
                size: 0,
                badge: "→".into(),
                hash: None,
                from_path: Some(rel(from)),
            }),
            // A touch writes metadata to an existing user file, so unlike
            // MkDir/RmDir it gets a row: the preview must show every write.
            SyncOp::TouchMtime { dst, .. } => Some(OpEntry {
                kind: "touch".into(),
                rel_path: rel(dst),
                size: 0,
                badge: "~".into(),
                hash: None,
                from_path: None,
            }),
            SyncOp::MkDir { .. } | SyncOp::RmDir { .. } => None,
        })
        .collect();

    // Count every op in the plan, not just the ones with a display row:
    // this is the same denominator the progress bar reports as ops_total.
    let total_ops = plan.ops.len();
    PlanSummary {
        copy_count: plan.copy_count,
        move_count: plan.move_count,
        delete_count: plan.delete_count,
        overwrite_count: plan.overwrite_count,
        identical_count: plan.identical_count,
        symlink_count: plan.symlink_count,
        total_bytes: plan.total_bytes,
        total_ops,
        ops,
        src_empty: plan.src_empty,
    }
}

// ---------- Run ----------

#[derive(Deserialize)]
pub struct RunRequest {
    pub dry_run: bool,
    /// Directories the user chose to skip in the preview, as forward-slash
    /// paths relative to `dst_root`. Write ops at or below these are dropped
    /// from the plan before execution: without this the UI's "Skip this
    /// directory" only hid rows while the files were copied anyway.
    #[serde(default)]
    pub skip_prefixes: Vec<String>,
    /// The SRC/DST the client believes it is running. Must match the stored
    /// plan's roots: without this, editing the path inputs after a preview
    /// left Run enabled and executing the *old* plan (deletes included)
    /// against a destination the UI no longer showed.
    pub src: String,
    pub dst: String,
    /// The user confirmed running a plan whose SRC was empty while DST was
    /// not (`SyncPlan::src_empty`): such a run deletes everything in DST.
    #[serde(default)]
    pub allow_empty_src: bool,
}

pub async fn post_run(
    State(state): State<Arc<AppState>>,
    Json(body): Json<RunRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    // Claim the run under a single write lock. Checking with a read lock and
    // letting `execute` set Running later leaves a window in which two POSTs
    // both pass the guard and start executors over the same plan. Previewing
    // is rejected too: a preview finishing mid-run would blindly reset the
    // status, and running a plan while a newer preview is being computed is
    // exactly the stale-plan hazard the src/dst check below also guards.
    {
        let mut status = state.progress.status.write().unwrap();
        match *status {
            crate::progress::SyncStatus::Running | crate::progress::SyncStatus::Paused => {
                return Err((StatusCode::CONFLICT, "A sync is already running".into()));
            }
            crate::progress::SyncStatus::Previewing => {
                return Err((
                    StatusCode::CONFLICT,
                    "A preview is in progress: wait for it to finish".into(),
                ));
            }
            _ => {}
        }
        *status = crate::progress::SyncStatus::Running;
    }
    // From here on, any early return must release the claim.
    let release_claim = || {
        *state.progress.status.write().unwrap() = crate::progress::SyncStatus::Idle;
    };

    let plan = {
        let guard = state.last_plan.read().unwrap();
        match guard.clone() {
            Some(p) => p,
            None => {
                release_claim();
                return Err((StatusCode::BAD_REQUEST, "No preview computed yet".into()));
            }
        }
    };

    // The stored plan must be the one the user is looking at: reject when the
    // request's endpoints differ from the plan's roots.
    if std::path::Path::new(&body.src) != plan.src_root
        || std::path::Path::new(&body.dst) != plan.dst_root
    {
        release_claim();
        return Err((
            StatusCode::CONFLICT,
            "SRC/DST changed since the last preview: run a new preview first".into(),
        ));
    }

    // An empty SRC over a populated DST deletes all of DST, and is what an
    // unmounted drive or share looks like: only with the user's explicit
    // confirmation. The plan stays stored for the confirmed retry.
    if plan.src_empty && !body.dry_run && !body.allow_empty_src {
        release_claim();
        return Err((
            StatusCode::CONFLICT,
            "SRC is empty but DST is not: this run would delete everything in DST. \
             Confirm to run it anyway"
                .into(),
        ));
    }

    // Re-checked at run time: another window may have claimed an
    // overlapping folder since this preview.
    {
        let (state2, src, dst) = (state.clone(), plan.src_root.clone(), plan.dst_root.clone());
        let claimed = tokio::task::spawn_blocking(move || {
            let src = crate::paths::canonicalize_or_partial(&src);
            let dst = crate::paths::canonicalize_or_partial(&dst);
            state2.claim_pair(&src, &dst)
        })
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if let Err(msg) = claimed {
            release_claim();
            return Err((StatusCode::LOCKED, msg));
        }
    }

    let plan = if body.skip_prefixes.is_empty() {
        plan
    } else {
        let before = plan.ops.len();
        let plan = plan.without_skipped(&body.skip_prefixes);
        let dropped = before.saturating_sub(plan.ops.len());
        state.progress.emit_log(
            LogLevel::Info,
            format!(
                "Skipping {} director{}: {} op(s) removed from the plan.",
                crate::fmt::fmt_count(body.skip_prefixes.len()),
                if body.skip_prefixes.len() == 1 {
                    "y"
                } else {
                    "ies"
                },
                crate::fmt::fmt_count(dropped),
            ),
        );
        plan
    };

    let config = state.config.read().unwrap().clone();
    let src = plan.src_root.clone();
    let dst = plan.dst_root.clone();

    state.reset_control();
    // run() takes the drive mode from plan.hdd, resolved at preview time.
    let engine = SyncEngine::new(src, dst, Arc::new(config));
    let progress = state.progress.clone();
    let pause_rx = state.pause_rx();
    let cancel_rx = state.cancel_rx();
    let dry_run = body.dry_run;

    let task_state = state.clone();
    let handle = tokio::spawn(async move {
        let skip_log = engine
            .run(plan, progress.clone(), dry_run, pause_rx, cancel_rx)
            .await;
        if dry_run {
            progress.emit_log(LogLevel::Info, "Dry-run: no changes made.".to_owned());
        }
        if !skip_log.is_empty() {
            // Details first, summary last: a burst that overruns a lagging
            // receiver drops the *oldest* events, and the summary is the one
            // line that must survive.
            for e in skip_log.iter() {
                progress.emit_log(
                    LogLevel::Error,
                    format!("  {}: {}", e.path.display(), e.message),
                );
            }
            progress.emit_log(
                LogLevel::Error,
                format!(
                    "{} file(s) had errors and were skipped (listed above).",
                    crate::fmt::fmt_count(skip_log.iter().count())
                ),
            );
        }
        // A real run consumes its plan, finished or cancelled: nothing records
        // which ops already ran, so a second Run would replay them all, with
        // every completed Move and Delete failing as NotFound. A dry run
        // changed nothing and keeps it, so the user can run for real.
        if !dry_run {
            *task_state.last_plan.write().unwrap() = None;
        }
    });
    // Kept so shutdown can wait for the executor instead of dropping it
    // between two ops (see AppState::request_shutdown).
    *state.run_task.lock().unwrap() = Some(handle);

    Ok(StatusCode::ACCEPTED)
}

// ---------- Pause / Cancel ----------

pub async fn post_pause(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    // send_replace, not send: `send` drops the value when no receiver is alive,
    // which would make the response report a state the channel never took.
    let currently_paused = *state.pause_tx.borrow();
    state.pause_tx.send_replace(!currently_paused);
    Json(serde_json::json!({ "paused": !currently_paused }))
}

pub async fn post_cancel(State(state): State<Arc<AppState>>) -> StatusCode {
    state.cancel_tx.send_replace(true);
    StatusCode::NO_CONTENT
}

pub async fn post_shutdown(State(state): State<Arc<AppState>>) -> StatusCode {
    // Cancels any run, notifies the clients, then flips the shutdown watch;
    // spawned so the 204 leaves before the server stops accepting.
    tokio::spawn(async move { state.request_shutdown().await });
    StatusCode::NO_CONTENT
}

// ---------- Browse ----------

/// Older clients also send `dir_only`; it is ignored (unknown fields are).
#[derive(Deserialize)]
pub struct BrowseRequest {
    pub path: PathBuf,
}

#[derive(Serialize)]
pub struct BrowseEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
}

#[derive(Serialize)]
pub struct BrowseResponse {
    pub path: String,
    pub entries: Vec<BrowseEntry>,
}

pub async fn post_browse(
    State(_state): State<Arc<AppState>>,
    Json(body): Json<BrowseRequest>,
) -> Result<Json<BrowseResponse>, (StatusCode, String)> {
    // Directory listing can block for the full OS network timeout on a dead
    // share: keep it off the async workers that also drive the WebSocket
    // progress stream.
    tokio::task::spawn_blocking(move || browse_blocking(body))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map(Json)
}

fn browse_blocking(body: BrowseRequest) -> Result<BrowseResponse, (StatusCode, String)> {
    let dir = if body.path.as_os_str().is_empty() {
        // Default to home dir or root
        std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"))
    } else {
        body.path
    };

    // Walk up to the nearest ancestor we can actually read, so Browse opens
    // somewhere useful when the stored path no longer exists.
    let (dir, read_dir) = {
        let mut d = dir.clone();
        loop {
            match std::fs::read_dir(&d) {
                Ok(rd) => break (d, rd),
                Err(_) => match d.parent().map(|p| p.to_path_buf()) {
                    Some(parent) if !parent.as_os_str().is_empty() && parent != d => {
                        d = parent;
                    }
                    _ => {
                        // Last resort: home dir
                        let home = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"));
                        let rd = std::fs::read_dir(&home)
                            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
                        break (home, rd);
                    }
                },
            }
        }
    };

    let mut entries = Vec::new();

    for entry in read_dir.flatten() {
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        // Only folders can be chosen as SRC or DST, so nothing else is
        // listed, whatever the client asks for: the listing must not double
        // as a file index of the host for anyone holding the token.
        if !meta.is_dir() {
            continue;
        }
        // A name that is not valid Unicode cannot travel through JSON and
        // back as a path the server could open again: skip it rather than
        // failing the whole listing.
        let path = entry.path();
        let file_name = entry.file_name();
        let (Some(name), Some(path_str)) = (file_name.to_str(), path.to_str()) else {
            continue;
        };
        entries.push(BrowseEntry {
            name: name.to_owned(),
            path: path_str.to_owned(),
            is_dir: meta.is_dir(),
        });
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.cmp(&b.name)));
    entries.truncate(500);

    Ok(BrowseResponse {
        path: crate::paths::to_slash(&dir),
        entries,
    })
}

// ---------- Complete ----------

#[derive(Deserialize)]
pub struct CompleteRequest {
    pub path: String,
}

#[derive(Serialize)]
pub struct CompleteResponse {
    pub completions: Vec<String>,
}

pub async fn post_complete(Json(body): Json<CompleteRequest>) -> Json<CompleteResponse> {
    // Fired per keystroke; a dead network path must not pile up blocked
    // async workers (see post_browse).
    let completions = tokio::task::spawn_blocking(move || complete_path(&body.path))
        .await
        .unwrap_or_default();
    Json(CompleteResponse { completions })
}

fn complete_path(input: &str) -> Vec<String> {
    if input.is_empty() {
        return list_root_entries();
    }

    let path = std::path::Path::new(input);

    // If input ends with a separator or names an existing directory, list its children.
    let ends_with_sep = input.ends_with('/') || input.ends_with('\\');
    if ends_with_sep || (path.is_dir() && !path.is_relative()) {
        return list_dir_names(path, "");
    }

    // Otherwise the last component is an incomplete name; filter siblings by it.
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => return list_root_entries(),
    };
    let prefix = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();

    list_dir_names(parent, &prefix)
}

fn list_dir_names(dir: &std::path::Path, prefix: &str) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut results: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            if !meta.is_dir() {
                return None;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                return None;
            }
            if !prefix.is_empty() && !name.to_lowercase().starts_with(prefix) {
                return None;
            }
            Some(e.path().to_string_lossy().into_owned())
        })
        .collect();
    results.sort();
    results.truncate(12);
    results
}

fn list_root_entries() -> Vec<String> {
    #[cfg(windows)]
    {
        (b'A'..=b'Z')
            .filter_map(|c| {
                let drive = format!("{}:\\", c as char);
                if std::path::Path::new(&drive).exists() {
                    Some(drive)
                } else {
                    None
                }
            })
            .collect()
    }
    #[cfg(not(windows))]
    {
        list_dir_names(std::path::Path::new("/"), "")
    }
}

// ---------- System ----------

pub async fn get_system(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "path_sep": std::path::MAIN_SEPARATOR.to_string(),
        // One-shot: a reload after the first load must not re-scan both trees.
        "auto_preview": state.take_auto_preview(),
    }))
}

// ---------- Stat ----------

#[derive(Deserialize)]
pub struct StatRequest {
    pub path: PathBuf,
}

#[derive(Serialize)]
pub struct StatResponse {
    pub exists: bool,
    pub is_dir: bool,
}

/// Lightweight existence check for a path: used by the frontend to colour
/// the SRC/DST inputs without opening a full directory listing.
pub async fn post_stat(Json(body): Json<StatRequest>) -> Json<StatResponse> {
    // Same spawn_blocking rationale as post_browse: a stat on a dead share
    // blocks for the OS network timeout.
    let meta = tokio::task::spawn_blocking(move || std::fs::metadata(&body.path)).await;
    match meta {
        Ok(Ok(meta)) => Json(StatResponse {
            exists: true,
            is_dir: meta.is_dir(),
        }),
        _ => Json(StatResponse {
            exists: false,
            is_dir: false,
        }),
    }
}

// ---------- Plan ----------

pub async fn get_plan(
    State(state): State<Arc<AppState>>,
) -> Result<Json<PlanSummary>, (StatusCode, String)> {
    let guard = state.last_plan.read().unwrap();
    let plan = guard
        .as_ref()
        .ok_or_else(|| (StatusCode::NOT_FOUND, "No plan available".into()))?;
    Ok(Json(plan_to_summary(plan)))
}

// ---------- Log ----------

pub async fn get_log(State(state): State<Arc<AppState>>) -> Json<Vec<crate::progress::LogEntry>> {
    let buf = state.log_buffer.lock().unwrap();
    Json(buf.iter().cloned().collect())
}

// ---------- Tests ----------

#[cfg(test)]
mod tests {
    use super::*;

    // format_bytes is a thin wrapper over crate::fmt::fmt_bytes_styled; the
    // formatting tests live in crate::fmt.

    // Path-validation tests live in `crate::paths` alongside the code they cover.

    // --- plan_log_message ---

    fn make_plan(
        copy_count: usize,
        move_count: usize,
        delete_count: usize,
        overwrite_count: usize,
        symlink_count: usize,
        total_bytes: u64,
    ) -> crate::sync::planner::SyncPlan {
        use crate::sync::planner::SyncOp;
        // The op list must be consistent with the counts: is_noop() (and thus
        // "Nothing to do.") is derived from `ops`, not from the counters.
        let mut ops: Vec<SyncOp> = Vec::new();
        let p = |i: usize| std::path::PathBuf::from(format!("/dst/f{i}"));
        for i in 0..copy_count {
            ops.push(SyncOp::Copy {
                src: p(i),
                dst: p(i),
                size: 0,
                hash: None,
            });
        }
        for i in 0..move_count {
            ops.push(SyncOp::Move {
                from: p(i),
                to: p(i),
                is_dir: false,
            });
        }
        for i in 0..delete_count {
            ops.push(SyncOp::Delete {
                path: p(i),
                size: 0,
            });
        }
        for i in 0..overwrite_count {
            ops.push(SyncOp::Overwrite {
                src: p(i),
                dst: p(i),
                size: 0,
                hash: None,
            });
        }
        for i in 0..symlink_count {
            ops.push(SyncOp::Symlink {
                target: p(i),
                dst: p(i),
                kind: crate::sync::planner::LinkKind::File,
            });
        }
        crate::sync::planner::SyncPlan {
            ops,
            total_bytes,
            copy_count,
            move_count,
            delete_count,
            overwrite_count,
            identical_count: 0,
            touch_count: 0,
            symlink_count,
            src_root: std::path::PathBuf::from("/src"),
            dst_root: std::path::PathBuf::from("/dst"),
            hdd: false,
            dir_blocked_targets: vec![],
            walk_errors: vec![],
            src_empty: false,
        }
    }

    #[test]
    fn test_plan_log_message_nothing_to_do() {
        let plan = make_plan(0, 0, 0, 0, 0, 0);
        assert_eq!(plan_log_message(&plan), "Nothing to do.");
    }

    #[test]
    fn test_plan_log_message_symlink_only_not_nothing() {
        let plan = make_plan(0, 0, 0, 0, 1, 0);
        let msg = plan_log_message(&plan);
        assert_ne!(
            msg, "Nothing to do.",
            "symlink-only plan should not say Nothing to do."
        );
        assert!(msg.contains("symlink"), "expected 'symlink' in: {msg}");
    }

    #[test]
    fn test_plan_log_message_symlink_plural() {
        let plan = make_plan(0, 0, 0, 0, 3, 0);
        let msg = plan_log_message(&plan);
        assert!(msg.contains("3 symlinks"), "expected plural: {msg}");
    }

    #[test]
    fn test_plan_log_message_symlink_singular() {
        let plan = make_plan(0, 0, 0, 0, 1, 0);
        let msg = plan_log_message(&plan);
        assert!(msg.contains("1 symlink"), "expected singular: {msg}");
        assert!(!msg.contains("symlinks"), "should not be plural: {msg}");
    }

    #[test]
    fn test_plan_log_message_mixed_ops() {
        let plan = make_plan(2, 1, 1, 0, 2, 1024 * 1024);
        let msg = plan_log_message(&plan);
        assert!(msg.contains("2 copies"), "copies: {msg}");
        assert!(msg.contains("1 move"), "move: {msg}");
        assert!(msg.contains("1 delete"), "delete: {msg}");
        assert!(msg.contains("2 symlinks"), "symlinks: {msg}");
        assert!(msg.contains("MB"), "bytes: {msg}");
    }
}
