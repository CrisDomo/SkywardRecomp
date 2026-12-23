/* Game-free check of the audren sink downmix (runtime/audio_downmix.h, issue #29): the fold per sink input count,
 * mono on both ears, quad surrounds, 5.1 centre / LFE / surrounds, and the clamp. No game files, no SDL. */
#include <assert.h>
#include <math.h>
#include <stdio.h>

#include "../runtime/audio_downmix.h"

static int near(float got, float want) { return fabsf(got - want) < 1e-5f; }
static float scaled(float mix) { return mix / 32768.f; }

static void case_ok(const char *name, float l, float r, float want_l, float want_r) {
    printf("%-28s L %+.5f R %+.5f\n", name, l, r);
    fflush(stdout);  // an assert aborts before the buffer drains: keep the case line visible
    assert(near(l, want_l) && near(r, want_r));
}

int main(void) {
    float out[2];

    // Mono (1 input): the one channel reaches BOTH ears at 0.707 (equal power), never one side only.
    float mono[6] = {10000};
    audio_downmix_stereo(mono, 1, out);
    case_ok("mono -> both ears", out[0], out[1], scaled(0.707f * 10000), scaled(0.707f * 10000));
    assert(out[0] == out[1]);

    // Stereo (2 inputs): FL FR pass at full level, one per ear.
    float stereo_in[6] = {12000, -8000};
    audio_downmix_stereo(stereo_in, 2, out);
    case_ok("stereo FL FR", out[0], out[1], scaled(12000), scaled(-8000));

    // 3 inputs (FL FR FC): centre into both ears at 0.707, fronts unchanged.
    float three[6] = {1000, 2000, 4000};
    audio_downmix_stereo(three, 3, out);
    case_ok("3ch FL FR FC", out[0], out[1], scaled(1000 + 0.707f * 4000), scaled(2000 + 0.707f * 4000));

    // Quad (4 inputs: FL FR BL BR): surrounds at 0.707 into their own ear.
    float quad[6] = {0, 0, 30000, -20000};
    audio_downmix_stereo(quad, 4, out);
    case_ok("quad BL BR at 0.707", out[0], out[1], scaled(0.707f * 30000), scaled(0.707f * -20000));

    // 5 inputs (FL FR FC BL BR): centre both ears, back left to left, back right to right.
    float five[6] = {1000, 2000, 3000, 4000, 5000};
    audio_downmix_stereo(five, 5, out);
    case_ok("5ch FC BL BR", out[0], out[1], scaled(1000 + 0.707f * 3000 + 0.707f * 4000),
            scaled(2000 + 0.707f * 3000 + 0.707f * 5000));

    // 5.1 (6 inputs: FL FR FC LFE BL BR): centre 0.707, LFE 0.251, surrounds 0.707.
    float six[6] = {1000, 2000, 3000, 4000, 5000, 6000};
    audio_downmix_stereo(six, 6, out);
    case_ok("6ch FC LFE BL BR", out[0], out[1],
            scaled(1000 + 0.707f * 3000 + 0.251f * 4000 + 0.707f * 5000),
            scaled(2000 + 0.707f * 3000 + 0.251f * 4000 + 0.707f * 6000));

    // LFE alone is heard on both ears at 0.251, not dropped and not at centre level.
    float lfe[6] = {0, 0, 0, 16000, 0, 0};
    audio_downmix_stereo(lfe, 6, out);
    case_ok("LFE 0.251 both ears", out[0], out[1], scaled(0.251f * 16000), scaled(0.251f * 16000));

    // More than 6 inputs: folds like 5.1 and ignores the extras.
    float seven[7] = {1000, 2000, 3000, 4000, 5000, 6000, 123456};
    float seven_l, seven_r, six_l, six_r;
    audio_downmix(seven, 7, &seven_l, &seven_r);
    audio_downmix(six, 6, &six_l, &six_r);
    printf("%-28s L %+.5f R %+.5f\n", "7 inputs fold like 5.1", scaled(seven_l), scaled(seven_r));
    assert(near(seven_l, six_l) && near(seven_r, six_r));

    // The summed mix can pass full scale: the device output clamps to -1..1 on both ears.
    float hot[6] = {30000, 30000, 30000, 30000, 30000, 30000};
    audio_downmix_stereo(hot, 6, out);
    case_ok("over full scale clamps", out[0], out[1], 1.0f, 1.0f);
    float hot_neg[6] = {-30000, -30000, -30000, -30000, -30000, -30000};
    audio_downmix_stereo(hot_neg, 6, out);
    case_ok("under full scale clamps", out[0], out[1], -1.0f, -1.0f);
    float hot_mono[6] = {-1e9f};
    audio_downmix_stereo(hot_mono, 1, out);
    case_ok("mono clamp", out[0], out[1], -1.0f, -1.0f);

    // No sink inputs: silence, not stale channels.
    float none[6] = {1000, 2000, 3000, 4000, 5000, 6000};
    audio_downmix_stereo(none, 0, out);
    case_ok("0 inputs silent", out[0], out[1], 0.0f, 0.0f);

    // A 6-input sink on a 5.1 stream (SKY-84): each slot passes unmixed in FL FR FC LFE BL BR order, scaled and clamped.
    float six_out[6];
    audio_sink_6(six, six_out);
    for (int c = 0; c < 6; c++) assert(near(six_out[c], scaled(1000.f * (c + 1))));
    printf("%-28s FL %+.5f BR %+.5f\n", "5.1 slots pass through", six_out[0], six_out[5]);
    float hot6_out[6];
    float over6[6] = {40000, 40000, 40000, 40000, 40000, 40000}, under6[6] = {-40000, -40000, -40000, -40000, -40000, -40000};
    audio_sink_6(over6, hot6_out);  // (a slot past full scale clamps by itself: nothing is summed on a 5.1 stream)
    for (int c = 0; c < 6; c++) assert(hot6_out[c] == 1.0f);
    audio_sink_6(under6, hot6_out);
    for (int c = 0; c < 6; c++) assert(hot6_out[c] == -1.0f);
    audio_sink_6(none, hot6_out);  // (a 5.1 stream keeps the LFE and the centre apart: no fold)
    assert(near(hot6_out[3], scaled(4000)) && near(hot6_out[2], scaled(3000)));

    // A 6-input sink on a 7.1 stream (SKY-84): front, centre and LFE pass; the surround pair feeds side and rear at 0.707.
    float eight[8];
    audio_sink_8(six, eight);
    assert(near(eight[0], scaled(1000)) && near(eight[1], scaled(2000)) && near(eight[2], scaled(3000)) &&
           near(eight[3], scaled(4000)));
    assert(near(eight[4], scaled(0.707f * 5000)) && near(eight[6], eight[4]));  // BL = SL
    assert(near(eight[5], scaled(0.707f * 6000)) && near(eight[7], eight[5]));  // BR = SR
    printf("%-28s BL %+.5f SL %+.5f\n", "7.1 surround split", eight[4], eight[6]);
    audio_sink_8(over6, eight);
    for (int c = 0; c < 8; c++) assert(fabsf(eight[c]) <= 1.0f);

    // Mono output: both ears the mean of the two; one side alone is halved, never summed past full scale.
    float m[2] = {0.8f, -0.2f};
    audio_mono(m);
    case_ok("mono = mean of L R", m[0], m[1], 0.3f, 0.3f);
    float m2[2] = {1.0f, 1.0f};
    audio_mono(m2);
    assert(m2[0] == 1.0f && m2[1] == 1.0f);

    puts("audio downmix: ok");
    return 0;
}
