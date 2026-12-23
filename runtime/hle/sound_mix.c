// The music / effects volume split (#66) and the battle music switch (#67): what builder/crates/sem/src/patches.rs's SOUND_PLAYER_* and
// BATTLE_BGM_LEVEL_SITE call, with the settings. The decisions are in sound_mix.h (builder/crates/repotests/tests/ctests.rs).
#include <pthread.h>
#include <stdio.h>

#include "../game_addresses.h"
#include "../hle.h"
#include "../settings.h"
#include "sound_mix.h"

static SoundPlayers g_players;  // (g_lock: the game thread adds, the sound thread reads)
static pthread_mutex_t g_lock = PTHREAD_MUTEX_INITIALIZER;

// Reboot: the next game makes its sound players again.
RT_ON_RESET(sound_mix_reset) {
    pthread_mutex_lock(&g_lock);
    g_players = (SoundPlayers){0};
    pthread_mutex_unlock(&g_lock);
}

// dSndControlPlayerVolume_c::apply just stored a sound player's volume (it runs for every player when the sound system
// starts): that player is one of the game's.
void rt_sound_player_seen(uint64_t player) {
    pthread_mutex_lock(&g_lock);
    int before = g_players.n;
    sound_players_add(&g_players, player);
    if (before < SOUND_PLAYERS_TRUSTED && g_players.n == SOUND_PLAYERS_TRUSTED)
        fprintf(stderr, "[soundmix] the game's sound players: from %llx, %llu bytes apart (music: the first %d)\n",
                (unsigned long long)g_players.lowest, (unsigned long long)g_players.stride, SOUND_MUSIC_PLAYERS);
    pthread_mutex_unlock(&g_lock);
}

// nw4r::snd::BasicSound::UpdateParam reads its player's volume into the sound's volume (every sound, every update): the
// music or effects setting on top. At 100% / 100% it is the game's own volume and nothing is looked up.
float rt_sound_player_gain(uint64_t player) {
    float music = g_settings.music_volume, effects = g_settings.effects_volume;
    if (music == 1.0f && effects == 1.0f) return 1.0f;
    pthread_mutex_lock(&g_lock);
    int index = sound_player_index(&g_players, player);
    pthread_mutex_unlock(&g_lock);
    return sound_player_gain(index, music, effects);
}

// dSndSourceEnemy_c::checkBattleBgmRelated returning its battle music level: none from a regular enemy while battle
// music is off, except while flying (sound_mix.h). source: the enemy's sound source (its name at +0x160).
int rt_battle_music_level(int level, uint64_t source) {
    if (g_settings.battle_music || !level) return level;
    const char *name = source ? *(const char *const *)(uintptr_t)(source + 0x160) : NULL;
    const char *stage = g_ga && GA(GAME_STAGE_NAME) ? (const char *)(uintptr_t)GA(GAME_STAGE_NAME) : NULL;
    return battle_music_level(level, 0, stage, name);
}
