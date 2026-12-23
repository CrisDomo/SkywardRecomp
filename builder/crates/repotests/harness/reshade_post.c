
int main(void) {
    float color[4], depth[4];
    // 1. upscaled, full crop: the color rect is the whole picture, the depth rect the whole content extent
    const float full[4] = {0.0f, 0.0f, 1.0f, 1.0f};
    reshade_grade_regions(full, 1.0f, 1.0f, true, 3440, 1440, 5160, 2160, color, depth);
    printf("regions1 %g %g %g %g %g %g %g %g\n", color[0], color[1], color[2], color[3], depth[0], depth[1], depth[2], depth[3]);
    // 2. raw path (view is the whole allocation): the uv crop scales by fx/fy for color, plain crop for depth
    const float raw[4] = {0.25f, 0.25f, 0.5f, 0.5f};
    reshade_grade_regions(raw, 0.5f, 0.5f, false, 3840, 2160, 1920, 1080, color, depth);
    printf("regions2 %g %g %g %g %g %g %g %g\n", color[0], color[1], color[2], color[3], depth[0], depth[1], depth[2], depth[3]);
    // 3. upscaled, interior crop: color in picture pixels, depth in content pixels
    const float inner[4] = {0.1f, 0.1f, 0.8f, 0.8f};
    reshade_grade_regions(inner, 1.0f, 1.0f, true, 3440, 1440, 5160, 2160, color, depth);
    printf("regions3 %g %g %g %g %g %g %g %g\n", color[0], color[1], color[2], color[3], depth[0], depth[1], depth[2], depth[3]);
    return 0;
}
