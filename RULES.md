# Rules (from the 2026-12-07 agent-text loop)

- Pruning skills/instructions: archive-move, never delete; write a manifest and recount before/after — a unit is done only when the recount matches the keep-list.
- Nested sub-skills under a kept router skill (e.g. `reverse-skill`) index as one skill: judge cuts by topmost skill dir and by harness removal notices, not raw `SKILL.md` counts.
- Default to minimal root instructions; convert every enforceable rule into a test/lint and delete the prose it replaces (see `docs/agent-text-audit.md`).
- No new Python in this repo; enforced by `tools/pyfree.sh` (CI `pyfree`), whose allowlist only shrinks.
