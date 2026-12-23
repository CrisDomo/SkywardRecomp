#pragma once
#include <stdbool.h>
#include <stddef.h>
#ifdef __cplusplus
extern "C" {
#endif
typedef struct BuildCache BuildCache;
// Holds an exclusive OS lock until closed. Inputs are hashed, never identified by timestamps alone.
BuildCache *build_cache_open(const char *game_dir, const char *spec, const char *const *inputs, int n, char *why,
                             size_t cap);
// The headers a C unit compiles against (cpu.h, simd.h, ..., the shim headers): their digests join the source hash of
// .c units only, so a header edit recompiles the shim / cold chunks and leaves every .ll unit's object alone.
void build_cache_c_headers(BuildCache *cache, const char *const *files, int n);
// Generator/input changes retain compiled objects and invalidate only generated source receipts.
bool build_cache_prepare_generation(BuildCache *cache, const char *spec, const char *const *inputs, int n,
                                     char *why, size_t cap);
void build_cache_close(BuildCache *cache);
// Leave the in-progress marker on cancellation/crash, but clear it for a reported build failure.
void build_cache_failed(BuildCache *cache);
bool build_cache_resumable(const char *game_dir);
// Anything Clear would remove (a .gamebuild beyond its lock/owner, or an old .zigcache). Never creates the folder.
bool build_cache_present(const char *game_dir);
// Explicit user cleanup; takes the same lock and keeps the installed library and game data.
bool build_cache_clear(const char *game_dir, char *why, size_t cap);
// Explicit user rebuild: the installed library's .id goes, so the next setup regenerates and relinks it. Objects and
// receipts stay (each is still checked against its regenerated source); the old library stays until replaced.
bool build_cache_rebuild(const char *game_dir, char *why, size_t cap);
bool build_cache_generation(BuildCache *cache, const char *module, int *chunks);
// The .ll unit count recorded by the generation receipt (0 for a receipt with no .ll lines).
// Pair with build_cache_generation, which validates the receipt (including the .ll digests) first.
bool build_cache_generation_ll(BuildCache *cache, const char *module, int *ll_chunks);
bool build_cache_save_generation(BuildCache *cache, const char *module, int chunks, char *why, size_t cap);
// -1: source unavailable, 0: compile needed, 1: validated completed object. Always fills source_hash on success.
int build_cache_object(BuildCache *cache, const char *stem, const char *source, char source_hash[65]);
// The generated units of the last published build, when generating again would give the same ones: the generator, its
// inputs, the compilers, the flags and the C headers are the same, and every object is intact. Fills *stems (free() it)
// and returns how many; 0: generate. Call it after build_cache_prepare_generation.
int build_cache_published_units(BuildCache *cache, char (**stems)[64]);
// Records them, once the library is published.
void build_cache_record_units(BuildCache *cache, const char (*stems)[64], int n);
bool build_cache_save_object(BuildCache *cache, const char *stem, const char *source, const char *source_hash,
                             char *why, size_t cap);
// Publishes <name>.tmp with its .id, preserving the old pair on failure. Success keeps only objects and receipts.
bool build_cache_publish(BuildCache *cache, const char *name, const char *runtime_id, char *why,
                         size_t cap);
#ifdef __cplusplus
}
#endif
