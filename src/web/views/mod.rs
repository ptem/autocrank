mod card_modal;
mod graph;
mod ledger;
mod ledger_sym;
mod library;
pub mod manuscript;
mod notes;
mod project_map;
pub(crate) mod referee_report;
mod settings;
mod shell;
mod source_flags;
mod stats;
mod sync;
mod thread_nav;
mod ui;

pub use card_modal::{
    CardModalRenderReq, render_card_modal_fragment, render_claim_diff_fragment,
    render_static_card_page,
};
pub use graph::{
    GraphLiveControls, GraphRenderCtx, SignoffModalScope, render_card_preview_drawer,
    render_excerpt_preview_drawer, render_graph_page, render_graph_page_with_layout,
    render_signoff_modal_fragment, render_source_preview_drawer,
};
pub use ledger::render_ledger_page;
pub use library::{
    LibraryExportCatalog, LibraryViewOpts, LibraryWorkspaceSnapshot, SourceDetailPayload,
    build_library_snapshot_with_eval, build_source_detail, render_library_page_cached,
    render_library_page_with_catalog,
};
pub use manuscript::{ManuscriptViewOpts, render_manuscript_page};
pub use notes::{NotesViewReq, render_notes_workbench};
pub(crate) use notes::{
    collect_lab_assets_public, collect_lab_scripts_public, collect_runnable_scripts_set,
    render_lab_touchpoints_fragment,
};
pub use project_map::{render_project_map_page, render_thread_inspector_drawer};
pub use settings::{
    normalize_settings_section, render_settings_overlay, render_settings_page, repo_override_keys,
};
pub use shell::{PageChrome, render_empty_workspace_page};
pub use stats::render_stats_page;
pub use sync::{SyncConflictView, SyncWebReport, render_sync_page};
