// The frame-generation scheduler's pure rules, without a GPU (plan todo 10; compiled by builder/crates/repotests/tests/ctests.rs
// with -DFRAMEGEN_SCHED_PURE_ONLY): Off makes nothing, Fixed(3) makes two frames per real one, the maker's cap and the
// image budget clamp a request with their reason, Auto degrades to Off when the display has no headroom, the idle
// release happens at exactly 120 presents, no made frame is ever planned without its real frame, and a mode, refresh,
// re-present or dynamic-resolution transition records none.
#include "../runtime/nvn/vulkan/framegen_sched.h"

#include <stdio.h>
#include <string.h>

static int failures;
static const char *case_name = "";

#define CASE(name) do { case_name = (name); } while (0)
#define CHECK(cond, ...)                                                                   \
    do {                                                                                   \
        if (!(cond)) {                                                                     \
            printf("FAIL %s: ", case_name);                                                \
            printf(__VA_ARGS__);                                                           \
            printf("\n");                                                                  \
            failures++;                                                                    \
        }                                                                                  \
    } while (0)

static FrameGenRequest req(int setting, int cap, int budget, int game_hz, int display_hz, bool blocked) {
    FrameGenRequest r = {.setting = setting,
                         .maker_cap = cap,
                         .image_budget = budget,
                         .game_hz = game_hz,
                         .display_hz = display_hz,
                         .blocked = blocked};
    return r;
}

// (a compound literal cannot be built from a returned struct: take the address of a local copy)
static FrameGenPlan plan_of(FrameGenState *st, FrameGenRequest r) { return framegen_plan(st, &r); }

int main(void) {
    // Off: the player's choice, nothing made, no reason line.
    CASE("off makes no frames");
    {
        FrameGenState st;
        framegen_state_init(&st);
        FrameGenPlan p = plan_of(&st, req(FRAMEGEN_SETTING_OFF, 8, 8, 60, 144, false));
        CHECK(!p.active && !p.enabled && p.made == 0, "Off: active %d enabled %d made %d", p.active, p.enabled, p.made);
        CHECK(p.why == NULL, "Off: unexpected reason '%s'", p.why ? p.why : "");
    }

    // Fixed(3): the real frame and two made ones (three window images).
    CASE("fixed 3 makes two frames");
    {
        FrameGenState st;
        framegen_state_init(&st);
        FrameGenPlan p = plan_of(&st, req(3, 8, FRAMEGEN_IMAGE_BUDGET, 60, 60, false));
        CHECK(p.active && p.enabled, "Fixed(3): not active/enabled");
        CHECK(p.multiplier == 3 && p.made == 2, "Fixed(3): multiplier %d made %d (want 3 / 2)", p.multiplier, p.made);
        CHECK(!p.reset, "Fixed(3): first frame must not reset");
        CHECK(p.why == NULL, "Fixed(3): unexpected reason '%s'", p.why ? p.why : "");
    }

    // A requested 8x on a maker whose maximum is 2x: clamped, with the maker's reason.
    CASE("8x clamps to the maker cap");
    {
        FrameGenState st;
        framegen_state_init(&st);
        FrameGenPlan p = plan_of(&st, req(8, 2, FRAMEGEN_IMAGE_BUDGET, 60, 240, false));
        CHECK(p.multiplier == 2 && p.made == 1, "maker cap: multiplier %d made %d (want 2 / 1)", p.multiplier, p.made);
        CHECK(p.why && strstr(p.why, "maker's maximum"), "maker cap: reason '%s'", p.why ? p.why : "");
    }

    // A requested 8x with an image budget of four window images: clamped to the budget, with its reason.
    CASE("8x clamps to the image budget");
    {
        FrameGenState st;
        framegen_state_init(&st);
        FrameGenPlan p = plan_of(&st, req(8, 8, 4, 60, 240, false));
        CHECK(p.multiplier == 4 && p.made == 3, "image budget: multiplier %d made %d (want 4 / 3)", p.multiplier, p.made);
        CHECK(p.why && strstr(p.why, "image budget"), "image budget: reason '%s'", p.why ? p.why : "");
    }

    // Auto on a 60 Hz display: no headroom over the game's own 60, so Off with the reason a 60 Hz player sees.
    CASE("auto degrades to off without headroom");
    {
        FrameGenState st;
        framegen_state_init(&st);
        FrameGenPlan p = plan_of(&st, req(FRAMEGEN_SETTING_AUTO, 8, 8, 60, 60, false));
        CHECK(!p.active && !p.enabled && p.made == 0, "auto 60: active %d enabled %d made %d", p.active, p.enabled,
              p.made);
        CHECK(p.why && strstr(p.why, "refresh headroom"), "auto 60: reason '%s'", p.why ? p.why : "");
    }

    // Auto on a 144 Hz display: two window images fit (made = 1); on 200 Hz, three (made = 2); on 240 Hz, four
    // (made = 3). Separate states: a change of refresh is a reset frame (the scanout case below).
    CASE("auto uses the display headroom");
    {
        FrameGenState s144, s200, s240;
        framegen_state_init(&s144), framegen_state_init(&s200), framegen_state_init(&s240);
        FrameGenPlan p = plan_of(&s144, req(FRAMEGEN_SETTING_AUTO, 8, 8, 60, 144, false));
        CHECK(p.active && p.multiplier == 2 && p.made == 1, "auto 144: multiplier %d made %d (want 2 / 1)", p.multiplier,
              p.made);
        FrameGenPlan q = plan_of(&s200, req(FRAMEGEN_SETTING_AUTO, 8, 8, 60, 200, false));
        CHECK(q.active && q.multiplier == 3 && q.made == 2, "auto 200: multiplier %d made %d (want 3 / 2)", q.multiplier,
              q.made);
        FrameGenPlan r = plan_of(&s240, req(FRAMEGEN_SETTING_AUTO, 8, 8, 60, 240, false));
        CHECK(r.active && r.multiplier == 4 && r.made == 3, "auto 240: multiplier %d made %d (want 4 / 3)", r.multiplier,
              r.made);
        // Rounded down: the present cadence never passes the display's refresh (90 on 144 Hz stays off, 90 on 240 is 2x)
        FrameGenState s90a, s90b, s120;
        framegen_state_init(&s90a), framegen_state_init(&s90b), framegen_state_init(&s120);
        FrameGenPlan a = plan_of(&s90a, req(FRAMEGEN_SETTING_AUTO, 8, 8, 90, 144, false));
        CHECK(!a.active && a.multiplier == 1, "auto 90 on 144: multiplier %d (want 1)", a.multiplier);
        FrameGenPlan b = plan_of(&s90b, req(FRAMEGEN_SETTING_AUTO, 8, 8, 90, 240, false));
        CHECK(b.active && b.multiplier == 2 && b.made == 1, "auto 90 on 240: multiplier %d made %d (want 2 / 1)",
              b.multiplier, b.made);
        FrameGenPlan c = plan_of(&s120, req(FRAMEGEN_SETTING_AUTO, 8, 8, 120, 240, false));
        CHECK(c.active && c.multiplier == 2 && c.made == 1, "auto 120 on 240: multiplier %d made %d (want 2 / 1)",
              c.multiplier, c.made);
    }

    // The idle release: 119 presents off is not enough, the 120th is; a recorded present starts the count again.
    CASE("idle release at exactly 120 presents");
    {
        FrameGenIdle idle;
        framegen_idle_init(&idle);
        idle.has_images = true;
        for (int i = 0; i < FRAMEGEN_IDLE_PRESENTS - 1; i++) {
            framegen_idle_step(&idle, false, false);
            CHECK(!framegen_idle_release_due(&idle), "released early at present %d", i + 1);
        }
        framegen_idle_step(&idle, false, false);
        CHECK(idle.off == FRAMEGEN_IDLE_PRESENTS, "off count %u (want %d)", idle.off, FRAMEGEN_IDLE_PRESENTS);
        CHECK(framegen_idle_release_due(&idle), "not released at %d presents", FRAMEGEN_IDLE_PRESENTS);
        framegen_idle_step(&idle, true, false);  // on again: the images are the run's
        CHECK(idle.off == 0 && !framegen_idle_release_due(&idle), "an on present did not restart the count");
        framegen_idle_step(&idle, false, true);  // recorded made frames: also on
        CHECK(idle.off == 0, "a recorded present did not restart the count");
        idle.has_images = false;
        for (int i = 0; i < FRAMEGEN_IDLE_PRESENTS; i++) framegen_idle_step(&idle, false, false);
        CHECK(!framegen_idle_release_due(&idle), "released with no images to release");
    }

    // Never a made frame without its real frame: 0 when the real frame has no window image; the real frame always
    // keeps the first slot.
    CASE("no made frame without its real frame");
    {
        const char *why = NULL;
        CHECK(framegen_present_count(0, 3, &why) == 0 && why, "no slots: presents %d", framegen_present_count(0, 3, &why));
        CHECK(framegen_present_count(1, 3, &why) == 1, "one slot: presents %d (want 1, the real frame)",
              framegen_present_count(1, 3, &why));
        CHECK(framegen_present_count(8, 7, &why) == 8, "8 slots, 7 made: %d (want 8)", framegen_present_count(8, 7, &why));
        CHECK(framegen_present_count(4, 7, &why) == 4 && why, "4 slots, 7 made: %d (want 4)", framegen_present_count(4, 7, &why));
        CHECK(framegen_present_count(8, 0, &why) == 1, "no made frames: %d (want 1)", framegen_present_count(8, 0, &why));
        CHECK(framegen_present_count(8, -2, &why) == 1, "negative made: %d (want 1)", framegen_present_count(8, -2, &why));
        // every plan that shows a made frame starts with the real one (count 1 + made; the presenter copies it first)
        for (int made = 0; made <= 7; made++) {
            int n = framegen_present_count(8, made, &why);
            CHECK(n == 1 + made && n >= 1, "plan made %d: %d presents", made, n);
        }
    }

    // Transitions record zero made frames that frame: a mode step, a multiplier step, a display-refresh change
    // (scanout), a re-present / dynamic-resolution step (blocked), and turning the mode off.
    CASE("mode transition records zero made frames");
    {
        FrameGenState st;
        framegen_state_init(&st);
        FrameGenPlan a = plan_of(&st, req(3, 8, 8, 60, 60, false));
        CHECK(a.made == 2, "setup: made %d", a.made);
        FrameGenPlan b = plan_of(&st, req(4, 8, 8, 60, 60, false));
        CHECK(b.made == 0 && b.reset && b.active, "mode step: made %d reset %d active %d", b.made, b.reset, b.active);
        FrameGenPlan c = plan_of(&st, req(4, 8, 8, 60, 60, false));
        CHECK(c.made == 3 && !c.reset, "after the step: made %d reset %d", c.made, c.reset);
        FrameGenPlan d = plan_of(&st, req(0, 8, 8, 60, 60, false));
        CHECK(!d.active && d.made == 0, "off after on: made %d active %d", d.made, d.active);
        FrameGenPlan e = plan_of(&st, req(4, 8, 8, 60, 60, false));
        CHECK(e.made == 0 && e.reset, "on after off: made %d reset %d (want 0 / 1)", e.made, e.reset);
    }

    CASE("scanout change records zero made frames");
    {
        FrameGenState st;
        framegen_state_init(&st);
        FrameGenPlan a = plan_of(&st, req(FRAMEGEN_SETTING_AUTO, 8, 8, 60, 144, false));
        CHECK(a.made == 1, "setup: made %d", a.made);
        FrameGenPlan b = plan_of(&st, req(FRAMEGEN_SETTING_AUTO, 8, 8, 60, 240, false));
        CHECK(b.made == 0 && b.reset, "refresh change: made %d reset %d", b.made, b.reset);
        FrameGenPlan c = plan_of(&st, req(FRAMEGEN_SETTING_AUTO, 8, 8, 60, 240, false));
        CHECK(c.made == 3, "after the refresh change: made %d (want 3)", c.made);
        FrameGenPlan d = plan_of(&st, req(FRAMEGEN_SETTING_AUTO, 8, 8, 60, 60, false));
        CHECK(d.made == 0 && d.reset && !d.active && d.why, "refresh down to 60: made %d reset %d active %d", d.made,
              d.reset, d.active);
    }

    CASE("re-present and dynres step record zero made frames");
    {
        FrameGenState st;
        framegen_state_init(&st);
        FrameGenPlan a = plan_of(&st, req(3, 8, 8, 60, 60, false));
        CHECK(a.made == 2, "setup: made %d", a.made);
        FrameGenPlan b = plan_of(&st, req(3, 8, 8, 60, 60, true));
        CHECK(b.made == 0 && b.reset && b.active, "blocked: made %d reset %d active %d", b.made, b.reset, b.active);
        FrameGenPlan c = plan_of(&st, req(3, 8, 8, 60, 60, false));
        CHECK(c.made == 2 && !c.reset, "after the block: made %d reset %d", c.made, c.reset);
    }

    // No maker: nothing runs, and the reason says so (the menu row's text, todo 13).
    CASE("no maker");
    {
        FrameGenState st;
        framegen_state_init(&st);
        FrameGenPlan p = plan_of(&st, req(3, 0, 8, 60, 144, false));
        CHECK(!p.active && p.made == 0, "no maker: active %d made %d", p.active, p.made);
        CHECK(p.why && strstr(p.why, "maker"), "no maker: reason '%s'", p.why ? p.why : "");
    }

    // LARECOMP_INTERP's values, case-insensitively; anything else leaves the saved setting in force.
    CASE("LARECOMP_INTERP mapping");
    {
        CHECK(framegen_env_of(NULL) == FRAMEGEN_ENV_SETTING, "unset");
        CHECK(framegen_env_of("") == FRAMEGEN_ENV_SETTING, "empty");
        CHECK(framegen_env_of("off") == FRAMEGEN_ENV_OFF, "off");
        CHECK(framegen_env_of("OFF") == FRAMEGEN_ENV_OFF, "OFF");
        CHECK(framegen_env_of("0") == FRAMEGEN_ENV_OFF, "0");
        CHECK(framegen_env_of("on") == FRAMEGEN_ENV_ON, "on");
        CHECK(framegen_env_of("On") == FRAMEGEN_ENV_ON, "On");
        CHECK(framegen_env_of("1") == FRAMEGEN_ENV_ON, "1");
        CHECK(framegen_env_of("measure") == FRAMEGEN_ENV_MEASURE, "measure");
        CHECK(framegen_env_of("banana") == FRAMEGEN_ENV_BAD, "banana");
    }

    // A moving WindowGen: the counter only grows by one per presented frame.
    CASE("counter only grows");
    {
        FrameGenState st;
        framegen_state_init(&st);
        int seen[8] = {0};
        for (int i = 0; i < 8; i++) {
            FrameGenPlan p = plan_of(&st, req(FRAMEGEN_SETTING_AUTO, 8, 8, 60, 240, false));
            CHECK(p.made >= 0 && p.made <= 3, "frame %d: made %d", i, p.made);
            seen[p.made]++;
        }
        CHECK(seen[3] >= 7, "the steady state is 3 made frames (%d of 8)", seen[3]);
    }

    CASE("menu mapping");
    CHECK(framegen_menu_mode(0) == 0 && framegen_menu_mode(1) == 1 && framegen_menu_mode(3) == 2 &&
          framegen_menu_mode(8) == 2, "mode of 0/1/3/8");
    CHECK(framegen_menu_value(0, 5) == 0, "Off clears the stored value");
    CHECK(framegen_menu_value(1, 5) == 1, "Auto stores 1");
    CHECK(framegen_menu_value(2, 5) == 5, "Fixed restores the last multiplier");
    CHECK(framegen_menu_value(2, 0) == 2 && framegen_menu_value(2, 1) == 2, "Fixed with no memory asks for 2x");

    if (failures) {
        printf("test_framegen_sched: %d failure(s)\n", failures);
        return 1;
    }
    printf("test_framegen_sched: OK (off, fixed, caps, auto, idle, real-first, transitions, env, menu)\n");
    return 0;
}
