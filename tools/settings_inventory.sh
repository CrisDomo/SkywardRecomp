#!/usr/bin/env bash
# Every field of Settings (runtime/settings.h) against the menus and the code that reads it: one Markdown row each.
#   ui     the menu row(s) that change it (the first string of the opt_* call on that line; "-" none)
#   tag    R: the row carries the "Restart" tag (opt_restart_next() just before it)
#   used   files outside runtime/ui and settings.c that read it ("-" none: a setting nothing acts on)
# Usage: tools/settings_inventory.sh > inventory.md   (rerun after a menu change: diff the two outputs)
set -euo pipefail
cd "$(dirname "$0")/.."
fields=$(awk '/^typedef struct/{f=1;next} /} Settings;/{f=0} f' runtime/settings.h | sed 's://.*::; s:/\*.*::' |
    grep -oE '[A-Za-z_][A-Za-z0-9_]*(\[[^]]*\])?;' | sed -E 's/(\[.*\])?;$//')
echo '| field | ui | tag | used by |'
echo '|---|---|---|---|'
for f in $fields; do
    ui=$(grep -nE "g_settings\.$f\b" runtime/ui/*.mm | grep -E 'opt_[a-z_]+\(' || true)
    labels=$(printf '%s\n' "$ui" | grep -oE 'opt_[a-z_]+\("[^"]*"' | sed -E 's/.*\("//; s/"$//' | sort -u | paste -sd ';' - || true)
    tag=
    while IFS=: read -r file line _; do
        [ -n "$file" ] || continue
        sed -n "$((line > 3 ? line - 3 : 1)),$((line - 1))p" "$file" | grep -q 'opt_restart_next' && tag=R
    done <<< "$ui"
    used=$(grep -rlE "g_settings\.$f\b" runtime builder/crates 2>/dev/null |
        grep -vE '^runtime/(ui/|settings\.[ch])' | sed 's:^runtime/::' | sort -u | paste -sd ' ' - || true)
    echo "| $f | ${labels:--} | ${tag} | ${used:--} |"
done
