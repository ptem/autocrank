use crate::merkle::evaluate_thread;
use crate::model::*;
use crate::workspace::Workspace;

/// Deterministic Markdown digest derived strictly from current Merkle states and `.evidence/`.
/// Never upgrades unrefereed or tainted claims to verified/theorem status.
pub fn render_digest(ws: &Workspace, thread_filter: Option<&str>) -> String {
    let mut out = String::new();
    out.push_str(&format!("# Research Digest: {}\n\n", ws.config.name));
    if !ws.config.description.is_empty() {
        out.push_str(&format!("{}\n\n", ws.config.description));
    }

    for (slug, td) in &ws.threads {
        if let Some(tf) = thread_filter {
            if tf != slug {
                continue;
            }
        }
        let eval = evaluate_thread(td, &ws.library);
        out.push_str(&format!(
            "## Thread `{}` — {}\n\n",
            slug, td.config.title
        ));
        out.push_str(&format!(
            "- **Question:** {}\n- **Verification mode:** `{}`\n- **Tools:** {}\n\n",
            td.config.question,
            td.config.mode,
            if td.config.tools.is_empty() {
                "none".into()
            } else {
                td.config.tools.join(", ")
            }
        ));

        if !td.routes.routes.is_empty() {
            out.push_str("### Routes & dead ends\n");
            for (rid, r) in &td.routes.routes {
                out.push_str(&format!("- `{rid}` [{}] **{}**", r.status.label(), r.title));
                if !r.summary.trim().is_empty() {
                    out.push_str(&format!(" — {}", r.summary.trim()));
                }
                if !r.obstacle.trim().is_empty() {
                    out.push_str(&format!(" | obstacle: {}", r.obstacle.trim()));
                }
                if !r.revisit_when.trim().is_empty() {
                    out.push_str(&format!(" | revisit when: {}", r.revisit_when.trim()));
                }
                out.push('\n');
            }
            out.push('\n');
        }

        if !eval.diagnostics.is_empty() {
            out.push_str("### Structural warnings\n");
            for d in &eval.diagnostics {
                out.push_str(&format!("- {d}\n"));
            }
            out.push('\n');
        }

        out.push_str("| Claim | Lifecycle | Derived state | Hash | Referee | Taints |\n");
        out.push_str("|---|---|---|---|---|---|\n");
        for (cid, doc) in &td.claims {
            let st = &eval.states[cid];
            let ref_col = match td.evidence.get(cid).and_then(|e| e.referee.as_ref()) {
                None => "none".to_string(),
                Some(r) if st.referee_stale => format!("{} (stale)", r.verdict),
                Some(r) => format!("{} ({})", r.verdict, r.reviewer),
            };
            let taint_col = if st.taints.is_empty() {
                "clean".to_string()
            } else {
                st.taints.join("; ")
            };
            out.push_str(&format!(
                "| `{cid}` ({}) | {} | **{}** | `{}` | {} | {} |\n",
                doc.frontmatter.title.replace('|', "\\|"),
                doc.frontmatter.lifecycle,
                st.label,
                st.short_hash,
                ref_col.replace('|', "\\|"),
                taint_col.replace('|', "\\|")
            ));
        }
        out.push('\n');

        let clean_verified: Vec<_> = td
            .claims
            .keys()
            .filter(|id| eval.states[*id].is_clean_green)
            .collect();
        let needs_ref: Vec<_> = td
            .claims
            .iter()
            .filter(|(id, doc)| {
                doc.frontmatter.lifecycle == Lifecycle::Active
                    && matches!(
                        eval.states[*id].state,
                        EpistemicState::Untested
                            | EpistemicState::NeedsReferee
                            | EpistemicState::RefereeGap
                            | EpistemicState::Stale
                    )
            })
            .map(|(id, _)| id.as_str())
            .collect();

        out.push_str(&format!(
            "- **Clean verified claims:** {}\n",
            if clean_verified.is_empty() {
                "none yet".into()
            } else {
                clean_verified
                    .iter()
                    .map(|s| format!("`{s}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        ));
        out.push_str(&format!(
            "- **Active claims needing attention:** {}\n\n",
            if needs_ref.is_empty() {
                "none".into()
            } else {
                needs_ref
                    .iter()
                    .map(|s| format!("`{s}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        ));
    }

    out
}
