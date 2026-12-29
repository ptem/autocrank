# Getting started

An `autocrank` workspace is a plain git repository on disk, with no database or hosted backend. You do not need Nix, Lean, or an AI subscription to edit cards, render math, or run local checks.

## Install

On macOS, Linux, or WSL2, install the prebuilt binary (verifies `SHA256SUMS` and places `autocrank` in `~/.local/bin`):

```bash
curl -fsSL https://raw.githubusercontent.com/ptem/autocrank/main/install.sh | sh
```

You can override the install directory with `AUTOCRANK_INSTALL_DIR=/usr/local/bin` or pin a release with `AUTOCRANK_VERSION=v0.5.4`. For Nix setups, Cargo builds from source, and upgrades, see the [Config reference](./ref-config.md).

## A short worked example

Initialize a small workspace and add two linked cards, a definition and a lemma that depends on it:

```bash
autocrank init toy-proof
cd toy-proof
autocrank new-card main "Even integer" --kind definition --slug even-int
autocrank new-card main "Sum of two even integers is even" --slug even-sum --dep even-int
```

Open `threads/main/cards/even-sum.md` in your editor. Each card is TOML frontmatter followed by Markdown with LaTeX math:

```markdown
+++
title = "Sum of two even integers is even"
kind = "claim"
deps = ["even-int"]
+++

## Statement
If $a$ and $b$ are even, then $a + b$ is even.

## Proof
Write $a = 2k$ and $b = 2\ell$. Then $a + b = 2(k + \ell)$, which is even.

## Notes
Scratch remarks here stay outside the hash and are hidden from blind referees.
```

Start the local web app and open `http://127.0.0.1:8765`:

```bash
autocrank serve
```

The Board shows a two-node graph with `even-int` feeding `even-sum`. Click `even-sum` to inspect its rendered KaTeX in the Card modal.

From here, verifying `even-sum` takes three steps. First, bind a short Python falsification script in `threads/main/checks/test_even.py` by replacing the default `checks = []` line in `even-sum.md` with a `[[checks]]` entry (keeping both `checks = []` and `[[checks]]` is a TOML duplicate-key error; see [Bound checks](./workflows.md#bound-checks)):

```toml
[[checks]]
id = "test-even"
kind = "falsification"
path = "checks/test_even.py"
description = "Test sums of even integers across small bounds"
```

Run `autocrank run-check main even-sum`, then audit the proof in a fresh context with `autocrank referee run main even-sum` (or click **Copy blind referee prompt** in the Card modal's **Audit** tab and paste it into a new web chat). Once you have checked the argument yourself, record sign-off with `autocrank verify main even-sum` and check the workspace graph with `autocrank check`. Now edit `threads/main/cards/even-int.md`: because `even-sum` already holds a receipt on the old prerequisite hash, it turns `STALE` automatically.

## Optional math and PDF tools

Editing cards and browsing KaTeX proofs require no external tools. When you want PDF page rendering, Python, Sage, PARI/GP, or Lean 4 checks, run `autocrank doctor` to see what is installed:

```bash
autocrank doctor
autocrank doctor --probe   # checks live CLI auth and model catalogs (zero generation tokens)
```

`autocrank doctor` detects installed agent CLIs, `poppler-utils`, and math runners, and prints OS-specific install commands for anything missing (or the corresponding `flake.nix` tool keys in a Nix workspace).

## Running the local server

```bash
autocrank serve                 # foreground (Ctrl+C to stop)
autocrank serve --background    # background mode (prints URL, PID, log path)
autocrank serve status          # list running servers
autocrank serve stop --all      # stop all tracked servers
```

If you are joining an existing team repository rather than starting from scratch, jump straight to [Joining an existing repository](./sharing.md#joining-an-existing-repository).

## Next steps

Read [Cards and sources](./cards.md) for the four card types, everyday states, PDF excerpts, and mounted spools, or [Workflows](./workflows.md) for the daily loop and verification options. To pair with Claude Code, OpenAI Codex, or Antigravity, see [Agents](./agents.md). Nix templates, directory layout, `[runners]`, and `drivers.toml` are documented in the [Config reference](./ref-config.md).
