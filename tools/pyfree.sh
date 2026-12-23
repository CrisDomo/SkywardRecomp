#!/usr/bin/env bash
# The repo is going Python-free (docs/python-audit.md). This ratchet fails when:
#   - a tracked Python file (*.py, or a python shebang) is not in tools/pyfree.allow, or an allowed one is gone
#     (the list only shrinks: delete its line in the same commit);
#   - the count of lines outside Python files and docs that run or name Python (python, *.py, pip install, venv)
#     goes up, or goes down without the `refs` line being lowered to match.
# `tools/pyfree.sh --shrink` rewrites tools/pyfree.allow to the current state, and refuses if anything grew.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
allow=tools/pyfree.allow
pattern='\bpython[0-9.]*\b|\.py\b|\bpip3? install\b|\bvenv\b'

current_files() {
  { git ls-files '*.py'; git grep -lI '^#!.*python' -- ':!*.py' || true; } | sort -u
}
current_refs() {
  git grep -hIE "$pattern" -- ':!*.py' ':!*.md' ':!docs/**' ':!tools/pyfree.sh' ':!tools/pyfree.allow' | wc -l
}

files=$(current_files)
refs=$(current_refs)
allowed=$( { grep -v "^#" "$allow" || true; } | sed "/^$/d" | sort -u)
max_refs=$(sed -n 's/^# refs \([0-9]*\)$/\1/p' "$allow")
added=$(comm -23 <(echo "$files") <(echo "$allowed") | sed '/^$/d')
gone=$(comm -13 <(echo "$files") <(echo "$allowed") | sed '/^$/d')

if [ "${1:-}" = "--shrink" ]; then
  if [ -n "$added" ] || [ "$refs" -gt "$max_refs" ]; then
    echo "pyfree: refusing --shrink, Python grew (new files: $(echo "$added" | sed "/^$/d" | wc -l); refs $refs > $max_refs)" >&2
    exit 1
  fi
  { echo "# Python files still in the repo. This list only shrinks: no new Python (CONTRIBUTING.md)."
    echo "# refs $refs"
    echo "$files"; } > "$allow"
  echo "pyfree: $allow now lists $(echo "$files" | sed '/^$/d' | wc -l) files, refs $refs"
  exit 0
fi

fail=0
if [ -n "$added" ]; then
  echo "pyfree: new Python is not allowed in this repo (write it in Rust, or bash for glue):" >&2
  echo "$added" | sed "s/^/  /" | head -20 >&2; fail=1
fi
if [ -n "$gone" ]; then
  echo "pyfree: deleted Python still listed; run tools/pyfree.sh --shrink:" >&2
  echo "$gone" | sed "s/^/  /" | head -20 >&2; fail=1
fi
if [ "$refs" -gt "$max_refs" ]; then
  echo "pyfree: $refs lines run or name Python, more than $max_refs. New lines that do:" >&2
  echo "  see: git diff origin/development -U0 | grep -E '$pattern'" >&2; fail=1
elif [ "$refs" -lt "$max_refs" ]; then
  echo "pyfree: Python references dropped to $refs (from $max_refs); run tools/pyfree.sh --shrink" >&2; fail=1
fi
[ "$fail" = 0 ] && echo "pyfree: ok ($(echo "$files" | sed '/^$/d' | wc -l) Python files left, $refs references)"
exit "$fail"
