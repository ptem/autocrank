mod card_modal;
mod graph;
mod job_stream;
mod ledger;
mod ledger_sym;
mod library;
pub mod manuscript;
mod notes;
mod premise_peek;
mod project_map;
pub(crate) mod referee_report;
mod settings;
mod shell;
mod source_flags;
mod stats;
mod sync;
mod thread_nav;
mod ui;
mod workbench;

pub use card_modal::render_card_modal_fragment;
pub use graph::{
    GraphLiveControls, SignoffModalScope, render_card_preview_drawer,
    render_excerpt_preview_drawer, render_graph_page, render_graph_page_with_opts,
    render_signoff_modal_fragment, render_source_preview_drawer,
};
pub use job_stream::ActiveJobView;
pub use ledger::render_ledger_page;
pub use library::{
    LibraryExportCatalog, LibraryViewOpts, LibraryWorkspaceSnapshot, SourceDetailPayload,
    build_library_snapshot_with_eval, build_source_detail, render_library_page_cached,
    render_library_page_with_catalog,
};
pub use manuscript::{ManuscriptViewOpts, render_manuscript_page};
pub use notes::{NotesViewReq, render_notes_workbench};
pub use premise_peek::render_premise_peek_fragment;
pub use project_map::{render_project_map_page, render_thread_inspector_drawer};
pub use settings::{
    normalize_settings_section, render_settings_overlay, render_settings_page, repo_override_keys,
};
pub use shell::{PageChrome, render_empty_workspace_page};
pub use stats::render_stats_page;
pub use sync::{SyncConflictView, SyncWebReport, render_sync_page};
pub use workbench::render_claim_diff_fragment;
#[cfg(test)]
pub use workbench::render_claim_workbench;
pub(crate) use workbench::{
    ClaimPaneRenderReq, ClaimWorkbenchRenderReq, WorkbenchRenderCache, render_claim_panes_req,
    render_claim_workbench_req,
};
