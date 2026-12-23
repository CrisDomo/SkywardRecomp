// Free camera's stick decision (issues #76, #91): which right-stick input turns the camera — L synthesized on — and
// which stays a sword action. Header-only C with no runtime dependency, so tools/test_freecam.c runs it headless.
//
// The game reads the right stick two ways: with L held it pans the camera, without it the stick is the sword. Free
// camera synthesizes L so a stick deflection pans the camera without holding L. What used to be a strength threshold
// (|stick| > 8000) left every smaller deflection unsynthesized — the game read them as a raw right stick, a sword
// swing — and it read a motion swing's right-stick flick, which is a sword action, as camera when it was strong
// enough. The decision now is: any deflection that survived the stick's own deadzone turns the camera, and a frame
// that carries a gyro flick (or a withheld L / ZR / ZL / R, or the mouse's own sword output) never does.
#pragma once
#include <stdbool.h>
#include <stdint.h>

// synth_off: L held (withheld), ZR / ZL / R held, or the mouse's sword output (its flick and aim pass as they are).
// flicking: this frame carries a gyro swing's right-stick flick (motion controls on, inside the flick window).
// mouse_cam: the mouse's camera is live (its own hook turns the camera; L is synthesized for it).
// stick_rx / stick_ry: the controller's (and keyboard's emulated) right stick after its deadzone; 0 at rest.
static inline bool freecam_camera(bool synth_off, bool flicking, bool mouse_cam, int32_t stick_rx, int32_t stick_ry) {
    return !synth_off && !flicking && (mouse_cam || stick_rx || stick_ry);
}
