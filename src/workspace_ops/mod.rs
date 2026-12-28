mod context;
mod conventions_ops;
mod excerpt_verify;
mod from_excerpt;
mod prereqs;
mod signoff;
mod source_ops;
mod spool_ops;
mod threads;
mod workspace_context;

pub use context::*;
pub use conventions_ops::*;
pub use excerpt_verify::*;
pub use from_excerpt::*;
pub use prereqs::*;
pub use signoff::*;
pub use source_ops::*;
pub use spool_ops::*;
pub use threads::*;
pub use workspace_context::*;

/// Lock or unlock a card's canonical statement hash and semantic interface hash inside
/// CLI-owned `.evidence/<thread>/<card>.json`.
pub fn lock_card_statement(
    ws: &crate::workspace::Workspace,
    thread: &str,
    card_id: &str,
    unlock: bool,
) -> anyhow::Result<Option<String>> {
    let iface_hash =
        (!unlock).then(|| crate::merkle::compute_card_interface_hash(ws, thread, card_id));
    let fresh_lean = if unlock {
        std::collections::BTreeMap::new()
    } else {
        crate::merkle::fresh_formal_lean_signatures(ws, thread, card_id)
    };
    crate::workspace::lock_card_statement_with_interface(
        ws, thread, card_id, unlock, iface_hash, fresh_lean, None,
    )
}
