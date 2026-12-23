// Entry of the game code library (runtime/gamelib.h), compiled into it with the generated code: the function
// tables, found by name when the app loads the library. Everything else in it stays hidden.
#include "gamelib.h"

extern const uint64_t main_fn_addrs[], sdk_fn_addrs[], main_fn_count, sdk_fn_count;
extern const GuestFn main_fn_ptrs[], sdk_fn_ptrs[];
#ifdef GAMELIB_EXTRA  // (gamebuild: a code mod's own module was generated as "extra")
extern const uint64_t extra_fn_addrs[], extra_fn_count;
extern const GuestFn extra_fn_ptrs[];
#else
static const uint64_t extra_fn_addrs[1], extra_fn_count;
static const GuestFn extra_fn_ptrs[1];
#endif
#ifdef GAMELIB_SUBSDK0  // (gamebuild: exefs/subsdk0 was present and generated)
extern const uint64_t subsdk0_fn_addrs[], subsdk0_fn_count;
extern const GuestFn subsdk0_fn_ptrs[];
#else
static const uint64_t subsdk0_fn_addrs[1], subsdk0_fn_count;
static const GuestFn subsdk0_fn_ptrs[1];
#endif
#ifdef GAMELIB_SUBSDK1  // (gamebuild: exefs/subsdk1 was present and generated)
extern const uint64_t subsdk1_fn_addrs[], subsdk1_fn_count;
extern const GuestFn subsdk1_fn_ptrs[];
#else
static const uint64_t subsdk1_fn_addrs[1], subsdk1_fn_count;
static const GuestFn subsdk1_fn_ptrs[1];
#endif

GAMELIB_EXPORT const GameLibTables *skywardgame_tables(void) {
    static const GameLibTables t = {GAMELIB_ABI,  GAMELIB_ID,   main_fn_addrs,  sdk_fn_addrs,
                                    main_fn_ptrs, sdk_fn_ptrs,  &main_fn_count, &sdk_fn_count,
                                    extra_fn_addrs, extra_fn_ptrs, &extra_fn_count,
                                    subsdk0_fn_addrs, subsdk1_fn_addrs, subsdk0_fn_ptrs, subsdk1_fn_ptrs,
                                    &subsdk0_fn_count, &subsdk1_fn_count};
    return &t;
}
