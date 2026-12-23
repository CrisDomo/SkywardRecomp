// The Switch button a prompt glyph stands for, by the glyph texture's name. Two readers: runtime/nvn/texpatch.c (which
// label a glyph gets) and tools/glyph_coverage.c (which glyphs the game's own Layout archives hold, and which are
// known), so the table cannot drift from the archives it is checked against.
//
// SS's glyphs are TPL textures named timg/tr_<button>_<frame>.tpl inside romfs Layout/*.arc (88x88) or 44x44 for the
// small versions of the same button (tr_rBtnSmall_00, tr_minusBtnSmall_00, ...); the frames _00.. of the sticks are
// their tilt frames, not separate buttons. A name this table does not know is a glyph the game draws but the patch
// leaves alone: tools/glyph_coverage.c lists it and fails.
//
// GLYPH_IGNORE is for the textures that are NOT a button label and must be left exactly as the game draws them. Each
// one is listed with why, from the decoded image: a wrong guess here repaints game art.
#pragma once
#include <string.h>

enum {
    GLYPH_NONE = 0,
    GLYPH_A = 1, GLYPH_B, GLYPH_X, GLYPH_Y,  // (A east, B south, X north, Y west: the Switch layout)
    GLYPH_L, GLYPH_R, GLYPH_ZL, GLYPH_ZR,
    GLYPH_PLUS, GLYPH_MINUS,
    GLYPH_RSTICK,  // (the right stick's glyph: tilt frames _00.._06)
    GLYPH_COUNT
};

// A texture that is deliberately not relabelled, with the reason (printed by the coverage tool).
static inline const char *glyph_ignored_why(const char *name) {
    if (!strncmp(name, "timg/", 5)) name += 5;
    static const struct { const char *prefix, *why; } m[] = {
        {"tr_lStick_", "the left stick icon (88x88, no label): the input it shows never changes name"},
        {"tr_cBtn_", "the Wii Nunchuk's C: the game draws it for an input the Switch pad has no button for"},
        {"tr_nunchakuBtn_", "the Nunchuk stick icon (44x44, no label)"},
        {"th_nunchakuBtn_", "the Nunchuk stick icon, small (44x44, no label)"},
        {"tr_crossBtnBasic", "the aiming reticle with d-pad arrows (112x112..176x176), not a button label"},
        {"tr_frameBtnLT", "a frame drawn behind an L/ZL label (32x32 outline)"},
        {"tr_frameLT", "a frame drawn behind an L/ZL label (outline)"},
        {"tr_btnlightL", "the button's glow (12x24)"},
        {"tr_optionsBtn", "the 'Options' title banner (1240x120), a word, not a button"},
    };
    for (unsigned i = 0; i < sizeof m / sizeof *m; i++)
        if (!strncmp(name, m[i].prefix, strlen(m[i].prefix))) return m[i].why;
    return NULL;
}

// The glyph a texture name (timg/tr_aBtn_00.tpl, or tr_aBtn_00.tpl) stands for; GLYPH_NONE for an ignored one or a
// name this table does not know. The trailing frame is not looked at; the small versions are the same button.
static inline int glyph_role_of(const char *name) {
    if (!strncmp(name, "timg/", 5)) name += 5;
    static const struct { const char *prefix; int role; } m[] = {
        {"tr_aBtn", GLYPH_A},       {"tr_bBtn", GLYPH_B},      {"tr_xBtn", GLYPH_X},      {"tr_yBtn", GLYPH_Y},
        {"tr_lBtn", GLYPH_L},       {"tr_rBtn", GLYPH_R},      {"tr_zlBtn", GLYPH_ZL},    {"tr_zrBtn", GLYPH_ZR},
        {"tr_plusBtn", GLYPH_PLUS}, {"tr_minusBtn", GLYPH_MINUS}, {"tr_rStick", GLYPH_RSTICK},
    };
    for (unsigned i = 0; i < sizeof m / sizeof *m; i++)
        if (!strncmp(name, m[i].prefix, strlen(m[i].prefix)) && !glyph_ignored_why(name)) return m[i].role;
    return GLYPH_NONE;
}

static inline const char *glyph_role_name(int role) {
    static const char *const n[] = {"none", "A", "B", "X", "Y", "L", "R", "ZL", "ZR", "Plus", "Minus", "RStick"};
    return role > 0 && role < GLYPH_COUNT ? n[role] : "none";
}
