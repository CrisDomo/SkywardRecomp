// SKY-26: the optional AMD FSR 3.1 / 4 engine on the shared temporal chain. Only AMD's MIT-licensed API headers
// are compiled in; the signed DLLs (the player downloads them, next to the exe or in the data folder's fsr/) are loaded at run time. No AMD DLL
// -> fsr_why() says why, the menu hides the row and the old upscalers run unchanged.
#include "fsr.h"

#include "../../rt.h"
#include "../../paths.h"  // rt_data_root (Linux: the installed native library's fsr/ folder)

#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#include <windows.h>
#else
#include <dlfcn.h>
#include <unistd.h>
#endif

#include "../../../third_party/fidelityfx/api/include/ffx_api.h"
#include "../../../third_party/fidelityfx/api/include/ffx_api_types.h"
#include "../../../third_party/fidelityfx/api/include/vk/ffx_api_vk.h"
#include "../../../third_party/fidelityfx/upscalers/include/ffx_upscale.h"

#define FSR_VERSIONS_MAX 16

typedef struct {
    void *loader, *upscaler;
    PfnFfxCreateContext create;
    PfnFfxDestroyContext destroy;
    PfnFfxQuery query;
    PfnFfxDispatch dispatch;
    VkDeviceContext device;
    VkDevice dev;
    VkPhysicalDevice phys;
    PFN_vkGetDeviceProcAddr real_proc;
    PFN_vkCreateComputePipelines real_compute;
    PFN_vkCreateGraphicsPipelines real_graphics;
    VkPipelineCache cache;   // FSR's own file, never g_vk.pcache
    FsrWhy why;
    bool tried, cache_saved;
    uint64_t version_id;
    const char *version_name;
    int version_kind;
} FsrLib;

static FsrLib g;
static FsrFrame g_frame;

typedef struct {
    struct ffxCreateBackendVKDesc backend;
    struct ffxOverrideVersion version;
    struct ffxCreateContextDescUpscale upscale;
    ffxContext context;
    bool hdr;
} FsrCtx;
static FsrCtx g_ctx;

static const char *engine_name(void) { return g.version_kind == 4 ? "fsr 4" : "fsr 3.1"; }

// ---------------------------------------------------------------- FSR's own pipeline cache
static void cache_load(void)
{
    if (g.cache) return;
    size_t sz = 0;
    void *data = NULL;
    FILE *f = fopen("fidelityfx_pipelines.bin", "rb");
    if (f) {
        fseek(f, 0, SEEK_END);
        sz = (size_t)ftell(f);
        fseek(f, 0, SEEK_SET);
        data = sz ? malloc(sz) : NULL;
        if (data && fread(data, 1, sz, f) != sz) sz = 0;
        fclose(f);
    }
    VkPipelineCacheCreateInfo ci = {.sType = VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO,
                                    .initialDataSize = sz, .pInitialData = data};
    if (vkCreatePipelineCache(g.dev, &ci, NULL, &g.cache) != VK_SUCCESS) {
        ci.initialDataSize = 0;
        if (vkCreatePipelineCache(g.dev, &ci, NULL, &g.cache) != VK_SUCCESS) LOG("[temporal] FSR: no pipeline cache\n");
    }
    if (sz) LOG("[temporal] FSR pipeline cache: loaded %zu bytes (its own file)\n", sz);
    free(data);
}

static void cache_save(void)
{
    if (!g.cache || g.cache_saved) return;
    size_t sz = 0;
    if (vkGetPipelineCacheData(g.dev, g.cache, &sz, NULL) != VK_SUCCESS || !sz) return;
    void *data = malloc(sz);
    if (!data) return;
    if (vkGetPipelineCacheData(g.dev, g.cache, &sz, data) == VK_SUCCESS) {
        FILE *f = fopen("fidelityfx_pipelines.tmp", "wb");
        if (f) {
            size_t wrote = fwrite(data, 1, sz, f);
            fclose(f);
            if (wrote == sz && !rename("fidelityfx_pipelines.tmp", "fidelityfx_pipelines.bin"))
                LOG("[temporal] FSR pipeline cache: saved %zu bytes\n", sz);
            else
                remove("fidelityfx_pipelines.tmp");
        }
    }
    free(data);
    g.cache_saved = true;
}

// AMD creates its compute/graphics pipelines through vkDeviceProcAddr. Substituting our own cache there
// keeps FSR's pipelines in a file separate from the translator's (a game update cannot invalidate them).
static VkResult VKAPI_PTR fsr_compute_pipelines(VkDevice dev, VkPipelineCache cache, uint32_t n,
                                                const VkComputePipelineCreateInfo *ci,
                                                const VkAllocationCallbacks *a, VkPipeline *p)
{
    if (!g.real_compute) g.real_compute = (PFN_vkCreateComputePipelines)g.real_proc(dev, "vkCreateComputePipelines");
    return g.real_compute(dev, g.cache ? g.cache : cache, n, ci, a, p);
}

static VkResult VKAPI_PTR fsr_graphics_pipelines(VkDevice dev, VkPipelineCache cache, uint32_t n,
                                                 const VkGraphicsPipelineCreateInfo *ci,
                                                 const VkAllocationCallbacks *a, VkPipeline *p)
{
    if (!g.real_graphics) g.real_graphics = (PFN_vkCreateGraphicsPipelines)g.real_proc(dev, "vkCreateGraphicsPipelines");
    return g.real_graphics(dev, g.cache ? g.cache : cache, n, ci, a, p);
}

static PFN_vkVoidFunction VKAPI_PTR fsr_device_proc(VkDevice dev, const char *name)
{
    if (!strcmp(name, "vkCreateComputePipelines")) return (PFN_vkVoidFunction)fsr_compute_pipelines;
    if (!strcmp(name, "vkCreateGraphicsPipelines")) return (PFN_vkVoidFunction)fsr_graphics_pipelines;
    return g.real_proc(dev, name);
}

// ---------------------------------------------------------------- AMD library discovery
static void *load_library(const char *path, void **upscaler_out)
{
#ifdef _WIN32
    HMODULE h = LoadLibraryExA(path, NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS);
    if (!h) { LOG("[temporal] FSR: %s did not load (Windows error %lu)\n", path, (unsigned long)GetLastError()); return NULL; }
    const char *up = "amd_fidelityfx_upscaler_vk.dll";
    char dir[1024], up_path[1100];
    const char *slash = strrchr(path, '\\');
    const char *fslash = strrchr(path, '/');
    if (fslash && (!slash || fslash > slash)) slash = fslash;
    if (slash) {
        size_t n = (size_t)(slash - path);
        if (n >= sizeof dir) n = sizeof dir - 1;
        memcpy(dir, path, n);
        dir[n] = 0;
        snprintf(up_path, sizeof up_path, "%s\\%s", dir, up);
    } else {
        snprintf(up_path, sizeof up_path, "%s", up);
    }
    // The loader resolves this name itself; loading it here as well makes a missing upscaler an early,
    // explicit reason instead of a failure inside a frame.
    void *u = LoadLibraryExA(up_path, NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS);
    if (!u) LOG("[temporal] FSR: %s did not load (Windows error %lu)\n", up_path, (unsigned long)GetLastError());
    *upscaler_out = u;
    return h;
#else
    (void)upscaler_out;
    void *h = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (!h) LOG("[temporal] FSR: %s did not load: %s\n", path, dlerror());
    return h;
#endif
}

static void *symbol(void *lib, const char *name)
{
#ifdef _WIN32
    return (void *)GetProcAddress((HMODULE)lib, name);
#else
    return dlsym(lib, name);
#endif
}

static bool file_there(const char *path)
{
    FILE *f = fopen(path, "rb");
    if (!f) return false;
    fclose(f);
    return true;
}

static void probe(void)
{
    g.tried = true;
    const char *e = getenv("LARECOMP_VK_FSR");
    if (e && *e && atoi(e) == 0) { g.why = FSR_SWITCH_OFF; return; }
    if (!g.dev || !g.phys) { g.why = FSR_NO_DLL; return; }

    char dirs[3][1024];
    int ndir = 0;
    const char *env = getenv("LARECOMP_VK_FSR_DIR");
    if (env && *env) snprintf(dirs[ndir++], sizeof dirs[0], "%s", env);
#ifdef _WIN32
    char exe[MAX_PATH];
    DWORD n = GetModuleFileNameA(NULL, exe, MAX_PATH);
    if (n && n < MAX_PATH) {
        char *slash = strrchr(exe, '\\');
        if (slash) *slash = 0;
        snprintf(dirs[ndir++], sizeof dirs[0], "%s", exe);
    }
#else
    char exe[1024];
    ssize_t n = readlink("/proc/self/exe", exe, sizeof exe - 1);
    if (n > 0) {
        exe[n] = 0;
        char *slash = strrchr(exe, '/');
        if (slash) *slash = 0;
        snprintf(dirs[ndir++], sizeof dirs[0], "%s", exe);
    }
#endif
    {   // the player's download folder: <data folder>/fsr/ (Linux native FSR 4 from the start screen, or AMD's DLLs)
        const char *root = rt_data_root();
        if (root && *root) snprintf(dirs[ndir++], sizeof dirs[0], "%s/fsr", root);
    }
    const char *loader_name =
#ifdef _WIN32
        "amd_fidelityfx_loader_vk.dll";
#else
        "amd_fidelityfx_upscaler_vk.so";
#endif
    ;
    for (int i = 0; i < ndir; i++) {
        char path[1100];
#ifdef _WIN32
        snprintf(path, sizeof path, "%s\\%s", dirs[i], loader_name);
#else
        snprintf(path, sizeof path, "%s/%s", dirs[i], loader_name);
#endif
        if (!file_there(path)) continue;
        g.loader = load_library(path, &g.upscaler);
        if (g.loader) break;
    }
    if (!g.loader) { g.why = FSR_NO_DLL; return; }
    g.create = (PfnFfxCreateContext)symbol(g.loader, "ffxCreateContext");
    g.destroy = (PfnFfxDestroyContext)symbol(g.loader, "ffxDestroyContext");
    g.query = (PfnFfxQuery)symbol(g.loader, "ffxQuery");
    g.dispatch = (PfnFfxDispatch)symbol(g.loader, "ffxDispatch");
    if (!g.create || !g.destroy || !g.query || !g.dispatch) { g.why = FSR_NO_ENTRYPOINTS; return; }

    g.device = (VkDeviceContext){g.dev, g.phys, fsr_device_proc};
    struct ffxQueryDescGetVersions q;
    memset(&q, 0, sizeof q);
    q.header.type = FFX_API_QUERY_DESC_TYPE_GET_VERSIONS;
    q.createDescType = FFX_API_CREATE_CONTEXT_DESC_TYPE_UPSCALE;
    q.device = &g.device;
    uint64_t count = 0;
    q.outputCount = &count;
    if (g.query(NULL, &q.header) != FFX_API_RETURN_OK || !count) { g.why = FSR_UNSUPPORTED_GPU; return; }
    uint64_t ids[FSR_VERSIONS_MAX];
    const char *names[FSR_VERSIONS_MAX];
    if (count > FSR_VERSIONS_MAX) count = FSR_VERSIONS_MAX;
    memset(ids, 0, sizeof ids);
    memset(names, 0, sizeof names);
    q.outputCount = &count;
    q.versionIds = ids;
    q.versionNames = names;
    if (g.query(NULL, &q.header) != FFX_API_RETURN_OK) { g.why = FSR_UNSUPPORTED_GPU; return; }
    const char *best = NULL;
    uint64_t best_id = 0;
    for (uint64_t i = 0; i < count; i++) if (fsr_version_better(best, names[i])) { best = names[i]; best_id = ids[i]; }
    g.version_kind = fsr_version_kind(best);
    if (!g.version_kind) { g.why = FSR_UNSUPPORTED_GPU; return; }
    g.version_name = best;
    g.version_id = best_id;
    if (g.version_kind == 4) {
        VkPhysicalDeviceFloat16Int8FeaturesKHR f16 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FLOAT16_INT8_FEATURES_KHR};
        VkPhysicalDeviceFeatures2 f2 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &f16};
        vkGetPhysicalDeviceFeatures2(g.phys, &f2);
        if (!f16.shaderFloat16) { g.why = FSR_NO_EXTENSION; return; }
    }
    g.why = FSR_OK;
    LOG("[temporal] FSR: AMD DLL loaded, %s (AMD version %s)\n", engine_name(), best);
}

FsrWhy fsr_why(void)
{
    if (!g.tried) {
        probe();
        if (g.why != FSR_OK) LOG("[temporal] FSR unavailable: %s\n", fsr_why_text(g.why));
    }
    return g.why;
}

bool fsr_available(void) { return fsr_why() == FSR_OK; }

// The library was installed while the game runs (the start screen / menu installer): look again. Only while none is
// loaded; a loaded one that the GPU can't use (FSR_UNSUPPORTED_GPU ...) stays as it answered. Returns fsr_available().
bool fsr_recheck(void)
{
    if (g.loader || !g.dev) return g.why == FSR_OK;
    g.tried = false;
    g.why = FSR_NO_DLL;
    (void)fsr_why();
    return g.why == FSR_OK;
}

void fsr_init(VkDevice dev, VkPhysicalDevice phys)
{
    g.dev = dev;
    g.phys = phys;
    if (!g.real_proc) g.real_proc = vkGetDeviceProcAddr;
    (void)fsr_why();  // log the reason once, before the menu opens
}

void fsr_shutdown(void)
{
    if (g_ctx.context && g.destroy) g.destroy(&g_ctx.context, NULL);
    memset(&g_ctx, 0, sizeof g_ctx);
    cache_save();
    if (g.cache) vkDestroyPipelineCache(g.dev, g.cache, NULL);
    g.cache = VK_NULL_HANDLE;
#ifdef _WIN32
    if (g.upscaler) FreeLibrary((HMODULE)g.upscaler);
    if (g.loader) FreeLibrary((HMODULE)g.loader);
#else
    if (g.upscaler) dlclose(g.upscaler);
    if (g.loader) dlclose(g.loader);
#endif
    memset(&g, 0, sizeof g);
}

void fsr_set_frame(const FsrFrame *frame)
{
    if (frame) g_frame = *frame;
}

// ---------------------------------------------------------------- the TemporalEngine vtable
static void fsr_message(uint32_t type, const wchar_t *text)
{
    char msg[512];
    size_t k = 0;
    if (text) {
        for (; text[k] && k < sizeof msg - 1; k++) msg[k] = (text[k] >= 32 && text[k] < 127) ? (char)text[k] : '?';
    }
    msg[k] = 0;
    LOG("[temporal] FSR: AMD %s%s%s\n", type == FFX_API_MESSAGE_TYPE_ERROR ? "error" : "warning",
        k ? ": " : "", msg);
}

static bool fsr_start(void *ctx, uint32_t rw, uint32_t rh, uint32_t ow, uint32_t oh, bool hdr)
{
    (void)ctx;
    if (!fsr_available()) return false;
    cache_load();
    FsrCtx *c = &g_ctx;
    memset(c, 0, sizeof *c);
    c->hdr = hdr;
    c->backend.header.type = FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_VK;
    c->backend.deviceContext = g.device;
    c->version.header.type = FFX_API_DESC_TYPE_OVERRIDE_VERSION;
    c->version.versionId = g.version_id;
    c->backend.header.pNext = &c->version.header;
    c->upscale.header.type = FFX_API_CREATE_CONTEXT_DESC_TYPE_UPSCALE;
    c->upscale.header.pNext = &c->backend.header;
    // One context for every render size (Dynamic resolution), up to max(render, output).
    uint32_t max_rw = rw > ow ? rw : ow, max_rh = rh > oh ? rh : oh;
    c->upscale.maxRenderSize = (struct FfxApiDimensions2D){max_rw, max_rh};
    c->upscale.maxUpscaleSize = (struct FfxApiDimensions2D){ow, oh};
    c->upscale.flags = (hdr ? FFX_UPSCALE_ENABLE_HIGH_DYNAMIC_RANGE | FFX_UPSCALE_ENABLE_AUTO_EXPOSURE
                            : FFX_UPSCALE_ENABLE_NON_LINEAR_COLORSPACE) |
                       FFX_UPSCALE_ENABLE_DYNAMIC_RESOLUTION |
                       (g_frame.depth_reversed ? FFX_UPSCALE_ENABLE_DEPTH_INVERTED : 0);
    c->upscale.fpMessage = fsr_message;
    ffxReturnCode_t r = g.create(&c->context, &c->upscale.header, NULL);
    if (r != FFX_API_RETURN_OK || !c->context) {
        LOG("[temporal] FSR: context creation failed (%u) for %ux%u -> %ux%u\n", (unsigned)r, rw, rh, ow, oh);
        return false;
    }
    LOG("[temporal] %s\n", engine_name());
    return true;
}

static bool fsr_prepare(void *ctx, const TemporalInputs *in)
{
    (void)ctx;
    return in && in->render_w && in->render_h;
}

static uint32_t surface_format(VkFormat f)
{
    switch (f) {
    case VK_FORMAT_R8G8B8A8_UNORM:          return FFX_API_SURFACE_FORMAT_R8G8B8A8_UNORM;
    case VK_FORMAT_R8G8B8A8_SRGB:           return FFX_API_SURFACE_FORMAT_R8G8B8A8_SRGB;
    case VK_FORMAT_B8G8R8A8_UNORM:          return FFX_API_SURFACE_FORMAT_B8G8R8A8_UNORM;
    case VK_FORMAT_B8G8R8A8_SRGB:           return FFX_API_SURFACE_FORMAT_B8G8R8A8_SRGB;
    case VK_FORMAT_R16G16B16A16_SFLOAT:     return FFX_API_SURFACE_FORMAT_R16G16B16A16_FLOAT;
    case VK_FORMAT_B10G11R11_UFLOAT_PACK32: return FFX_API_SURFACE_FORMAT_R11G11B10_FLOAT;
    case VK_FORMAT_A2B10G10R10_UNORM_PACK32:return FFX_API_SURFACE_FORMAT_R10G10B10A2_UNORM;
    case VK_FORMAT_R16G16_SFLOAT:           return FFX_API_SURFACE_FORMAT_R16G16_FLOAT;
    case VK_FORMAT_R32_SFLOAT:
    case VK_FORMAT_D32_SFLOAT:
    case VK_FORMAT_D32_SFLOAT_S8_UINT:      return FFX_API_SURFACE_FORMAT_R32_FLOAT;
    case VK_FORMAT_D24_UNORM_S8_UINT:       return FFX_API_SURFACE_FORMAT_R32_UINT;
    default:                                return FFX_API_SURFACE_FORMAT_UNKNOWN;
    }
}

static struct FfxApiResource resource(VkImage image, VkFormat fmt, uint32_t w, uint32_t h, uint32_t state, uint32_t extra)
{
    struct FfxApiResource r;
    memset(&r, 0, sizeof r);
    r.resource = (void *)image;
    r.state = state;
    r.description.type = FFX_API_RESOURCE_TYPE_TEXTURE2D;
    r.description.format = surface_format(fmt);
    r.description.width = w;
    r.description.height = h;
    r.description.depth = 1;
    r.description.mipCount = 1;
    r.description.usage = extra;
    return r;
}

static void layouts(VkCommandBuffer cb, bool to_read)
{
    VkImageMemoryBarrier2 b[4];
    memset(b, 0, sizeof b);
    const VkImage images[4] = {g_frame.color, g_frame.depth, g_frame.motion, g_frame.output};
    for (int i = 0; i < 4; i++) {
        b[i].sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2;
        b[i].image = images[i];
        b[i].srcStageMask = b[i].dstStageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT;
        b[i].srcAccessMask = b[i].dstAccessMask = VK_ACCESS_2_MEMORY_READ_BIT | VK_ACCESS_2_MEMORY_WRITE_BIT;
        b[i].srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
        b[i].dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
        if (i == 3) {
            b[i].oldLayout = VK_IMAGE_LAYOUT_GENERAL;
            b[i].newLayout = VK_IMAGE_LAYOUT_GENERAL;
        } else if (to_read) {
            b[i].oldLayout = VK_IMAGE_LAYOUT_GENERAL;
            b[i].newLayout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
        } else {
            b[i].oldLayout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
            b[i].newLayout = VK_IMAGE_LAYOUT_GENERAL;
        }
        b[i].subresourceRange = (VkImageSubresourceRange){VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
        if (i == 1) {
            if (g_frame.depth_format == VK_FORMAT_D32_SFLOAT)
                b[i].subresourceRange.aspectMask = VK_IMAGE_ASPECT_DEPTH_BIT;
            else if (g_frame.depth_format == VK_FORMAT_D32_SFLOAT_S8_UINT || g_frame.depth_format == VK_FORMAT_D24_UNORM_S8_UINT)
                b[i].subresourceRange.aspectMask = VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT;
        }
    }
    VkDependencyInfo d = {.sType = VK_STRUCTURE_TYPE_DEPENDENCY_INFO, .imageMemoryBarrierCount = 4, .pImageMemoryBarriers = b};
    vkCmdPipelineBarrier2(cb, &d);
}

static bool fsr_evaluate(void *ctx, const TemporalInputs *in)
{
    (void)ctx;
    if (!g_ctx.context || !in || !g_frame.cb || !g_frame.color || !g_frame.depth || !g_frame.motion || !g_frame.output)
        return false;
    uint32_t cw = g_frame.color_w ? g_frame.color_w : in->render_w;
    uint32_t ch = g_frame.color_h ? g_frame.color_h : in->render_h;
    uint32_t dw = g_frame.depth_w ? g_frame.depth_w : cw;
    uint32_t dh = g_frame.depth_h ? g_frame.depth_h : ch;
    uint32_t mw = g_frame.motion_w ? g_frame.motion_w : cw;
    uint32_t mh = g_frame.motion_h ? g_frame.motion_h : ch;
    uint32_t ow = g_frame.output_w ? g_frame.output_w : in->display_w;
    uint32_t oh = g_frame.output_h ? g_frame.output_h : in->display_h;
    layouts(g_frame.cb, true);
    struct ffxDispatchDescUpscale d;
    memset(&d, 0, sizeof d);
    d.header.type = FFX_API_DISPATCH_DESC_TYPE_UPSCALE;
    d.commandList = g_frame.cb;
    d.color = resource(g_frame.color, g_frame.color_format, cw, ch,
                       FFX_API_RESOURCE_STATE_COMPUTE_READ, FFX_API_RESOURCE_USAGE_READ_ONLY);
    d.depth = resource(g_frame.depth, g_frame.depth_format, dw, dh,
                       FFX_API_RESOURCE_STATE_COMPUTE_READ, FFX_API_RESOURCE_USAGE_DEPTHTARGET);
    d.motionVectors = resource(g_frame.motion, g_frame.motion_format, mw, mh,
                               FFX_API_RESOURCE_STATE_COMPUTE_READ, FFX_API_RESOURCE_USAGE_READ_ONLY);
    d.output = resource(g_frame.output, g_frame.output_format, ow, oh,
                        FFX_API_RESOURCE_STATE_UNORDERED_ACCESS, FFX_API_RESOURCE_USAGE_UAV);
    d.jitterOffset = g_frame.has_jitter
        ? (struct FfxApiFloatCoords2D){g_frame.jitter_x, g_frame.jitter_y}
        : (struct FfxApiFloatCoords2D){in->jitter_x, in->jitter_y};
    d.motionVectorScale = (struct FfxApiFloatCoords2D){1.0f, 1.0f};  // motion is already in render pixels, jitter removed
    d.renderSize = (struct FfxApiDimensions2D){in->render_w, in->render_h};
    d.upscaleSize = (struct FfxApiDimensions2D){ow, oh};
    d.frameTimeDelta = in->frame_ms;
    d.preExposure = 1.0f;
    d.reset = in->reset || g_frame.force_reset;
    d.cameraNear = g_frame.near_z;
    d.cameraFar = g_frame.far_z;
    d.cameraFovAngleVertical = g_frame.fov_y;
    d.viewSpaceToMetersFactor = 1.0f;
    d.flags = g_ctx.hdr ? 0u : FFX_UPSCALE_FLAG_NON_LINEAR_COLOR_SRGB;
    ffxReturnCode_t r = g.dispatch(&g_ctx.context, &d.header);
    layouts(g_frame.cb, false);
    if (r != FFX_API_RETURN_OK) {
        static bool told;
        if (!told) { told = true; LOG("[temporal] FSR: dispatch failed (%u)\n", (unsigned)r); }
        return false;
    }
    return true;
}

static void fsr_release(void *ctx)
{
    (void)ctx;
    if (g_ctx.context && g.destroy) g.destroy(&g_ctx.context, NULL);
    memset(&g_ctx, 0, sizeof g_ctx);
    cache_save();
}

static const TemporalEngine g_engine = {
    "amd fsr", fsr_start, fsr_prepare, fsr_evaluate, fsr_release, NULL,
};

const TemporalEngine *fsr_engine(void) { return fsr_available() ? &g_engine : NULL; }
