// The helpers in runtime/hle/ss_cheats.h: speed clamping, the shield table and the moonjump chord. No game files.
#include "hle/ss_cheats.h"
#include <assert.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

int main(void) {
    // 1.0x..2.0x, and a hand-edited nan / inf / out-of-range value is brought back into it
    assert(ss_speed(1.0f) == 1.0f && ss_speed(1.25f) == 1.25f && ss_speed(1.75f) == 1.75f && ss_speed(2.0f) == 2.0f);
    assert(ss_speed(0.1f) == 1.0f && ss_speed(-5.0f) == 1.0f && ss_speed(9.0f) == 2.0f);
    assert(ss_speed(NAN) == 1.0f && ss_speed(INFINITY) == 1.0f && ss_speed(-INFINITY) == 1.0f);

    // the community "speed game" codes: the labels map to the game's timestep constants
    assert(ss_game_speed(1.0f) == 0.5f && ss_game_speed(1.25f) == 0.75f && ss_game_speed(1.5f) == 1.0f);
    assert(ss_game_speed(1.75f) == 1.25f && ss_game_speed(2.0f) == 1.75f && ss_game_speed(9.0f) == 1.75f);
    assert(ss_game_speed(NAN) == 0.5f);

    // every shield has a word and a name; out of range gives nothing / "Unknown"
    for (int i = 0; i < SS_SHIELD_COUNT; i++) assert(ss_shield_word(i) != 0u && ss_shield_name(i)[0] != '\0');
    assert(ss_shield_word(SS_SHIELD_WOODEN) == 0x00200074u);
    assert(ss_shield_word(SS_SHIELD_FORTIFIED) == 0x00300079u);
    assert(ss_shield_word(SS_SHIELD_HYLIAN) == 0x0030007Du);
    assert(ss_shield_word(-1) == 0u && ss_shield_word(SS_SHIELD_COUNT) == 0u);
    assert(strcmp(ss_shield_name(SS_SHIELD_HYLIAN), "Hylian Shield") == 0);
    assert(strcmp(ss_shield_name(SS_SHIELD_COUNT), "Unknown") == 0);

    // moonjump needs both L and A, not either alone or a third button
    assert(!ss_moonjump(0));
    assert(!ss_moonjump(1ull << SS_BTN_A));
    assert(!ss_moonjump(1ull << SS_BTN_L));
    assert(ss_moonjump(1ull << SS_BTN_A | 1ull << SS_BTN_L));
    assert(ss_moonjump(1ull << SS_BTN_A | 1ull << SS_BTN_L | 1ull << 3));

    // issue #69: an actor-field write only goes to the actor it was made for. The Loftwing's charges are a field of
    // the bird in the actor slot it holds while flying; in the Bazaar the fortune teller fills that slot, and the
    // charge write turned his sound list pointer into a dangling one. So the slot's object must have the bird's vtable.
    {
        uint64_t slot[2] = {0x700156d6d0ull, 0};
        uint64_t base = (uint64_t)(uintptr_t)slot;
        assert(ss_actor_is(base, 0x700156d6d0ull));
        slot[0] = 0x70015edf60ull;  // (another actor in the slot: no write)
        assert(!ss_actor_is(base, 0x700156d6d0ull));
        slot[0] = 0;                // (an empty slot)
        assert(!ss_actor_is(base, 0x700156d6d0ull));
        assert(!ss_actor_is(0, 0x700156d6d0ull) && !ss_actor_is(base, 0));  // (no address / no vtable for this build)
    }

    // an actor's field: only its own bytes change, and a guest pointer in the same 8 bytes is left alone
    {
        uint64_t w[2] = {0x1122334455667788ull, 0};
        const uint64_t at = (uint64_t)(uintptr_t)w;
        assert(ss_field_set(at + 2, SS_LOFTWING_FULL, 2) && w[0] == 0x1122334400037788ull && !w[1]);
        assert(ss_field_set(at + 7, SS_SKYWARD_B, 1) && w[0] == 0x3722334400037788ull);
        assert(ss_field_set(at + 12, 0x42e00000, 4) && w[1] == 0x42e0000000000000ull);
        assert(ss_field_set(at + 2, SS_LOFTWING_FULL, 2));  // (there already)
        w[0] = 0x0000007006199380ull;  // #41 #77 #103: became 0x7000039380
        assert(!ss_field_set(at + 2, SS_LOFTWING_FULL, 2) && w[0] == 0x0000007006199380ull);
        w[0] = 0x00000070064fb880ull;  // report 210232: became 0x01200070064fb880
        assert(!ss_field_set(at + 6, SS_SKYWARD_A, 2) && w[0] == 0x00000070064fb880ull);
        assert(!ss_field_set(at + 6, 1, 4) && !ss_field_set(0, 1, 1));  // (past the 8 bytes; no address)
    }

    puts("ss_cheats: all tests passed");
    return 0;
}
