// AV1 CPU movie option (runtime/hle/movie.c): off refuses AV1; on uses the CPU decoder (libdav1d, else libaom-av1)
// when this FFmpeg build has one; the existing codecs keep avcodec_find_decoder.
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <pthread.h>
#include <libavcodec/avcodec.h>
#include <libavutil/imgutils.h>
#include "../runtime/hle.h"
#undef HLE_FUNC
#define HLE_FUNC(sym, fn) static void fn(Cpu *c)
#undef RT_ON_RESET
#define RT_ON_RESET(fn) static void fn(void)
void *hle_alloc(uint64_t size) { return calloc(1, (size_t)size); }
bool romfs_file_info(const char *path, uint64_t *off, uint64_t *size) { (void)path; (void)off; (void)size; return false; }
ssize_t romfs_pread(void *dst, uint64_t n, uint64_t off) { (void)dst; (void)n; (void)off; return -1; }
typedef struct NvnTexture NvnTexture;
bool nvn_texture_known(const void *p) { (void)p; return false; }
void renderer_upload_rgba(NvnTexture *t, const void *rgba, uint32_t w, uint32_t h, uint32_t stride) {
    (void)t; (void)rgba; (void)w; (void)h; (void)stride;
}
bool renderer_upload_nv12(NvnTexture *t, const void *nv12, uint32_t w, uint32_t h, uint32_t stride, uint32_t uv_off) {
    (void)t; (void)nv12; (void)w; (void)h; (void)stride; (void)uv_off; return true;
}
#include "../runtime/hle/movie.c"

const char *g_romfs_dir;
Settings g_settings = {.movie_audio = true};
volatile int g_inject_plus;
uint64_t input_buttons_now(void) { return 0; }
uint64_t guest_sym(const char *name) { (void)name; return 0; }
void guest_call(Cpu *c, uint64_t address) { (void)c; (void)address; }
void pace_hitch(const char *why) { (void)why; }

int main(void) {
    AVCodecParameters *par = avcodec_parameters_alloc();
    assert(par);
    par->codec_type = AVMEDIA_TYPE_VIDEO;
    par->codec_id = AV_CODEC_ID_AV1;
    par->width = 320;
    par->height = 240;
    MediaData m = {0};
    m.codecpar = par;
    MediaData *mp = &m;
    Decoder d = {0};
    pthread_mutex_init(&d.lock, NULL);
    uint64_t dobj[2] = {0, (uintptr_t)&d};
    const int have = movie_av1_cpu_available();
    printf("libdav1d=%s libaom=%s -> %s\n", avcodec_find_decoder_by_name("libdav1d") ? "yes" : "no",
           avcodec_find_decoder_by_name("libaom-av1") ? "yes" : "no", have ? "available" : "missing");

    g_settings.movie_av1 = false;
    Cpu c = {0};
    c.x[0] = (uintptr_t)dobj;
    c.x[1] = (uintptr_t)&mp;
    dec_configure(&c);
    assert(c.x[0] == 1 && !d.ctx);  // off: AV1 refused (the existing codecs are untouched)

    if (have) {
        g_settings.movie_av1 = true;
        c = (Cpu){0};
        c.x[0] = (uintptr_t)dobj;
        c.x[1] = (uintptr_t)&mp;
        dec_configure(&c);
        assert(c.x[0] == 0 && d.ctx);
        assert(!strcmp(d.ctx->codec->name, "libdav1d") || !strcmp(d.ctx->codec->name, "libaom-av1"));
        assert(d.ctx->thread_count == 8 && d.video && d.width == 320 && d.height == 240);
        printf("decoder %s, %d threads\n", d.ctx->codec->name, d.ctx->thread_count);
    }
    avcodec_parameters_free(&par);
    puts("movie AV1 CPU option: ok");
    return 0;
}
