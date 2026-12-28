//! Background upkeep of the database: forgetting shared files that no longer exist and keeping query plans current.

use std::sync::Arc;
use std::time::Duration;

use helmroom_core::error::CaptainError;
use helmroom_store::{CaptainStore, SharedFilePruneSummary};
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior, interval_at};

/// Long enough after start that recovered agent runs and the first page loads go first.
const FIRST_PASS_DELAY: Duration = Duration::from_secs(45);
const PASS_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

/// Runs one upkeep pass. It blocks on disk and database work, so call it from a blocking thread.
pub fn run_store_maintenance(store: &CaptainStore) -> Result<SharedFilePruneSummary, CaptainError> {
    let pruned = store.prune_missing_shared_file_rows()?;
    store.refresh_planner_statistics()?;
    Ok(pruned)
}

/// Starts upkeep passes shortly after start and then every few hours, until shutdown.
pub fn start_store_maintenance_loop(
    store: Arc<CaptainStore>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        let mut ticker = interval_at(Instant::now() + FIRST_PASS_DELAY, PASS_INTERVAL);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    let pass_store = Arc::clone(&store);
                    let pass = tokio::task::spawn_blocking(move || run_store_maintenance(&pass_store)).await;
                    match pass {
                        Ok(Ok(pruned)) if pruned.removed > 0 => {
                            tracing::info!(
                                checked = pruned.checked,
                                removed = pruned.removed,
                                "forgot shared files that no longer exist"
                            );
                        }
                        Ok(Ok(_)) => {}
                        Ok(Err(err)) => tracing::warn!(error = %err, "database upkeep pass failed"),
                        Err(err) => tracing::warn!(error = %err, "database upkeep pass stopped early"),
                    }
                }
            }
        }
    });
}
