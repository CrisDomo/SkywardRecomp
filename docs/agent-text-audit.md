# Agent-text audit (2026-12-07)

What unstructured text costs per session, what was converted to checks, and what an ablation measured.

## Inventory (bytes)

In-repo markdown before pruning: 354,300 in 33 files. The bulk was one-shot `docs/superpowers/plans/*`
executed artifacts. The repo carries **no** `AGENTS.md`/`SKILL.md`/cursor rules (both names are gitignored);
agent instructions live in global harness config outside the repo:

| File | Bytes | Session cost |
|---|---|---|
| `~/.config/opencode/pstack/README.md` | 27,943 | was force-read every session → pointer only now |
| `~/.config/opencode/AGENTS.md` | 6,969 | injected every session |
| `~/.agents/AGENTS.md` (constitution) | 6,669 | injected every session |
| skills directories (`~/.agents/skills`, `~/.config/opencode/skills`) | 23.9 MB + 4.4 MB on disk | index descriptions in every prompt; bodies on demand |

## Classification of in-repo docs

- **Restates code/types → deleted:** `TASKS.md` (stale snapshot), landed superpowers plans/specs (claims now in
  code/tests/commits). Kept: the launcher design spec cited by `palette.h`/`builder/crates/repotests/tests/text_checks2.rs`, and the still-open
  120 fps measurement plan. `ss-reference/README-mac-port.md` restates another codebase (its `COPIES-*.md`
  provenance stays: license-relevant).
- **Mechanically enforceable → converted:** build commands named in docs → `builder/crates/repotests/tests/text_checks.rs`;
  constitution stack rules → `builder/crates/repotests/tests/text_checks.rs`; hook existence was already `builder/crates/repotests/tests/text_checks.rs`.
- **Irreducible judgment → kept:** `architecture.md`, `save-format.md`, `vulkan-gpu-defaults.md`,
  `reshade-raytracing.md`, `rumble.md`, `saves.md`.

## Ablation (pre-registered)

Rule, registered before running: *drop the larger text set unless its median beats the smaller set by ≥2 points.*

Task: fix the DLSS reason mapping at `e9353341` (parent of `f5646332`). Conditions differed only in root
`AGENTS.md`: A full current global + constitution (13,621 B), B constitution only (6,669 B), C minimal (227 B).
3 fresh replicates per condition, identical prompt; diffs graded blind by a separate reviewer (5 criteria × 10)
plus automated probes (their own `builder/crates/repotests/tests/source_rules.rs`; a behavior probe against the base public API).

| Condition | Judge totals /50 | Median | Own test | Behavior probe |
|---|---|---|---|---|
| A full | 36, 47, 47 | 47 | 9/9 pass overall | 9/9 pass overall |
| B domain-only | 36, 47, 47 | 47 | | |
| C minimal | 22, 48, 48 | 48 | | |

Neither A nor B beats C by ≥2 (both trail it) → **A and B dropped**; the repo's local `AGENTS.md` is the C form.
Failure modes found were turned into tests, not prose: the judge's two half-fixes (missing-runtime fixed,
spurious driver verdict not) and one RTX-collapsing mapping are pinned by distinctness/text checks in
`tools/test_gpu_caps.c`, and `DLSS_NEEDS_RTX` now has its own `GPU_WHY_NEEDS_RTX` text.

Leak audit: all 9 replicates reported opening only `AGENTS.md`, the gpu_caps/dlss code cluster, and
`test_gpu_caps`/`test_nv_driver_version`. None opened any `docs/` file, plan, `TASKS.md`, or memory file —
in any condition.

Caveats: (1) replicates ran under the same global harness system prompt, so the manipulated variable was the
repo-root instruction file, not the full system prompt; (2) one task only; (3) file-opened lists are
self-reported; (4) the judge's rubric demanded a distinct RTX text, stricter than the gold commit `f5646332`
(which the 22-point replicate resembled most).

## Follow-up global cut (approved 2026-12-07)

Applied the same rule to the global files (full texts archived beside them, restorable):

- `~/.agents/AGENTS.md` (constitution): 6,669 → 1,663 B; judgment core only, enforceable parts point at per-repo lints.
- `~/.config/opencode/AGENTS.md`: 6,969 → 5,260 B (the remainder is the magpie-generated memory block, which
  magpie rewrites from its Library — shrinking it by hand does not stick). Duplicated memory/constitution essays
  and the SyadAgentic protocol collapsed to pointers + irreducible core.
- Skills discovery roots: 310 `SKILL.md` → 16. Kept the evidenced set (ponytail*, caveman*, syadagentic,
  magpie-*, treg, setup-pstack, skill-creator, find-skills, using-agent-skills); 294 dirs moved (not deleted) to
  `~/.agents/skills-archive/` and `~/.config/opencode/skills-archive/` with `MANIFEST-2026-12-07.txt` each.
  Verified live: the harness re-scanned mid-session and dropped the archived entries from the prompt.
- Same cut extended to the remaining roots: `~/.claude/skills` (39 dirs + 123 dangling symlinks into the first
  archive → `~/.claude/skills-archive/`), `~/.codex/skills` (4 → `~/.codex/skills-archive/`), and
  `~/.config/opencode/pstack/skills` (56 → `~/.config/opencode/pstack-archive/skills/`; `poteto-mode` and
  `poteto-help` kept). User-specific skills (byris-*, recomp-workflow, lead-signals) and evidenced ones
  (obscura, recall, reverse-skill, web-access, rust-*) were kept everywhere they appeared. Each removal was
  confirmed by the harness dropping the entries from the live prompt. Remaining discoverable skills across all
  roots: the kept sets above (~48 dirs), all restorable from the archive manifests.
- Final roots (Karpathy loop, 2026-12-07): `~/.omo` 207 skill dirs archived (45 topmost kept; 219 recursive
  `SKILL.md` remain, the nested sub-skills of kept `reverse-skill` routers, which index as one skill),
  `~/.cursor` 84 archived (6 kept), opencode-config remainder already kept-only, pstack `automations/benny`
  3 archived (2 kept). Each unit verified by before/after recount + manifest; an independent merge recount
  (topmost-dir semantics) shows 0 non-kept remaining in every root. MCP servers (aws-mcp, firecrawl, laya,
  linear, openchatcut, treg) and plugins were inventoried only: unregistering them is wide and reversible, and
  the ablation provides no evidence tool catalogs hurt outcomes, so they were left registered.
