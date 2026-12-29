pub mod bib;
mod citations;
pub mod compile;
mod fences;
pub mod format;
pub mod gerby;
pub mod headings;
pub mod history;
pub mod model;
pub mod ops;
pub mod pdf_anchors;
pub mod pool;
mod precheck;
pub mod proof_ops;
pub mod render;
pub mod render_md;
pub mod seam_audit;
pub mod seed;
pub mod slot_audit;
pub mod slot_audit_run;
pub mod slots;
pub mod sync;

pub use bib::export_manuscript_bib;
pub use citations::WorkspaceManuscriptCitations;
pub use compile::parse_compile_error_summary;
pub(crate) use compile::{compile_manuscript_pdf_cancellable, compile_manuscript_pdf_with_sandbox};
#[cfg(test)]
pub use compile::{derive_bibtex_command, summarize_compiler_failure};
pub use fences::{
    ParsedManuscriptSource, extract_slot_inner_parts, parse_fenced_manuscript,
    validate_manuscript_fences,
};
pub use format::{
    FormatFormFields, compute_page_geometry, load_global_manuscript_format,
    parse_format_config_fields, resolve_manuscript_format, save_global_manuscript_format,
    workspace_katex_macros_map,
};
#[cfg(test)]
pub use format::{load_global_manuscript_format_from_path, save_global_manuscript_format_to_path};
pub use gerby::{export_manuscript_to_gerby_with_backing, export_workspace_to_gerby};
pub use headings::heading_kind_label;
pub use history::{
    HistoryApplyError, ManuscriptFilesSnapshot, ManuscriptHistoryStore, ManuscriptHistorySummary,
};
pub use model::{
    BibStyle, CardEnvKind, CardRenderMode, CardSlotInspection, CardSyncState, EqNumbering,
    ManuscriptEngine, ManuscriptFormatConfig, ManuscriptStartPreset, ManuscriptSummary,
    NotationStyle, PaperFontSize, PaperItem, PaperManifest, PaperMargins, PaperPreset,
    PaperSection, ProseStashFile, ResolvedManuscriptFormat, ThmNumbering,
    WORKSPACE_MANUSCRIPT_NAMESPACE, list_manuscripts, load_paper_manifest, load_prose_stash,
    manuscript_dir, read_optional_file, save_prose_stash, validate_manuscript_slug,
};
#[cfg(test)]
pub use model::{StashedProseEntry, save_paper_manifest};
pub use ops::{
    AbstractEdit, PlaceCardOpts, SectionBlockEdit, UpdateManuscriptMetaInput, add_prose_op,
    add_section_op, apply_section_block_edits, delete_prose_op, delete_section_op,
    find_item_location, move_dep_before_op, move_item_to_op, place_card_op,
    place_card_with_prereqs_op, remove_card_at_op, remove_item_at_op, restore_stash_op,
    set_prose_setup_op, split_heading_op, update_manuscript_meta_op,
};
pub use precheck::extract_braced_args;
#[cfg(test)]
pub use precheck::run_manuscript_prechecks;
pub use precheck::{
    extract_document_body, run_manuscript_prechecks_for_path,
    run_manuscript_prechecks_with_slot_evals,
};
pub use proof_ops::{ProofPlacement, set_proof_placement_op};
pub use render::{DiffHunk, DiffLineKind, strip_autocrank_fence_comments};
pub use render_md::make_proof_sketch;
#[cfg(test)]
pub use seed::create_manuscript;
pub use seed::{
    CreateManuscriptOptions, SeedTarget, create_manuscript_with_options, seed_manuscript,
};
#[cfg(test)]
pub use slot_audit::load_manuscript_slot_receipts;
pub use slot_audit::{
    ManuscriptSlotReceiptsFile, SlotAuditEval, SlotAuditEvidence, SlotAuditFingerprints,
    SlotFidelityRecord, SlotFidelityState, SlotFidelityVerdict, SlotProofAuditRecord,
    SlotProofState, SlotProofVerdict, compute_all_slot_fingerprints, evaluate_all_slot_audits,
    load_manuscript_slot_receipts_strict, manuscript_slug_from_slot_receipt_path,
    rekey_slot_receipts_file_in_tx, resolve_slot_evidence_for_card, resolve_slot_id,
};
pub use slot_audit_run::{
    ManualSlotRecordInput, SlotAuditExecOptions, SlotFidelityRunResult, SlotProofRunResult,
    compose_slot_fidelity_prompt, compose_slot_proof_prompt, record_slot_fidelity,
    record_slot_proof_audit, run_slot_fidelity_with_driver, run_slot_proof_audit_with_driver,
};
pub use slots::{
    ApplySlotEditInput, DisplayTitleEdit, SlotEditError, SlotEditRequest,
    apply_manuscript_slot_edit, splice_backing_proofs_into_slot, update_prose_block_in_file,
    update_slot_block_in_file,
};
pub use sync::{
    CardSyncAction, ManuscriptInspection, compute_slot_diff_hunks, inspect_manuscript,
    sync_manuscript_files, sync_manuscript_files_with_manifest,
};

#[cfg(test)]
mod tests;

pub use crate::model::{ManuscriptVerdict, ManuscriptVerifyReceipt};
#[cfg(test)]
pub use seam_audit::{
    MANUSCRIPT_SYSTEM_PROMPT, manuscript_receipt_path, parse_manuscript_verdict,
    save_manuscript_receipt,
};
pub use seam_audit::{
    ManuscriptPrecheckFinding, ManuscriptPrecheckReport, VerifyManuscriptOptions,
    load_manuscript_receipt, load_manuscript_receipt_strict, manuscript_char_budget_for_workspace,
    validate_workspace_manuscripts, verify_manuscript_with_options,
};
