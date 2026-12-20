// SS 1.0.0's tables: runtime-only addresses and code limits. Real SS names are added only with the feature that uses them.
// Changes here rebuild the host runtime without invalidating generated game code.
// An X-macro list (no include guard): included with GA_ADDR(name, value) defined (runtime/game_addresses.h).

// SS 1.0.0: dScGame_c::sInstance (main BSS), the game scene's pointer: written when the scene is created (main+0xdf3b38) and
// cleared when it is destroyed (main+0xdf3d2c, main+0xdf9d2c), so non-zero from a loaded file until the return to the title
// (runtime/hle/warp.c game_in_play). Found from the state name "dScGame_c::StateID_Stanby" to the scene's creator. For the
// other build tools/version_map.py keeps a BSS address when both builds' BSS match; test_game_addresses.py --game checks it.
GA_ADDR(GAME_SCENE_PTR,                   0x700192fb58)

// SS HD cheat RAM (runtime/ui/cheats.mm, Issue #23): the public Switch catalog's fields, checked inside the main
// program's BSS in both builds. The chunks are the game's own save state: a save load overwrites them.
GA_ADDR(SS_RAM_HEARTS_CUR,                0x7005af005a)
GA_ADDR(SS_RAM_HEARTS_MAX,                0x7005af0054)
GA_ADDR(SS_RAM_RUPEES,                    0x7005aeb7b2)
GA_ADDR(SS_RAM_TYCOON_WALLET,             0x7005aeb742)
GA_ADDR(SS_RAM_STAMINA,                   0x7006244b58)
GA_ADDR(SS_RAM_SHIELD_SLOT,               0x7005aeb51c)
GA_ADDR(SS_RAM_LOFTWING_A,                0x7006186b32)
GA_ADDR(SS_RAM_LOFTWING_B,                0x700619936a)
GA_ADDR(SS_RAM_MOONJUMP_Y,                0x700623e86c)
GA_ADDR(SS_RAM_SKYWARD_A,                 0x7006244a9e)
GA_ADDR(SS_RAM_SKYWARD_B,                 0x7006244a37)
GA_ADDR(SS_RAM_SKYWARD_C,                 0x700623eac6)

// Arabic writer batch and HD button placement
GA_ADDR(AR_QUAD_COUNT,                0x7002c8a740)
GA_ADDR(AR_BUTTON_MANAGER,            0x700183ac48)

// SS 1.0.0: dLightEnv_c::currentSpf (main bss), the stage palette the game blends by time of day and area, just before
// the stage's 20 palettes copied from palette/palette.spf (ReShade's skyward_palette source:
// runtime/nvn/vulkan/reshade/fx_runtime.cpp). Not mapped to 1.0.1 yet (no copy of that build to check it on): 0 there
// turns the source off.
GA_ADDR(SS_LIGHT_ENV_CUR_SPF,             0x70018346b8)
