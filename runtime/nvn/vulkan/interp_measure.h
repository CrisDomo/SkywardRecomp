// LARECOMP_INTERP=measure: the present-seam experiment (docs/debug-hooks.md documents the variable; plan todo 5 is
// its first implementation). A frame-generation presenter must be able to present more window images than the game
// makes frames. In "measure" mode those extra images are the real picture again (no interpolation), so the [interp]
// line shows whether this seam carries the presents at the game's frame rate.
//
// Pure C on purpose: no Vulkan headers, so builder/crates/repotests/tests/ctests.rs compiles and runs this decision alone.
#pragma once

// Window images one game frame presents, and why when it is only one. A usable display refresh gets the real image
// and its duplicate: the 2x a maker will ask of this seam. With no usable refresh (0: the display reported none,
// or nonsense) there is no cadence to duplicate into, so the real frame goes out once and the caller logs the reason
// instead of scaling the present count by it.
static inline int interp_measure_presents(int refresh_hz, const char **reason) {
    *reason = 0;
    if (refresh_hz < 24 || refresh_hz > 480) {
        *reason = "display refresh unavailable";
        return 1;
    }
    return 2;
}
