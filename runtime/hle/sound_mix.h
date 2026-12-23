#ifndef SKYWARD_SOUND_MIX_H
#define SKYWARD_SOUND_MIX_H

// The music / effects volume split (#66) and the battle music switch (#67); runtime/hle/sound_mix.c wires them to the
// game (builder/crates/sem/src/patches.rs SOUND_PLAYER_*, BATTLE_BGM_LEVEL_SITE) and the settings. Header-only, no game types:
// builder/crates/repotests/tests/ctests.rs runs it.
//
// SS's sound engine (nw4r::snd) plays every sound on one of its sound players (the SS decomp's dSndPlayerMgr_c
// PlayerIndex_e): 0 the background music, 1 the battle music, 2 the fanfares, 3-21 effects and voices. The players are
// one array; the game's own player volume controls (dSndControlPlayerVolume_c) are applied to each of them when the
// sound system starts, which is where the runtime sees them (sound_players_add). A player's index is its place in that
// array: (player - lowest) / stride.
#include <stdint.h>

enum { SOUND_PLAYERS_MAX = 64, SOUND_PLAYERS_TRUSTED = 16, SOUND_MUSIC_PLAYERS = 3 };

typedef struct {
    uint64_t p[SOUND_PLAYERS_MAX];
    int n;
    uint64_t lowest, stride;  // (0 until two players were seen)
} SoundPlayers;

static inline uint64_t sound_mix_gcd(uint64_t a, uint64_t b) {
    while (b) { uint64_t t = a % b; a = b, b = t; }
    return a;
}

static inline void sound_players_add(SoundPlayers *s, uint64_t p) {
    if (!p) return;
    for (int i = 0; i < s->n; i++)
        if (s->p[i] == p) return;
    if (s->n == SOUND_PLAYERS_MAX) return;
    s->p[s->n++] = p;
    s->lowest = s->p[0];
    for (int i = 1; i < s->n; i++)
        if (s->p[i] < s->lowest) s->lowest = s->p[i];
    s->stride = 0;
    for (int i = 0; i < s->n; i++) s->stride = sound_mix_gcd(s->stride, s->p[i] - s->lowest);
}

// The player's index, or -1 while it is unknown: a pointer that is not one of the players seen, or too few seen yet to
// be sure the lowest is player 0.
static inline int sound_player_index(const SoundPlayers *s, uint64_t p) {
    if (s->n < SOUND_PLAYERS_TRUSTED || !s->stride || p < s->lowest || (p - s->lowest) % s->stride) return -1;
    for (int i = 0; i < s->n; i++)
        if (s->p[i] == p) return (int)((p - s->lowest) / s->stride);
    return -1;
}

// The gain a sound on that player gets on top of the game's own volume: the music setting for the music players, the
// effects setting for the rest, none (1) for a player not known.
static inline float sound_player_gain(int index, float music, float effects) {
    if (index < 0) return 1.0f;
    return index < SOUND_MUSIC_PLAYERS ? music : effects;
}

// An enemy's battle music level (dSndSourceEnemy_c::checkBattleBgmRelated: how strongly it calls for battle music while
// Link is near). With battle music off, a regular enemy (its sound source named "E...") calls for none, so the stage's
// own music plays on; a boss ("B...") keeps the game's, and so do the sky stages, where the battle music only adds a
// drum to the flight theme (#67).
static inline int battle_music_level(int level, int enabled, const char *stage, const char *source_name) {
    if (enabled || !level) return level;
    if (stage && stage[0] == 'F' && stage[1] == '0' && stage[2] == '2' && (stage[3] == '0' || stage[3] == '1' || stage[3] == '3') &&
        !stage[4])
        return level;
    return source_name && source_name[0] == 'E' ? 0 : level;
}

#endif
