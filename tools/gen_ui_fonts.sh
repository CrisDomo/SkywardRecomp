#!/usr/bin/env bash
# The start screen's and the in-game menu's own fonts, embedded in the executable (runtime/ui/launcher.mm, menu.mm), so
# their face and icons don't depend on files next to it: a moved or copied app, or a package missing one, still has them.
# Needs xxd. Usage: tools/gen_ui_fonts.sh [out.h]   (default: the committed runtime/ui/assets/fonts_data.h)
set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:-runtime/ui/assets/fonts_data.h}

embed() {  # C name, font file: an inline array (C++17), so the two UI sources that include it share one copy
    xxd -i -n "$1" "$2" | sed -e 's/^unsigned char /inline unsigned char /' -e '/^unsigned int .*_len = /d'
}
{
    echo '#pragma once'
    echo '// Bundled UI fonts. Regenerate with: tools/gen_ui_fonts.sh'
    echo '//   kUiBaloo2  Baloo 2 SemiBold, OFL (third_party/fonts/Baloo2/OFL.txt)'
    echo '//   kUiIcons   Material Design Icons subset, U+E000..U+E00D (third_party/fonts/MaterialDesignIcons/LICENSE)'
    embed kUiBaloo2 third_party/fonts/Baloo2/Baloo2-SemiBold.ttf
    embed kUiIcons third_party/fonts/MaterialDesignIcons/materialdesignicons-subset.ttf
} > "$out"
