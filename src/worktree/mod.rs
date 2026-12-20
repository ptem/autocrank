mod ops;
mod preflight;

pub use ops::*;
pub use preflight::*;

/// Process-wide mutex serializing `git worktree add`, `worktree remove`, and `worktree prune`
/// so concurrent Cook/Swarm workers never race inside `.git/worktrees/*/commondir`.
///
/// Global lock hierarchy (strict partial order, never reversed):
/// `sync_lock` -> `evidence_lock` -> `worktree_lock()`.
pub(crate) fn worktree_lock() -> &'static tokio::sync::Mutex<()> {
    static WORKTREE_LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    WORKTREE_LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}
