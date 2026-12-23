/* Game-free check of the glyph table (runtime/nvn/glyph_roles.h): which texture name is which button, which ones are
 * deliberately left alone (and why), and that a name outside the table is reported instead of guessed. No game files. */
#include <assert.h>
#include <stdio.h>

#include "../runtime/nvn/glyph_roles.h"

int main(void) {
    // The Switch buttons of SS's button archive, by their texture names.
    assert(glyph_role_of("timg/tr_aBtn_00.tpl") == GLYPH_A);
    assert(glyph_role_of("timg/tr_bBtn_03.tpl") == GLYPH_B);
    assert(glyph_role_of("timg/tr_xBtn_01.tpl") == GLYPH_X);
    assert(glyph_role_of("timg/tr_yBtn_00.tpl") == GLYPH_Y);
    assert(glyph_role_of("timg/tr_lBtn_00.tpl") == GLYPH_L);
    assert(glyph_role_of("timg/tr_rBtn_00.tpl") == GLYPH_R);
    assert(glyph_role_of("timg/tr_zlBtn_01.tpl") == GLYPH_ZL);
    assert(glyph_role_of("timg/tr_zrBtn_01.tpl") == GLYPH_ZR);
    assert(glyph_role_of("timg/tr_plusBtn_00.tpl") == GLYPH_PLUS);
    assert(glyph_role_of("timg/tr_minusBtn_00.tpl") == GLYPH_MINUS);
    assert(glyph_role_of("timg/tr_rStick_03.tpl") == GLYPH_RSTICK);  // (a tilt frame of the same stick)
    // Small versions (44x44 instead of 88x88) are the same button, and must not fall out of the table.
    assert(glyph_role_of("timg/tr_rBtnSmall_00.tpl") == GLYPH_R);
    assert(glyph_role_of("timg/tr_zrBtnSmall_00.tpl") == GLYPH_ZR);
    assert(glyph_role_of("timg/tr_minusBtnSmall_00.tpl") == GLYPH_MINUS);
    // The plain name, without the timg/ folder.
    assert(glyph_role_of("tr_aBtn_00") == GLYPH_A);

    // Deliberately left exactly as the game draws them: each says why (a wrong guess repaints game art).
    static const char *const ignored[] = {"timg/tr_cBtn_00.tpl",  "timg/tr_lStick_00.tpl", "timg/tr_nunchakuBtn_00.tpl",
                                          "timg/th_nunchakuBtn_00.tpl", "timg/tr_crossBtnBasicT_00.tpl",
                                          "timg/tr_frameBtnLT_03.tpl", "timg/tr_btnlightL_00.tpl",
                                          "timg/tr_optionsBtn_00.tpl"};
    for (unsigned i = 0; i < sizeof ignored / sizeof *ignored; i++) {
        assert(glyph_role_of(ignored[i]) == GLYPH_NONE);
        assert(glyph_ignored_why(ignored[i]) != NULL);
    }

    // A decorative texture is not a glyph, and is not claimed to be one (no entry, no reason).
    assert(glyph_role_of("timg/tr_bugIcon_04.tpl") == GLYPH_NONE);
    assert(glyph_ignored_why("timg/tr_bugIcon_04.tpl") == NULL);
    // So is a name the table does not know: the coverage tool reports it (UNKNOWN) instead of this table guessing.
    assert(glyph_role_of("timg/tr_newBtn_99.tpl") == GLYPH_NONE);
    assert(glyph_ignored_why("timg/tr_newBtn_99.tpl") == NULL);

    // Every role prints a name.
    for (int r = GLYPH_A; r < GLYPH_COUNT; r++) assert(glyph_role_name(r)[0] != 'n' || glyph_role_name(r)[1] != 'o');

    printf("glyph roles: ok\n");
    return 0;
}
