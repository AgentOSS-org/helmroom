//! Background upkeep of the database: forgetting shared files that no longer exist, trimming missions that
//! carry more author rows than they may keep, keeping the write-ahead log short, and keeping query plans current.

use std::sync::Arc;
use std::time::Duration;

use helmroom_core::error::CaptainError;
use helmroom_store::{CaptainStore, SharedFilePruneSummary, SharedFileTrimSummary};
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior, interval_at};

/// Long enough after start that recovered agent runs and the first page loads go first.
const FIRST_PASS_DELAY: Duration = Duration::from_secs(45);
const PASS_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// How often the write-ahead log is copied into the database file from the upkeep connection.
const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(15);

/// What one upkeep pass removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StoreMaintenanceSummary {
    /// Rows of files that no longer exist.
    pub pruned: SharedFilePruneSummary,
    /// Rows over the per-mission limit, which databases from older versions still carry.
    pub trimmed: SharedFileTrimSummary,
}

/// Runs one upkeep pass. It blocks on disk and database work, so call it from a blocking thread.
///
/// Every step writes a couple of hundred rows at a time and hands the writer over in between, so a pass over
/// a table with hundreds of thousands of rows never holds up a chat message.
pub fn run_store_maintenance(
    store: &CaptainStore,
) -> Result<StoreMaintenanceSummary, CaptainError> {
    // why: rows of deleted files go first, so the limit is spent on files that still exist
    let pruned = store.prune_missing_shared_file_rows()?;
    let trimmed = store.trim_shared_file_rows_to_cap()?;
    store.refresh_planner_statistics()?;
    // why: a pass that removed many rows leaves a long log behind, and copying it now keeps the next writers from doing it
    let _ = store.checkpoint_wal_passive();
    Ok(StoreMaintenanceSummary { pruned, trimmed })
}

/// Starts upkeep passes shortly after start and then every few hours, until shutdown.
pub fn start_store_maintenance_loop(
    store: Arc<CaptainStore>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        let mut ticker = interval_at(Instant::now() + FIRST_PASS_DELAY, PASS_INTERVAL);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut checkpoints =
            interval_at(Instant::now() + CHECKPOINT_INTERVAL, CHECKPOINT_INTERVAL);
        checkpoints.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = checkpoints.tick() => {
                    let pass_store = Arc::clone(&store);
                    // why: a passive checkpoint waits for nobody, and on its own connection its disk flush is not inside some request's commit
                    let pass = tokio::task::spawn_blocking(move || pass_store.checkpoint_wal_passive()).await;
                    if let Ok(Err(err)) = pass {
                        tracing::debug!(error = %err, "write-ahead log checkpoint failed");
                    }
                }
                _ = ticker.tick() => {
                    let pass_store = Arc::clone(&store);
                    let pass = tokio::task::spawn_blocking(move || run_store_maintenance(&pass_store)).await;
                    match pass {
                        Ok(Ok(done)) => {
                            if done.pruned.removed > 0 {
                                tracing::info!(
                                    checked = done.pruned.checked,
                                    removed = done.pruned.removed,
                                    "forgot shared files that no longer exist"
                                );
                            }
                            if done.trimmed.removed > 0 {
                                tracing::info!(
                                    missions = done.trimmed.missions_trimmed,
                                    removed = done.trimmed.removed,
                                    "trimmed shared file rows over the per-mission limit"
                                );
                            }
                        }
                        Ok(Err(err)) => tracing::warn!(error = %err, "database upkeep pass failed"),
                        Err(err) => tracing::warn!(error = %err, "database upkeep pass stopped early"),
                    }
                }
            }
        }
    });
}
