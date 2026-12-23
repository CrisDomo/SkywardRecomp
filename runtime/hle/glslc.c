// glslc, NVIDIA's shader compiler, is the game's own subsdk0. The game's shaders come compiled in its files; it only
// calls the compiler for a combination of material and vertex layout that they don't have, and an object without a
// shader is not drawn. The game itself never needs one, but mods do: Squidward Sword's body, Rathalos Armor's helmet,
// Twilight Princess Link's clothes. So the guest's compiler runs (runtime/loader.c resolve), and its NVN binary goes
// through the host's translator like any other.
// These stand in for it only where the player's files or game code library have no subsdk0: such objects stay invisible.
#include "../hle.h"
#include "../rt.h"

HLE_FUNC("glslcInitialize", glslc_initialize) { c->x[0] = 0; }
HLE_FUNC("glslcSetAllocator", glslc_set_allocator) { (void)c; }
HLE_FUNC("glslcCompile", glslc_compile) {
    static bool told;
    if (!told) LOG("[glslc] a mod needs a shader the game doesn't have, and there is no subsdk0 to compile it: some of its parts won't be drawn\n");
    told = true;
    c->x[0] = 0;
}
