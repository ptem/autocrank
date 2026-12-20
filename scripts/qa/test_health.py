"""Unit tests for the custom Rust/JS/CSS repo-health analyzers and Nix tool parity."""

from __future__ import annotations

import json
import re
import sys
import tempfile
import unittest
from pathlib import Path

_SCRIPTS_DIR = str(Path(__file__).resolve().parent.parent)
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from qa import REPO_ROOT  # noqa: E402
from qa.css_health import (  # noqa: E402
    CSS_CAP_KEYS,
    collect_css_metrics,
    evaluate_css_metrics,
    update_css_baseline,
)
from qa.health import _collect_ratchet_slack, evaluate_baseline  # noqa: E402
from qa.js_health import scan_js_tree, strip_js_comments_and_strings  # noqa: E402
from qa.rust_dag import analyze_module_graph, evaluate_module_graph  # noqa: E402
from qa.rust_lexer import (  # noqa: E402
    prod_line_count,
    strip_comments_and_strings,
    strip_rust_tests,
    strip_rust_tests_with_spans,
)
from qa.rust_metrics import (  # noqa: E402
    analyze_functions,
    evaluate_rust_metrics,
    update_rust_baseline,
)


class RustLexerTests(unittest.TestCase):
    def test_strips_nested_block_comments_raw_strings_and_cfg_test_items(self) -> None:
        src = (
            'fn prod() {\n'
            '    /* outer /* nested #[cfg(test)] */ still comment */\n'
            '    let s = r#"#[cfg(test)] mod fake { fn inner() {} }"#;\n'
            '    let b = b"if while for";\n'
            '}\n'
            '\n'
            '#[cfg(test)]\n'
            'fn helper_only_for_tests() {\n'
            '    let _ = 1;\n'
            '}\n'
            '\n'
            '#[cfg(test)]\n'
            'mod tests {\n'
            '    #[test]\n'
            '    fn t1() {}\n'
            '}\n'
        )
        prod, spans = strip_rust_tests_with_spans(src)
        self.assertIn("fn prod()", prod)
        self.assertNotIn("helper_only_for_tests", prod)
        self.assertNotIn("fn t1()", prod)
        # Raw string literal inside prod must stay intact through test stripping.
        self.assertIn("mod fake", prod)
        self.assertEqual(strip_rust_tests(src), prod)
        self.assertLess(prod_line_count(src, prod, spans), len(src.splitlines()))

        comment_stripped, code_only = strip_comments_and_strings(prod)
        self.assertNotIn("nested", comment_stripped)
        self.assertNotIn("mod fake", code_only)
        self.assertNotIn("if while for", code_only)


class RustDagAndCouplingTests(unittest.TestCase):
    def test_detects_cycles_layer_leaks_pure_leaves_and_file_fanout(self) -> None:
        code_map = {
            "src/main.rs": "use crate::cli::run; use crate::model::X; use crate::git::G;",
            "src/a.rs": "use crate::b::B; use crate::git::G;",
            "src/b.rs": "use crate::a::A;",
            "src/git.rs": "use crate::model::Leak;",
            "src/library/bad.rs": "use crate::web::http::Nope;",
            "src/web/views/v.rs": "use crate::web::state::AppState;",
            "src/web/state.rs": "pub struct AppState;",
            "src/web/http.rs": "pub struct Nope;",
            "src/cli/mod.rs": "use crate::web::http::Nope;",
            "src/export.rs": "use crate::web::views::v;",
            "src/model.rs": "pub struct X;",
        }
        mg = analyze_module_graph(code_map)
        self.assertEqual(mg["top_scc_count"], 1)
        self.assertEqual(mg["top_sccs"], [["a", "b"]])
        self.assertEqual(mg["web_views_to_state_or_handlers"], 1)
        # Only library -> web is illegal; main -> cli, cli -> web, export -> web are allowed.
        self.assertEqual(mg["domain_to_adapters"], 1)
        self.assertEqual(mg["domain_to_adapters_edges"], ["library -> web"])
        # Crate roots are excluded from file_fanout.
        self.assertNotIn("src/main.rs", mg["file_fanout"])
        self.assertEqual(mg["file_fanout"]["src/a.rs"], 2)

        baseline = {
            "module_graph": {
                "top_max_scc_size": 0,
                "top_scc_count": 0,
                "web_scc_count": 0,
                "manuscript_scc_count": 0,
                "library_scc_count": 0,
                "web_views_to_state_or_handlers": 0,
                "domain_to_adapters": 0,
                "pure_leaves": ["git"],
            }
        }
        failures = evaluate_module_graph(mg, baseline)
        joined = "\n".join(failures)
        self.assertIn("DAG top_scc_count", joined)
        self.assertIn("DAG web_views_to_state_or_handlers", joined)
        self.assertIn("DAG domain_to_adapters", joined)
        self.assertIn("pure_leaf `git`", joined)

    def test_fanout_ceilings_and_stale_grandfathered_entries(self) -> None:
        rust_metrics = {
            "module_graph": {
                "top_max_scc_size": 0,
                "top_scc_count": 0,
                "web_scc_count": 0,
                "manuscript_scc_count": 0,
                "library_scc_count": 0,
                "web_views_to_state_or_handlers": 0,
                "domain_to_adapters": 0,
                "top_outgoing": {},
                "file_fanout": {"src/big.rs": 14, "src/ok.rs": 5},
            },
            "functions": {},
        }
        baseline = {
            "module_graph": {},
            "coupling_ceilings": {"max_file_fanout": 12},
            "grandfathered_fanout": {"src/deleted.rs": 15},
            "function_ceilings": {"max_cognitive": 80, "max_nesting": 6},
            "grandfathered_cognitive": {},
            "grandfathered_nesting": {},
        }
        failures = evaluate_rust_metrics(rust_metrics, baseline)
        self.assertTrue(any("FANOUT: src/big.rs" in f for f in failures))
        self.assertTrue(any("STALE BASELINE (fanout): src/deleted.rs" in f for f in failures))

        # Tightening grandfathered_fanout reports slack without false slack on ceiling itself.
        metrics = {
            "file_locs": {},
            "counts": {},
            "rust_metrics": rust_metrics,
            "css_health": {},
        }
        slack = _collect_ratchet_slack(
            metrics,
            {
                "module_graph": {"top_scc_count": 0},
                "coupling_ceilings": {"max_file_fanout": 12},
                "grandfathered_fanout": {"src/big.rs": 18},
            },
        )
        self.assertEqual(slack, ["fanout src/big.rs: 14 < 18 (-4)"])

        # Updating baseline blocks unintended fanout growth unless allow_increase=True.
        _, blocked = update_rust_baseline(
            rust_metrics,
            {
                "coupling_ceilings": {"max_file_fanout": 12},
                "grandfathered_fanout": {"src/big.rs": 13},
            },
            had_existing_baseline=True,
            allow_increase=False,
        )
        self.assertTrue(any("fanout src/big.rs: 14 > previous cap 13" in b for b in blocked))


class RustMetricsTests(unittest.TestCase):
    def test_cognitive_complexity_and_nesting_scoring(self) -> None:
        src = (
            "fn f(a: bool, b: bool, c: bool) {\n"
            "    if a && b || c {\n"
            "        for x in 0..3 {\n"
            "            if x > 0 {\n"
            "                let _ = x;\n"
            "            }\n"
            "        }\n"
            "    } else if b {\n"
            "        let _ = 1;\n"
            "    }\n"
            "}\n"
        )
        _, code_only = strip_comments_and_strings(src)
        fns = analyze_functions({"src/sample.rs": code_only})
        cog, nest = fns["src/sample.rs::f"]
        # if(1) + &&(1) + ||(1) + for(2) + nested if(3) + else if(1) = 9; max nesting = 3.
        self.assertEqual(cog, 9)
        self.assertEqual(nest, 3)


class CssAndJsHealthTests(unittest.TestCase):
    def test_css_health_detects_unused_tokens_classes_far_dupes_and_loc_is_informational(
        self,
    ) -> None:
        self.assertNotIn("loc", CSS_CAP_KEYS)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "assets").mkdir(parents=True)
            (root / "src" / "web" / "views").mkdir(parents=True)
            (root / "src" / "web" / "views" / "view.rs").write_text(
                'let s = "used-cls";\n', encoding="utf-8"
            )
            filler = "\n" * 60
            (root / "assets" / "app.css").write_text(
                ":root {\n"
                "  --used-tok: #111;\n"
                "  --dead-tok: #222;\n"
                "}\n"
                ".used-cls { color: var(--used-tok) !important; }\n"
                ".dead-cls { display: block; }\n"
                f"{filler}"
                ".used-cls { opacity: 1; }\n",
                encoding="utf-8",
            )
            css = collect_css_metrics(root)
            self.assertEqual(css["unused_tokens"], 1)
            self.assertEqual(css["unused_token_list"], ["--dead-tok"])
            self.assertEqual(css["unused_classes"], 1)
            self.assertEqual(css["unused_class_list"], ["dead-cls"])
            self.assertEqual(css["far_duplicate_selectors"], 1)
            self.assertEqual(css["important_count"], 1)

            updated, blocked = update_css_baseline(
                css,
                {"css_health": {}},
                had_existing_baseline=False,
                allow_increase=False,
            )
            self.assertEqual(blocked, [])
            self.assertNotIn("loc", updated)
            # Large loc must never fail evaluate_css_metrics.
            css_ok = {
                "loc": 999999,
                "unused_tokens": 0,
                "unused_classes": 0,
                "far_duplicate_selectors": 0,
                "important_count": 0,
            }
            self.assertEqual(
                evaluate_css_metrics(
                    css_ok,
                    {
                        "css_health": {
                            "unused_tokens": 0,
                            "unused_classes": 0,
                            "far_duplicate_selectors": 0,
                            "important_count": 0,
                        }
                    },
                ),
                [],
            )

    def test_js_health_strips_comments_and_flags_unused_exports_and_globals(self) -> None:
        stripped = strip_js_comments_and_strings(
            '// window.fake = 1;\n/* window.fake2 = 2; */\nconst s = "window.fake3 = 3";\nwindow.realGlobal = 1;\n'
        )
        self.assertNotIn("fake", stripped)
        self.assertIn("window.realGlobal", stripped)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            js_dir = root / "assets" / "js"
            js_dir.mkdir(parents=True)
            (js_dir / "a.js").write_text(
                "(function () {\n"
                "  window.Autocrank.usedFn = function () {};\n"
                "  window.Autocrank.orphanFn = function () {};\n"
                "  window.leakedGlobal = 42;\n"
                "})();\n",
                encoding="utf-8",
            )
            (js_dir / "b.js").write_text(
                "(function () {\n"
                "  window.Autocrank.usedFn();\n"
                "})();\n",
                encoding="utf-8",
            )
            file_locs: dict[str, int] = {}
            raw_locs: dict[str, int] = {}
            hits: dict[str, list[str]] = {
                "duplicate_js_globals": [],
                "js_unused_exports": [],
                "js_window_globals": [],
            }
            scan_js_tree(root, file_locs, raw_locs, hits)
            self.assertTrue(any("orphanFn" in h for h in hits["js_unused_exports"]))
            self.assertFalse(any("usedFn" in h for h in hits["js_unused_exports"]))
            self.assertTrue(any("leakedGlobal" in h for h in hits["js_window_globals"]))


class RepoParityTests(unittest.TestCase):
    def test_valid_nix_tools_matches_flake_and_templates(self) -> None:
        init_src = (REPO_ROOT / "src" / "workspace" / "init.rs").read_text(encoding="utf-8")
        m_rust = re.search(
            r"pub const VALID_NIX_TOOLS:\s*&\[&str\]\s*=\s*&\[(.*?)\];",
            init_src,
            re.DOTALL,
        )
        self.assertIsNotNone(m_rust, "VALID_NIX_TOOLS not found in src/workspace/init.rs")
        rust_tools = re.findall(r'"([^"]+)"', m_rust.group(1))

        flake_src = (REPO_ROOT / "flake.nix").read_text(encoding="utf-8")
        m_flake = re.search(r"validTools\s*=\s*\[(.*?)\];", flake_src, re.DOTALL)
        self.assertIsNotNone(m_flake, "validTools not found in flake.nix")
        flake_tools = re.findall(r'"([^"]+)"', m_flake.group(1))

        self.assertEqual(
            set(rust_tools),
            set(flake_tools),
            f"VALID_NIX_TOOLS ({rust_tools}) drifted from flake.nix validTools ({flake_tools})",
        )

        tpl_flakes = sorted((REPO_ROOT / "templates").glob("*/flake.nix"))
        self.assertGreaterEqual(len(tpl_flakes), 3)
        for tpl in tpl_flakes:
            txt = tpl.read_text(encoding="utf-8")
            m_tpl = re.search(r"\btools\s*=\s*\[(.*?)\];", txt, re.DOTALL)
            if m_tpl is None:
                continue
            tpl_tools = re.findall(r'"([^"]+)"', m_tpl.group(1))
            unknown = set(tpl_tools) - set(rust_tools)
            self.assertEqual(
                unknown,
                set(),
                f"{tpl.relative_to(REPO_ROOT)} references unknown Nix tool(s): {sorted(unknown)}",
            )

    def test_live_health_baseline_json_parses_and_has_null_file_loc_caps(self) -> None:
        baseline = json.loads((REPO_ROOT / "scripts" / "health-baseline.json").read_text(encoding="utf-8"))
        self.assertEqual(
            baseline["default_ceilings"],
            {"src": None, "assets_js": None, "scripts": None},
        )
        self.assertNotIn("loc", baseline["css_health"])
        # Null file LOC caps never fail regardless of file length.
        failures = evaluate_baseline(
            {"file_locs": {"src/huge.rs": 99999, "scripts/huge.py": 99999}, "counts": {}},
            baseline,
        )
        self.assertEqual(failures, [])


if __name__ == "__main__":
    unittest.main()
