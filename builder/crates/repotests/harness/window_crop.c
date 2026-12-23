
#include <stdbool.h>
#include <stdio.h>
#include "settings.h"
#include "nvn/output_scale.h"
Settings g_settings;  // (output_scale.c's other host symbols, as in tools/test_dynres.c)
bool g_gpu_integrated;
void pace_hitch(const char *why) { (void)why; }
void pace_settings_changed(const char *what) { (void)what; }
static void show(int x, int y, int w, int h, float c0, float c1, float c2, float c3) {
    int wc[4] = {x, y, w, h};
    float c[4] = {c0, c1, c2, c3};
    output_window_crop(wc, 1920, 1080, c);
    printf("%.4f %.4f %.4f %.4f\n", c[0], c[1], c[2], c[3]);
}
int main(void) {
    show(0, 0, 1920, 1080, 0, 0, 1, 1);    // the whole image
    show(0, 0, 0, 0, 0, 0, 1, 1);          // never set: the whole image
    show(0, 0, 1600, 900, 0, 0, 1, 1);     // dynamic resolution's part
    show(0, 0, 1600, 900, 0.125f, 0, 0.75f, 1);  // with a 16:9 box inside a wide image
    show(192, 108, 960, 540, 0, 0, 1, 1);  // an offset part
    return 0;
}
