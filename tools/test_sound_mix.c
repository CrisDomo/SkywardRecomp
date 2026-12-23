// runtime/hle/sound_mix.h: the music / effects volume split (#66) and the battle music switch (#67). No game files.
#include <stdio.h>
#include <string.h>

#include "hle/sound_mix.h"

static int ok = 1;
#define CHECK(c, ...) do { if (!(c)) { printf("FAIL line %d: ", __LINE__); printf(__VA_ARGS__); printf("\n"); ok = 0; } } while (0)

int main(void) {
    // The game's 22 sound players are one array (stride 0x1a8 here); each is seen when its volume control applies.
    // Until most of them were seen the index is unknown (-1): no gain then, rather than a wrong one.
    SoundPlayers sp;
    memset(&sp, 0, sizeof sp);
    const uint64_t base = 0x7004000000ull, stride = 0x1a8;
    CHECK(sound_player_index(&sp, base) == -1, "index before anything was seen");
    int order[22] = {5, 17, 0, 9, 21, 1, 3, 12, 2, 8, 20, 4, 6, 7, 10, 11, 13, 14, 15, 16, 18, 19};
    for (int i = 0; i < 10; i++) sound_players_add(&sp, base + order[i] * stride);
    CHECK(sound_player_index(&sp, base + 2 * stride) == -1, "index trusted with only 10 of 22 players seen");
    for (int i = 10; i < 22; i++) sound_players_add(&sp, base + order[i] * stride);
    sound_players_add(&sp, base + 5 * stride);  // (seen again: no duplicate)
    CHECK(sp.n == 22, "%d players kept", sp.n);
    for (int i = 0; i < 22; i++) CHECK(sound_player_index(&sp, base + i * stride) == i, "player %d", i);
    CHECK(sound_player_index(&sp, base + 3) == -1, "a pointer inside a player");
    CHECK(sound_player_index(&sp, base + 40 * stride) == -1, "a pointer past the players");

    // Music: the BGM, battle BGM and fanfare players (0-2); every other player is effects.
    CHECK(sound_player_gain(0, 0.5f, 0.25f) == 0.5f && sound_player_gain(1, 0.5f, 0.25f) == 0.5f &&
          sound_player_gain(2, 0.5f, 0.25f) == 0.5f, "music players");
    CHECK(sound_player_gain(3, 0.5f, 0.25f) == 0.25f && sound_player_gain(21, 0.5f, 0.25f) == 0.25f, "effects players");
    CHECK(sound_player_gain(-1, 0.5f, 0.25f) == 1.0f, "an unknown player keeps the game's volume");

    // Battle music: on, the game's level; off, a regular enemy ("E...") adds none, a boss ("B...") still does, and in
    // the sky stages (F020, F021, F023: flying, where battle music only adds a drum to the flight theme) the game's.
    CHECK(battle_music_level(3, 1, "F000", "EBfish") == 3, "on");
    CHECK(battle_music_level(3, 0, "F000", "EBfish") == 0, "off, enemy");
    CHECK(battle_music_level(3, 0, "D100", "BAsura") == 3, "off, boss");
    CHECK(battle_music_level(3, 0, "F020", "EKs") == 3 && battle_music_level(3, 0, "F023", "EKs") == 3 &&
          battle_music_level(3, 0, "F021", "EKs") == 3, "off, flying");
    CHECK(battle_music_level(3, 0, "F0200", "EKs") == 0 && battle_music_level(3, 0, "F02", "EKs") == 0,
          "off, a stage that only starts like a sky stage");
    CHECK(battle_music_level(3, 0, NULL, "EBfish") == 0 && battle_music_level(3, 0, "F000", NULL) == 3,
          "off, no stage name / no source name");
    CHECK(battle_music_level(0, 0, "F000", "EBfish") == 0, "no level stays none");

    printf(ok ? "sound mix: all checks passed\n" : "FAILED\n");
    return ok ? 0 : 1;
}
