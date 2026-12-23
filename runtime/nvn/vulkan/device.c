// Vulkan device, window, swapchain and presentation (counterpart of the window/present half of metal.m).
#include <SDL3/SDL.h>
#include <SDL3/SDL_vulkan.h>
#include <math.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#include "../../crash_detect.h"
#include "../../paths.h"
#include "../../rt.h"  // (HEAP_MAX: lazy_heap_predicted)
#include "../../settings.h"
#include "../../ui/menu.h"
#include "../rqueue.h"
#include "pcache_policy.h"
#include "vk.h"
#include "fsr.h"
#include "dlss.h"
#include "interp_measure.h"
#include "presenter.h"
#include "framegen_sched.h"
#include "../fg_account.h"
#include "record.h"
#include "reshade/fx_c.h"
#include "../output_scale.h"
#include "../renderer.h"
#include "../pace.h"
#include "../shader_prep.h"
#include <pthread.h>

VkG g_vk;
static SDL_Window *window;

// The system memory heap a whole-heap import (exec.c host_import) lands in and what it can hold: the largest heap with
// a host-visible memory type that isn't device-local (all of them device-local: the largest host-visible one), the
// smaller of its size and its budget (budget 0: unknown). -1: no host-visible heap. Plain types, so
// builder/crates/repotests/tests/harness_src.rs builds it without Vulkan headers.
typedef struct { uint64_t size, budget; bool device_local, host_visible; } ImportHeap;
static int import_heap_room(const ImportHeap *h, uint32_t n, uint64_t *room) {
    int best = -1;
    for (int pass = 0; pass < 2 && best < 0; pass++)
        for (uint32_t i = 0; i < n; i++)
            if (h[i].host_visible && (pass || !h[i].device_local) && (best < 0 || h[i].size > h[best].size)) best = (int)i;
    if (best >= 0) *room = h[best].budget && h[best].budget < h[best].size ? h[best].budget : h[best].size;
    return best;
}
// What the heap must hold beyond the import: the transient ring's chunks once they spill to system memory (64 MB
// each), readback, the driver's own. Issue #205 (8 GB laptop, Ryzen 5 5500U, AMD's Windows driver): system heap
// 2738 MB, budget 2601 - the 3220 MB import was accepted, then the first submission failed with out of device memory.
// An 8 GB desktop with a GPU of its own (system heap ~3950 MB, budget ~3840) stays on one import.
#define IMPORT_MARGIN (256ull << 20)
// Under this much room one import should fit but might not (a driver's own limits, other programs): the import is
// tried once at the start (exec.c whole_import_probe_oom), with buffer device addresses enabled so lazy chunks can take
// over. Machines with more (an RTX with 16 GB or more of RAM) skip the probe and keep the device as before.
#define IMPORT_PROBE_BELOW (2 * HEAP_MAX)

// Whether one import of the whole heap fits its system memory heap (import_heap_room), from the physical device;
// *probe: it fits, but not by much (IMPORT_PROBE_BELOW), or LARECOMP_VK_SIM_HEAP_OOM=1 (the probe then fails).
static bool whole_import_fits(bool budget_ext, bool *probe) {
    VkPhysicalDeviceMemoryBudgetPropertiesEXT bp = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_BUDGET_PROPERTIES_EXT};
    VkPhysicalDeviceMemoryProperties2 mp2 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_PROPERTIES_2,
                                             .pNext = budget_ext ? &bp : NULL};
    vkGetPhysicalDeviceMemoryProperties2(g_vk.phys, &mp2);
    const VkPhysicalDeviceMemoryProperties *mp = &mp2.memoryProperties;
    ImportHeap h[VK_MAX_MEMORY_HEAPS] = {{0}};
    for (uint32_t i = 0; i < mp->memoryHeapCount; i++) {
        h[i].size = mp->memoryHeaps[i].size;
        h[i].budget = budget_ext ? bp.heapBudget[i] : 0;
        h[i].device_local = (mp->memoryHeaps[i].flags & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT) != 0;
    }
    for (uint32_t i = 0; i < mp->memoryTypeCount; i++)
        if (mp->memoryTypes[i].propertyFlags & VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT) h[mp->memoryTypes[i].heapIndex].host_visible = true;
    uint64_t room = 0;
    int heap = import_heap_room(h, mp->memoryHeapCount, &room);
    const char *sim = getenv("LARECOMP_VK_SIM_HEAP_OOM");
    if (heap < 0 || room >= HEAP_MAX + IMPORT_MARGIN) {
        *probe = (heap >= 0 && room < IMPORT_PROBE_BELOW) || (sim && atoi(sim));
        return true;
    }
    LOG("[vk] guest heap: memory heap %d holds %llu MB (size %llu, budget %llu), one import needs %llu MB: "
        "imported in chunks as the game binds them\n", heap, (unsigned long long)(room >> 20),
        (unsigned long long)(h[heap].size >> 20), (unsigned long long)(h[heap].budget >> 20),
        (unsigned long long)((HEAP_MAX + IMPORT_MARGIN) >> 20));
    return false;
}

// reshade budget: begin
// What a ReShade preset picture may still add (reshade/fx_runtime.cpp): three quarters of the device-local heaps'
// driver budget (VK_EXT_memory_budget) less what is in use now - the game's textures and transient data share the heap,
// so a fixed share of the heap overcommitted VRAM. ~0 when the heaps can't be read.
uint64_t vk_device_local_free(void) {
    VkPhysicalDeviceMemoryBudgetPropertiesEXT bp = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_BUDGET_PROPERTIES_EXT};
    VkPhysicalDeviceMemoryProperties2 mp2 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_PROPERTIES_2, .pNext = &bp};
    vkGetPhysicalDeviceMemoryProperties2(g_vk.phys, &mp2);
    const VkPhysicalDeviceMemoryProperties *mp = &mp2.memoryProperties;
    uint64_t total = 0, used = 0;
    for (uint32_t i = 0; i < mp->memoryHeapCount; i++) {
        if (!(mp->memoryHeaps[i].flags & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT)) continue;
        total += bp.heapBudget[i] && bp.heapBudget[i] < mp->memoryHeaps[i].size ? bp.heapBudget[i] : mp->memoryHeaps[i].size;
        used += bp.heapUsage[i];
    }
    if (!total) return ~0ull;  // unknown: the caller uses its fallback
    const uint64_t cap = total - total / 4;
    return cap > used ? cap - used : 0;
}
// reshade budget: end

// Whether the guest heap will be imported chunk by chunk (exec.c gmem_lazy): on a GPU whose storage buffers can't
// span the heap (maxStorageBufferRange < HEAP_MAX: Intel, 1 GB); where the system memory heap or its budget can't hold
// one import of the whole heap (whole_import_fits: 8 GB laptops, issue #205); and on RADV when the dma-buf heap
// (exec.c guest_heap_dmabuf) has no cached host-visible memory type that holds it - the same test, which needs only
// the physical device - or LARECOMP_VK_GMEM_LAZY=1 (=0: never; a GPU with a short range then gets windows of one
// import, exec.c gmem_chunk_shift). Decided before the device exists because the lazy import needs buffer device
// addresses, and on RADV enabling them puts every allocation on the driver's global BO list (amdgpu checks all of
// them each submission): a device that imports the heap another way shouldn't pay for that.
// *probe: one import is to be tried first (whole_import_fits), lazy chunks if it runs out of memory.
static bool lazy_heap_predicted(bool budget_ext, bool *probe) {
    *probe = false;
    const char *e = getenv("LARECOMP_VK_GMEM_LAZY");
    if (e) return atoi(e) != 0;
    if (getenv("LARECOMP_VK_NO_GMEM")) return false;
    uint64_t lim = g_vk.props.limits.maxStorageBufferRange;
    if (lim && lim < HEAP_MAX) return true;  // (UHD 770 main pass: lazy 8.4 ms, 512 MB windows 8.5)
#ifdef _WIN32
    // Chunks on every Windows GPU. The AMD integrated driver accepts one import of the whole heap (the probe writes both
    // ends) and then faults a shader read of it: device lost, as soon as a save loads; chunks stay inside the pages it
    // maps. On the others one import of the whole heap makes the driver pin all of it (RX 9060 XT: 3.2 GB
    // of the guest heap, a 4.1 GB working set at the title screen); chunks imported as the game binds them hold
    // 1.3-1.4 GB with the same fps. LARECOMP_VK_GMEM_LAZY=0 brings the whole import back.
    return true;
#endif
#ifdef __linux__
    // RADV with the dma-buf heap (exec.c guest_heap_dmabuf): no import at all, so whole_import_fits doesn't apply; any
    // cached host-visible memory type will do, as there (a heap's reported size is only the driver's split: a ROG Ally
    // has 3305 MB for 3328, and the allocation works). Lazy chunks over it would never be imported: every shader access
    // a miss, and the render thread remaking the chunk set each frame (15 ms a frame on the Ally).
    const char *d = getenv("LARECOMP_VK_HEAP_DMABUF");
    bool radv = strstr(g_vk.props.deviceName, "RADV") != NULL;
    if ((d ? atoi(d) != 0 : radv) && (g_vk.dmabuf || g_vk.map_placed)) {
        VkPhysicalDeviceMemoryProperties mp;
        vkGetPhysicalDeviceMemoryProperties(g_vk.phys, &mp);
        const VkMemoryPropertyFlags want = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT | VK_MEMORY_PROPERTY_HOST_CACHED_BIT;
        for (uint32_t i = 0; i < mp.memoryTypeCount; i++)
            if ((mp.memoryTypes[i].propertyFlags & want) == want) return false;
    }
#endif
    if (!whole_import_fits(budget_ext, probe)) return true;
    if (!strstr(g_vk.props.deviceName, "RADV")) return false;
    *probe = false;  // (RADV without the dma-buf heap: lazy chunks, no probe)
    return true;
}
static atomic_bool ui_ready;
static VkDebugUtilsMessengerEXT messenger;
static void exit_after_shot(void);  // (UI thread section)

// ================================================================== instance / device
static VKAPI_ATTR VkBool32 VKAPI_CALL debug_cb(VkDebugUtilsMessageSeverityFlagBitsEXT sev, VkDebugUtilsMessageTypeFlagsEXT type,
                                               const VkDebugUtilsMessengerCallbackDataEXT *d, void *user) {
    (void)type, (void)user;
    static atomic_uint n;
    bool stop = sev >= VK_DEBUG_UTILS_MESSAGE_SEVERITY_ERROR_BIT_EXT && getenv("LARECOMP_VK_VALIDATION_STOP");
    if (sev >= VK_DEBUG_UTILS_MESSAGE_SEVERITY_WARNING_BIT_EXT &&
        (stop || atomic_fetch_add_explicit(&n, 1, memory_order_relaxed) < 500)) LOG("[vk] %s\n", d->pMessage);
    if (stop) {
        LOG("[vk] stopping at the first validation error\n");
        fflush(stderr);
        _Exit(EXIT_FAILURE);  // do not run GPU cleanup after the validation failure
    }
    return VK_FALSE;
}

// LARECOMP_VK_VALIDATION=1: Khronos validation layer (MSYS2 package vulkan-validation-layers)
// LARECOMP_VK_VALIDATION_STOP=1: require that layer and its callback, and exit nonzero on the first error.
static bool validating;  // the validation layer is on (validation_exit)
static void create_instance(void) {
    Uint32 n_sdl = 0;
    const char *const *sdl_ext = SDL_Vulkan_GetInstanceExtensions(&n_sdl);
    const char *ext[24];
    uint32_t n_ext = 0;
    for (Uint32 i = 0; i < n_sdl && n_ext < 14; i++) ext[n_ext++] = sdl_ext[i];
    // NVIDIA's NGX (DLSS) names what it needs (dlss.c); before the debug-utils one below: a failed validation setup drops the last
    n_ext = dlss_instance_extensions(ext, n_ext, 23);
    bool strict = getenv("LARECOMP_VK_VALIDATION_STOP") != NULL;
    bool validate = strict || getenv("LARECOMP_VK_VALIDATION") != NULL;
    if (validate) ext[n_ext++] = VK_EXT_DEBUG_UTILS_EXTENSION_NAME;
    const char *layers[] = {"VK_LAYER_KHRONOS_validation"};
    VkApplicationInfo app = {.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .pApplicationName = "LARecomp",
                             .pEngineName = "LARecomp", .apiVersion = VK_API_VERSION_1_3};
    VkInstanceCreateInfo ci = {.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app,
                               .enabledExtensionCount = n_ext, .ppEnabledExtensionNames = ext,
                               .enabledLayerCount = validate ? 1 : 0, .ppEnabledLayerNames = layers};
    VkResult r = vkCreateInstance(&ci, NULL, &g_vk.inst);
    if (r != VK_SUCCESS && validate) {
        if (strict) {
            LOG("[vk] cannot create an instance with required validation (%d)\n", r);
            fflush(stderr);
            _Exit(EXIT_FAILURE);
        }
        LOG("[vk] validation layer unavailable (%d); continuing without\n", r);
        ci.enabledLayerCount = 0;
        ci.enabledExtensionCount--;
        validate = false;
        r = vkCreateInstance(&ci, NULL, &g_vk.inst);
    }
    validating = validate;
    if (r != VK_SUCCESS) FATAL("vkCreateInstance: %d (is a Vulkan 1.3 driver installed?)\n", r);
    if (validate) {
        PFN_vkCreateDebugUtilsMessengerEXT f =
            (PFN_vkCreateDebugUtilsMessengerEXT)vkGetInstanceProcAddr(g_vk.inst, "vkCreateDebugUtilsMessengerEXT");
        VkDebugUtilsMessengerCreateInfoEXT mi = {
            .sType = VK_STRUCTURE_TYPE_DEBUG_UTILS_MESSENGER_CREATE_INFO_EXT,
            .messageSeverity = VK_DEBUG_UTILS_MESSAGE_SEVERITY_WARNING_BIT_EXT | VK_DEBUG_UTILS_MESSAGE_SEVERITY_ERROR_BIT_EXT,
            .messageType = VK_DEBUG_UTILS_MESSAGE_TYPE_GENERAL_BIT_EXT | VK_DEBUG_UTILS_MESSAGE_TYPE_VALIDATION_BIT_EXT |
                           VK_DEBUG_UTILS_MESSAGE_TYPE_PERFORMANCE_BIT_EXT,
            .pfnUserCallback = debug_cb};
        VkResult result = f ? f(g_vk.inst, &mi, NULL, &messenger) : VK_ERROR_EXTENSION_NOT_PRESENT;
        if (result != VK_SUCCESS && strict) {
            LOG("[vk] required validation callback unavailable (%d)\n", result);
            fflush(stderr);
            _Exit(EXIT_FAILURE);
        }
        if (result == VK_SUCCESS) LOG("[vk] validation enabled%s\n", strict ? " (stop on error)" : "");
    }
}

static bool has_ext(VkExtensionProperties *e, uint32_t n, const char *name) {
    for (uint32_t i = 0; i < n; i++) if (!strcmp(e[i].extensionName, name)) return true;
    return false;
}

// Discrete GPU first (LARECOMP_GPU=<index> picks one), needs Vulkan 1.3 and a queue that can present.
static void pick_device(void) {
    uint32_t n = 0;
    vkEnumeratePhysicalDevices(g_vk.inst, &n, NULL);
    if (!n) FATAL("no Vulkan device\n");
    VkPhysicalDevice *pd = calloc(n, sizeof *pd);
    vkEnumeratePhysicalDevices(g_vk.inst, &n, pd);
    int want = getenv("LARECOMP_GPU") ? atoi(getenv("LARECOMP_GPU")) : -1, best = -1, best_score = -1;
    for (uint32_t i = 0; i < n; i++) {
        VkPhysicalDeviceProperties p;
        vkGetPhysicalDeviceProperties(pd[i], &p);
        LOG("[vk] gpu %u: %s (api %u.%u.%u)\n", i, p.deviceName, VK_API_VERSION_MAJOR(p.apiVersion),
            VK_API_VERSION_MINOR(p.apiVersion), VK_API_VERSION_PATCH(p.apiVersion));
        if (p.apiVersion < VK_API_VERSION_1_3) continue;
        int score = p.deviceType == VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU ? 3 : p.deviceType == VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU ? 2 : 1;
        if ((int)i == want) score = 100;
        if (score > best_score) { best_score = score; best = (int)i; }
    }
    if (best < 0) FATAL("no Vulkan 1.3 device\n");
    g_vk.phys = pd[best];
    free(pd);
    vkGetPhysicalDeviceProperties(g_vk.phys, &g_vk.props);
    uint32_t nq = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(g_vk.phys, &nq, NULL);
    VkQueueFamilyProperties *qp = calloc(nq, sizeof *qp);
    vkGetPhysicalDeviceQueueFamilyProperties(g_vk.phys, &nq, qp);
    g_vk.qfam = UINT32_MAX;
    for (uint32_t i = 0; i < nq; i++) {
        VkBool32 present = VK_FALSE;
        vkGetPhysicalDeviceSurfaceSupportKHR(g_vk.phys, i, g_vk.surface, &present);
        if ((qp[i].queueFlags & VK_QUEUE_GRAPHICS_BIT) && (qp[i].queueFlags & VK_QUEUE_COMPUTE_BIT) && present) {
            g_vk.qfam = i, g_vk.ts_bits = qp[i].timestampValidBits;
            break;
        }
    }
    free(qp);
    if (g_vk.qfam == UINT32_MAX) FATAL("no graphics+present queue\n");
    LOG("[vk] using %s\n", g_vk.props.deviceName);
    settings_resolve_defaults(g_vk.props.deviceType == VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU);
    {   // the GPU's class for the recommended video settings: its largest device-local memory heap
        VkPhysicalDeviceMemoryProperties mp;
        vkGetPhysicalDeviceMemoryProperties(g_vk.phys, &mp);
        unsigned long long best_heap = 0;
        for (uint32_t i = 0; i < mp.memoryHeapCount; i++)
            if ((mp.memoryHeaps[i].flags & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT) && mp.memoryHeaps[i].size > best_heap)
                best_heap = mp.memoryHeaps[i].size;
        settings_set_gpu(g_vk.props.deviceName, g_vk.props.deviceType == VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU,
                         best_heap >> 20);
    }
    // On by default on integrated GPUs only: lean usage and the SMAA stencil measured faster on an Intel UHD 770 and
    // slightly slower on an RTX 3080 Ti; skipping the per-frame target clears saved 3.7 ms on the UHD 770 (2x) with
    // identical images. LARECOMP_VK_LEAN_USAGE / LARECOMP_VK_SMAA_STENCIL / LARECOMP_NO_FRAME_CLEAR =0 / =1 override.
    bool igpu = g_vk.props.deviceType == VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU;
    const char *e = getenv("LARECOMP_VK_LEAN_USAGE");
    g_vk.lean_usage = e && *e ? atoi(e) != 0 : igpu;
    e = getenv("LARECOMP_VK_SMAA_STENCIL");
    g_vk.smaa_stencil = e && *e ? atoi(e) != 0 : igpu;
    e = getenv("LARECOMP_NO_FRAME_CLEAR");
    g_vk.no_frame_clear = e && *e ? atoi(e) != 0 : igpu;
    LOG("[vk] lean usage %s, SMAA stencil %s, per-frame target clears %s (%s GPU)\n", g_vk.lean_usage ? "on" : "off",
        g_vk.smaa_stencil ? "on" : "off", g_vk.no_frame_clear ? "off" : "on", igpu ? "integrated" : "not an integrated");
}

static bool g_fault_ext;
// After VK_ERROR_DEVICE_LOST: what the driver says faulted (VK_EXT_device_fault), into the log.
void vk_device_fault_report(void) {
    static int once;
    if (once++ || !g_fault_ext) return;
    PFN_vkGetDeviceFaultInfoEXT get = (PFN_vkGetDeviceFaultInfoEXT)vkGetDeviceProcAddr(g_vk.dev, "vkGetDeviceFaultInfoEXT");
    if (!get) return;
    VkDeviceFaultCountsEXT c = {.sType = VK_STRUCTURE_TYPE_DEVICE_FAULT_COUNTS_EXT};
    if (get(g_vk.dev, &c, NULL) != VK_SUCCESS) { LOG("[vk] device fault: no info\n"); return; }
    VkDeviceFaultAddressInfoEXT addr[16];
    VkDeviceFaultVendorInfoEXT vend[16];
    if (c.addressInfoCount > 16) c.addressInfoCount = 16;
    if (c.vendorInfoCount > 16) c.vendorInfoCount = 16;
    c.vendorBinarySize = 0;
    VkDeviceFaultInfoEXT info = {.sType = VK_STRUCTURE_TYPE_DEVICE_FAULT_INFO_EXT, .pAddressInfos = addr, .pVendorInfos = vend};
    if (get(g_vk.dev, &c, &info) != VK_SUCCESS && 0) return;
    LOG("[vk] device fault: %s\n", info.description);
    static const char *const kind[] = {"none", "read invalid", "write invalid", "execute invalid", "ip unknown", "ip invalid", "ip valid"};
    for (uint32_t i = 0; i < c.addressInfoCount; i++)
        LOG("[vk]   address %s %#llx (precision %#llx)\n", addr[i].addressType < 7 ? kind[addr[i].addressType] : "?",
            (unsigned long long)addr[i].reportedAddress, (unsigned long long)addr[i].addressPrecision);
    for (uint32_t i = 0; i < c.vendorInfoCount; i++)
        LOG("[vk]   vendor: %s (code %#llx data %#llx)\n", vend[i].description, (unsigned long long)vend[i].vendorFaultCode,
            (unsigned long long)vend[i].vendorFaultData);
}

// Each memory heap: its size, the driver's budget for this process (smaller when other programs hold that memory),
// this process's use and the part SkywardRecomp allocated through VMA. Logged at start and when an allocation fails
// (issue #45: out of device memory on a 6 GB GTX 1060 - our own use, or other programs'?).
void vk_log_memory(const char *why) {
    if (!g_vk.vma) return;
    const VkPhysicalDeviceMemoryProperties *mp;
    vmaGetMemoryProperties(g_vk.vma, &mp);
    VmaBudget b[VK_MAX_MEMORY_HEAPS];
    vmaGetHeapBudgets(g_vk.vma, b);
    for (uint32_t i = 0; i < mp->memoryHeapCount; i++)
        LOG("[vk] memory (%s) heap %u %s: %llu MB, budget %llu MB, in use %llu MB, ours %llu MB in %u allocations\n", why, i,
            mp->memoryHeaps[i].flags & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT ? "device-local" : "system",
            (unsigned long long)(mp->memoryHeaps[i].size >> 20), (unsigned long long)(b[i].budget >> 20),
            (unsigned long long)(b[i].usage >> 20), (unsigned long long)(b[i].statistics.allocationBytes >> 20),
            b[i].statistics.allocationCount);
}

// This app's own VRAM: the device-local heaps' VMA allocations (textures, buffers, render targets this runtime created),
// not the card's whole use - other programs share the GPU. The benchmark overlay prints this (runtime/bench_hud.c), so a
// reading is about this app; mem_info_vram_used from sysfs counts every process on the card.
uint64_t renderer_vram_own(void) {
    if (!g_vk.vma) return 0;
    const VkPhysicalDeviceMemoryProperties *mp;
    vmaGetMemoryProperties(g_vk.vma, &mp);
    VmaBudget b[VK_MAX_MEMORY_HEAPS];
    vmaGetHeapBudgets(g_vk.vma, b);
    uint64_t own = 0;
    for (uint32_t i = 0; i < mp->memoryHeapCount && i < VK_MAX_MEMORY_HEAPS; i++)
        if (mp->memoryHeaps[i].flags & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT) own += b[i].statistics.allocationBytes;
    return own;
}

// ---- pipeline cache file
#define PCACHE_FILE "cache/vk_pipelines.bin"
#define PCACHE_TAG "cache/vk_pipelines.bin.tag"
static size_t pcache_saved;  // bytes of the last save (or load)
void vk_pipeline_cache_save(void);

static void pipeline_cache_tag(char *out, size_t n) {
    char gpu[400], uuid[2 * VK_UUID_SIZE + 1];
    for (int i = 0; i < VK_UUID_SIZE; i++) snprintf(uuid + 2 * i, 3, "%02x", g_vk.props.pipelineCacheUUID[i]);
    snprintf(gpu, sizeof gpu, "%s, vendor %x device %x, driver %u, cache %s", g_vk.props.deviceName, g_vk.props.vendorID,
             g_vk.props.deviceID, g_vk.props.driverVersion, uuid);
    shader_cache_tag(out, n, gpu);
}

static uint64_t pcache_saved_ns;  // when (SDL_GetTicksNS) the file was last written, or the cache loaded

// Looks every 10 s (a thread of its own, never the game's or the render thread): the cache is written when it grew
// 1 MB, or a minute after it first grew (pcache_policy.h), so a crash loses seconds of shader work, not minutes.
static void *pipeline_cache_saver(void *a) {
    (void)a;
    for (;;) {
        SDL_Delay(10000);
        if (rq_stopping()) break;  // (quitting: backend_quit saves it)
        size_t sz = 0;
        if (vkGetPipelineCacheData(g_vk.dev, g_vk.pcache, &sz, NULL) != VK_SUCCESS) continue;
        if (pcache_should_save(sz, pcache_saved, (double)(SDL_GetTicksNS() - pcache_saved_ns) * 1e-9)) vk_pipeline_cache_save();
    }
    return NULL;
}

static void create_device(void) {
    uint32_t ne = 0;
    vkEnumerateDeviceExtensionProperties(g_vk.phys, NULL, &ne, NULL);
    VkExtensionProperties *ep = calloc(ne, sizeof *ep);
    vkEnumerateDeviceExtensionProperties(g_vk.phys, NULL, &ne, ep);
    const char *ext[40];
    uint32_t n_ext = 0;
    ext[n_ext++] = VK_KHR_SWAPCHAIN_EXTENSION_NAME;
    g_vk.custom_border = has_ext(ep, ne, VK_EXT_CUSTOM_BORDER_COLOR_EXTENSION_NAME);
    if (g_vk.custom_border) ext[n_ext++] = VK_EXT_CUSTOM_BORDER_COLOR_EXTENSION_NAME;
    g_vk.divisor = has_ext(ep, ne, VK_EXT_VERTEX_ATTRIBUTE_DIVISOR_EXTENSION_NAME);
    if (g_vk.divisor) ext[n_ext++] = VK_EXT_VERTEX_ATTRIBUTE_DIVISOR_EXTENSION_NAME;
    g_vk.host_import = has_ext(ep, ne, VK_EXT_EXTERNAL_MEMORY_HOST_EXTENSION_NAME);  // guest heap as a GPU buffer (exec.c)
    if (g_vk.host_import) ext[n_ext++] = VK_EXT_EXTERNAL_MEMORY_HOST_EXTENSION_NAME;
    bool fault = has_ext(ep, ne, VK_EXT_DEVICE_FAULT_EXTENSION_NAME);  // device-lost diagnostics (vk_device_fault_report)
    if (fault) ext[n_ext++] = VK_EXT_DEVICE_FAULT_EXTENSION_NAME;
    g_fault_ext = fault;
    bool budget = has_ext(ep, ne, VK_EXT_MEMORY_BUDGET_EXTENSION_NAME);  // (real per-heap budgets: vk_log_memory)
    if (budget) ext[n_ext++] = VK_EXT_MEMORY_BUDGET_EXTENSION_NAME;
    // VK_KHR_push_descriptor: the FSR 3.1 frame-interpolation passes push every descriptor through it (frameinterp.c);
    // without it frame generation stays off with a reason, nothing else changes.
    if (has_ext(ep, ne, VK_KHR_PUSH_DESCRIPTOR_EXTENSION_NAME)) {
        VkPhysicalDevicePushDescriptorPropertiesKHR pd = {
            .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PUSH_DESCRIPTOR_PROPERTIES_KHR};
        VkPhysicalDeviceProperties2 pp = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &pd};
        vkGetPhysicalDeviceProperties2(g_vk.phys, &pp);
        ext[n_ext++] = VK_KHR_PUSH_DESCRIPTOR_EXTENSION_NAME;
        framegen_push_descriptor = true;
        framegen_max_push_descriptors = pd.maxPushDescriptors;
    }
#ifdef VK_KHR_PRESENT_MODE_FIFO_LATEST_READY_EXTENSION_NAME
    // Tear-free presents above the display's refresh where MAILBOX is missing (Windows AMD lists none): the surface
    // offers FIFO_LATEST_READY, which shows only the latest ready image at each vblank. 0: no extension, 1: KHR, 2: EXT.
    int fifo_latest_ext = has_ext(ep, ne, VK_KHR_PRESENT_MODE_FIFO_LATEST_READY_EXTENSION_NAME) ? 1
                         : has_ext(ep, ne, VK_EXT_PRESENT_MODE_FIFO_LATEST_READY_EXTENSION_NAME) ? 2 : 0;
#else
    int fifo_latest_ext = 0;  // (headers older than the extension: mailbox / immediate as before)
#endif
    bool has_antilag = false;
#ifdef VK_AMD_anti_lag
    // Anti-Lag 2: AMD only, on by default (Antilag row in the menu, LARECOMP_VK_ANTILAG=0 off). Cuts the render
    // queue just before present.
    const char *antilag_e = getenv("LARECOMP_VK_ANTILAG");
    has_antilag = g_vk.props.vendorID == 0x1002 && has_ext(ep, ne, VK_AMD_ANTI_LAG_EXTENSION_NAME) && g_settings.anti_lag &&
                  !(antilag_e && *antilag_e && !atoi(antilag_e));
    if (has_antilag) ext[n_ext++] = VK_AMD_ANTI_LAG_EXTENSION_NAME;
    g_vk.antilag = has_antilag;
#else
    if (getenv("LARECOMP_VK_ANTILAG")) LOG("[vk] anti-lag 2: this build's headers have no VK_AMD_anti_lag\n");
#endif
    // pipeline-building features: logged below (issue #92); dynamic vertex input used, the library one only measured
    bool vids_ext = has_ext(ep, ne, VK_EXT_VERTEX_INPUT_DYNAMIC_STATE_EXTENSION_NAME);
#ifdef VK_EXT_graphics_pipeline_library
    bool gpl_ext = has_ext(ep, ne, VK_EXT_GRAPHICS_PIPELINE_LIBRARY_EXTENSION_NAME) &&
                   has_ext(ep, ne, VK_KHR_PIPELINE_LIBRARY_EXTENSION_NAME);
#endif
#ifdef VK_EXT_extended_dynamic_state3
    bool eds3_ext = has_ext(ep, ne, VK_EXT_EXTENDED_DYNAMIC_STATE_3_EXTENSION_NAME);
#endif
#ifdef VK_KHR_cooperative_matrix
    bool coop_ext = has_ext(ep, ne, VK_KHR_COOPERATIVE_MATRIX_EXTENSION_NAME);
    if (coop_ext) ext[n_ext++] = VK_KHR_COOPERATIVE_MATRIX_EXTENSION_NAME;
#endif
#ifdef VK_EXT_primitive_topology_list_restart
    bool list_restart_ext = has_ext(ep, ne, VK_EXT_PRIMITIVE_TOPOLOGY_LIST_RESTART_EXTENSION_NAME);
#endif
#ifdef __linux__
    // the guest heap as driver memory mapped at HEAP_BASE (exec.c backend_guest_heap_prepare)
    g_vk.dmabuf = has_ext(ep, ne, VK_KHR_EXTERNAL_MEMORY_FD_EXTENSION_NAME) &&
                  has_ext(ep, ne, VK_EXT_EXTERNAL_MEMORY_DMA_BUF_EXTENSION_NAME);
    if (g_vk.dmabuf) {
        ext[n_ext++] = VK_KHR_EXTERNAL_MEMORY_FD_EXTENSION_NAME;
        ext[n_ext++] = VK_EXT_EXTERNAL_MEMORY_DMA_BUF_EXTENSION_NAME;
    }
    // ... mapped there by the driver itself (its own DRM file, as every vkMapMemory), not through the dma-buf (issue #92)
    // (older Vulkan headers, e.g. a distro's, lack it: then the dma-buf mapping only)
#ifdef VK_EXT_map_memory_placed
    bool placed_ext = has_ext(ep, ne, VK_EXT_MAP_MEMORY_PLACED_EXTENSION_NAME) && has_ext(ep, ne, VK_KHR_MAP_MEMORY_2_EXTENSION_NAME);
#endif
#endif
    free(ep);

    // features the backend relies on (all present on current desktop drivers)
    VkPhysicalDeviceVulkan13Features have13 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES};
    VkPhysicalDeviceVulkan12Features have12 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES, .pNext = &have13};
    VkPhysicalDeviceVulkan11Features have11 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES, .pNext = &have12};
    VkPhysicalDeviceFeatures2 have = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &have11};
#if defined(__linux__) && defined(VK_EXT_map_memory_placed)
    VkPhysicalDeviceMapMemoryPlacedFeaturesEXT have_placed = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAP_MEMORY_PLACED_FEATURES_EXT};
    if (placed_ext) have13.pNext = &have_placed;
#endif
#ifdef VK_KHR_cooperative_matrix
    VkPhysicalDeviceCooperativeMatrixFeaturesKHR have_coop = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_COOPERATIVE_MATRIX_FEATURES_KHR};
    if (coop_ext) have_coop.pNext = have.pNext, have.pNext = &have_coop;
#endif
#ifdef VK_KHR_PRESENT_MODE_FIFO_LATEST_READY_EXTENSION_NAME
    VkPhysicalDevicePresentModeFifoLatestReadyFeaturesKHR have_fifo = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PRESENT_MODE_FIFO_LATEST_READY_FEATURES_KHR};
    if (fifo_latest_ext) have_fifo.pNext = have.pNext, have.pNext = &have_fifo;
#endif
    VkPhysicalDeviceVertexInputDynamicStateFeaturesEXT have_vids = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VERTEX_INPUT_DYNAMIC_STATE_FEATURES_EXT};
    if (vids_ext) have_vids.pNext = have.pNext, have.pNext = &have_vids;
#ifdef VK_EXT_graphics_pipeline_library
    VkPhysicalDeviceGraphicsPipelineLibraryFeaturesEXT have_gpl = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_GRAPHICS_PIPELINE_LIBRARY_FEATURES_EXT};
    if (gpl_ext) have_gpl.pNext = have.pNext, have.pNext = &have_gpl;
#endif
#ifdef VK_EXT_extended_dynamic_state3
    VkPhysicalDeviceExtendedDynamicState3FeaturesEXT have_eds3 = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTENDED_DYNAMIC_STATE_3_FEATURES_EXT};
    if (eds3_ext) have_eds3.pNext = have.pNext, have.pNext = &have_eds3;
#endif
#ifdef VK_EXT_primitive_topology_list_restart
    VkPhysicalDevicePrimitiveTopologyListRestartFeaturesEXT have_lr = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PRIMITIVE_TOPOLOGY_LIST_RESTART_FEATURES_EXT};
    if (list_restart_ext) have_lr.pNext = have.pNext, have.pNext = &have_lr;
#endif
    vkGetPhysicalDeviceFeatures2(g_vk.phys, &have);
#ifdef VK_EXT_primitive_topology_list_restart
    g_vk.list_restart = list_restart_ext && have_lr.primitiveTopologyListRestart;
    if (g_vk.list_restart) ext[n_ext++] = VK_EXT_PRIMITIVE_TOPOLOGY_LIST_RESTART_EXTENSION_NAME;
#endif
#ifdef VK_KHR_PRESENT_MODE_FIFO_LATEST_READY_EXTENSION_NAME
    g_vk.fifo_latest = fifo_latest_ext && have_fifo.presentModeFifoLatestReady;
    if (g_vk.fifo_latest)
        ext[n_ext++] = fifo_latest_ext == 1 ? VK_KHR_PRESENT_MODE_FIFO_LATEST_READY_EXTENSION_NAME
                                            : VK_EXT_PRESENT_MODE_FIFO_LATEST_READY_EXTENSION_NAME;
#endif
    {   // what the driver offers for building pipelines (one line, for #92 reports)
        VkPhysicalDeviceDriverProperties drv = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES};
        VkPhysicalDeviceProperties2 pr = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &drv};
        char gpl[96] = "no extension", eds3[160] = "no extension";
#ifdef VK_EXT_graphics_pipeline_library
        VkPhysicalDeviceGraphicsPipelineLibraryPropertiesEXT gplp = {
            .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_GRAPHICS_PIPELINE_LIBRARY_PROPERTIES_EXT};
        if (gpl_ext) gplp.pNext = pr.pNext, pr.pNext = &gplp;
#else
        snprintf(gpl, sizeof gpl, "not in this build's headers");
#endif
#ifndef VK_EXT_extended_dynamic_state3
        snprintf(eds3, sizeof eds3, "not in this build's headers");
#endif
        vkGetPhysicalDeviceProperties2(g_vk.phys, &pr);
#ifdef VK_EXT_graphics_pipeline_library
        if (gpl_ext)
            snprintf(gpl, sizeof gpl, "%s (fast linking %s, independent interpolation decoration %s)",
                     have_gpl.graphicsPipelineLibrary ? "yes" : "no", gplp.graphicsPipelineLibraryFastLinking ? "yes" : "no",
                     gplp.graphicsPipelineLibraryIndependentInterpolationDecoration ? "yes" : "no");
#endif
#ifdef VK_EXT_extended_dynamic_state3
        if (eds3_ext)
            snprintf(eds3, sizeof eds3, "polygon mode %d, samples %d, alpha to coverage %d, blend enable %d, "
                     "blend equation %d, write mask %d", have_eds3.extendedDynamicState3PolygonMode,
                     have_eds3.extendedDynamicState3RasterizationSamples, have_eds3.extendedDynamicState3AlphaToCoverageEnable,
                     have_eds3.extendedDynamicState3ColorBlendEnable, have_eds3.extendedDynamicState3ColorBlendEquation,
                     have_eds3.extendedDynamicState3ColorWriteMask);
#endif
        LOG("[vk] driver %s %s; graphics pipeline library: %s; vertex input dynamic state: %s; extended dynamic state 3: %s\n",
            drv.driverName, drv.driverInfo, gpl, vids_ext ? (have_vids.vertexInputDynamicState ? "yes" : "no") : "no extension",
            eds3);
    }
    {   // dynamic vertex input (exec.c): fewer pipelines; LARECOMP_VK_DYN_VERTEX=0 keeps the layout in each pipeline
        const char *e = getenv("LARECOMP_VK_DYN_VERTEX");
        bool off = e && *e && !atoi(e);
        // Intel's frozen Windows driver for its older integrated GPUs (UHD 630, Ice Lake...: Vulkan 1.3.215 and older)
        // draws nothing with it - a black picture (#8, #357); LARECOMP_VK_DYN_VERTEX=1 still turns it on there
        bool intel_legacy = false;
#ifdef _WIN32
        intel_legacy = g_vk.props.vendorID == 0x8086 && g_vk.props.apiVersion <= VK_MAKE_API_VERSION(0, 1, 3, 215);
#endif
        if (intel_legacy && !(e && *e)) off = true;
        g_vk.vids = vids_ext && have_vids.vertexInputDynamicState && !off;
        if (g_vk.vids) ext[n_ext++] = VK_EXT_VERTEX_INPUT_DYNAMIC_STATE_EXTENSION_NAME;
        else LOG("[vk] vertex input: in each pipeline (%s)\n",
                 intel_legacy && !(e && *e) ? "Intel's older Windows driver: drew nothing with it" :
                 off ? "LARECOMP_VK_DYN_VERTEX=0" :
                 !vids_ext ? "no VK_EXT_vertex_input_dynamic_state" : "vertexInputDynamicState not supported");
    }
#ifdef VK_EXT_graphics_pipeline_library
    // Enable GPL when supported (without running the probe unless asked): Mesa RADV 26.3.x leaves its internal
    // ps_epilogs table NULL without it and segfaults in radv_CmdDrawIndexed on discard + gl_FragDepth + partial writeMask.
    bool enable_gpl = gpl_ext && have_gpl.graphicsPipelineLibrary;
    {   // LARECOMP_VK_GPL_PROBE=1: library builds timed after shader preparation (exec.c gpl_probe)
        const char *e = getenv("LARECOMP_VK_GPL_PROBE");
        if (e && atoi(e)) {
            g_vk.gpl_probe = enable_gpl;
            if (!g_vk.gpl_probe) LOG("[gpl] probe: the driver has no graphics pipeline library; skipped\n");
        }
    }
    if (enable_gpl) {
        ext[n_ext++] = VK_KHR_PIPELINE_LIBRARY_EXTENSION_NAME;
        ext[n_ext++] = VK_EXT_GRAPHICS_PIPELINE_LIBRARY_EXTENSION_NAME;
    }
#else
    if (getenv("LARECOMP_VK_GPL_PROBE") && atoi(getenv("LARECOMP_VK_GPL_PROBE"))) LOG("[gpl] probe: this build's Vulkan headers have no graphics pipeline library; skipped\n");
#endif
#if defined(__linux__) && defined(VK_EXT_map_memory_placed)
    have13.pNext = NULL;
    g_vk.map_placed = placed_ext && have_placed.memoryMapPlaced;
    g_vk.unmap_reserve = g_vk.map_placed && have_placed.memoryUnmapReserve;
    if (g_vk.map_placed) {
        ext[n_ext++] = VK_KHR_MAP_MEMORY_2_EXTENSION_NAME;
        ext[n_ext++] = VK_EXT_MAP_MEMORY_PLACED_EXTENSION_NAME;
    }
#endif
    bool probe;
    g_vk.lazy_heap = lazy_heap_predicted(budget, &probe);
    g_vk.heap_probe = !g_vk.lazy_heap && probe && g_vk.host_import && have12.bufferDeviceAddress;
    g_vk.bda = (g_vk.lazy_heap || g_vk.heap_probe) && have12.bufferDeviceAddress;
    VkPhysicalDeviceVertexAttributeDivisorFeaturesEXT div = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VERTEX_ATTRIBUTE_DIVISOR_FEATURES_EXT,
        .vertexAttributeInstanceRateDivisor = VK_TRUE, .vertexAttributeInstanceRateZeroDivisor = VK_FALSE};
    VkPhysicalDeviceCustomBorderColorFeaturesEXT cbc = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_CUSTOM_BORDER_COLOR_FEATURES_EXT, .customBorderColors = VK_TRUE,
        .customBorderColorWithoutFormat = VK_TRUE, .pNext = g_vk.divisor ? &div : NULL};
    VkPhysicalDeviceVulkan13Features f13 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
                                            .dynamicRendering = VK_TRUE, .synchronization2 = VK_TRUE,
                                            .shaderDemoteToHelperInvocation = VK_TRUE, .shaderTerminateInvocation = VK_TRUE,
                                            .subgroupSizeControl = have13.subgroupSizeControl,
                                            .computeFullSubgroups = have13.computeFullSubgroups,
                                            .maintenance4 = VK_TRUE,
                                            .pNext = g_vk.custom_border ? (void *)&cbc : g_vk.divisor ? (void *)&div : NULL};
    VkPhysicalDeviceVulkan12Features f12 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
                                            .timelineSemaphore = VK_TRUE, .samplerMirrorClampToEdge = VK_TRUE,
                                            // no shader uses 8-bit types: ask only for what the driver has (Turnip on
                                            // Adreno 830 lacks uniformAndStorageBuffer8BitAccess, #18)
                                            .shaderFloat16 = have12.shaderFloat16,
                                            .shaderInt8 = have12.shaderInt8,
                                            .shaderSubgroupExtendedTypes = have12.shaderSubgroupExtendedTypes,
                                            .uniformAndStorageBuffer8BitAccess = have12.uniformAndStorageBuffer8BitAccess,
                                            .storageBuffer8BitAccess = have12.storageBuffer8BitAccess,
                                            .scalarBlockLayout = VK_TRUE, .bufferDeviceAddress = g_vk.bda, .pNext = &f13};
    VkPhysicalDeviceVulkan11Features f11 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES,
                                            .storageBuffer16BitAccess = VK_TRUE,
                                            .uniformAndStorageBuffer16BitAccess = have11.uniformAndStorageBuffer16BitAccess,
                                            .pNext = &f12};
    VkPhysicalDeviceFaultFeaturesEXT ff = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FAULT_FEATURES_EXT, .deviceFault = VK_TRUE,
                                           .pNext = &f11};
    VkPhysicalDeviceFeatures2 f = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = fault ? (void *)&ff : (void *)&f11};
#if defined(__linux__) && defined(VK_EXT_map_memory_placed)
    VkPhysicalDeviceMapMemoryPlacedFeaturesEXT placed = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAP_MEMORY_PLACED_FEATURES_EXT,
                                                         .memoryMapPlaced = VK_TRUE, .memoryUnmapReserve = g_vk.unmap_reserve,
                                                         .pNext = f.pNext};
    if (g_vk.map_placed) f.pNext = &placed;
#endif
#ifdef VK_KHR_PRESENT_MODE_FIFO_LATEST_READY_EXTENSION_NAME
    VkPhysicalDevicePresentModeFifoLatestReadyFeaturesKHR en_fifo = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PRESENT_MODE_FIFO_LATEST_READY_FEATURES_KHR,
        .presentModeFifoLatestReady = VK_TRUE};
    if (g_vk.fifo_latest) en_fifo.pNext = f.pNext, f.pNext = &en_fifo;
#endif
#ifdef VK_EXT_primitive_topology_list_restart
    VkPhysicalDevicePrimitiveTopologyListRestartFeaturesEXT en_lr = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PRIMITIVE_TOPOLOGY_LIST_RESTART_FEATURES_EXT,
        .primitiveTopologyListRestart = VK_TRUE};
    if (g_vk.list_restart) en_lr.pNext = f.pNext, f.pNext = &en_lr;
#endif
    VkPhysicalDeviceVertexInputDynamicStateFeaturesEXT en_vids = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VERTEX_INPUT_DYNAMIC_STATE_FEATURES_EXT, .vertexInputDynamicState = VK_TRUE};
    if (g_vk.vids) en_vids.pNext = f.pNext, f.pNext = &en_vids;
#ifdef VK_AMD_anti_lag
    VkPhysicalDeviceAntiLagFeaturesAMD en_antilag = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ANTI_LAG_FEATURES_AMD, .antiLag = VK_TRUE};
    if (has_antilag) en_antilag.pNext = f.pNext, f.pNext = &en_antilag;
#endif
#ifdef VK_EXT_graphics_pipeline_library
    VkPhysicalDeviceGraphicsPipelineLibraryFeaturesEXT en_gpl = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_GRAPHICS_PIPELINE_LIBRARY_FEATURES_EXT, .graphicsPipelineLibrary = VK_TRUE};
    if (enable_gpl) en_gpl.pNext = f.pNext, f.pNext = &en_gpl;
#endif
#ifdef VK_KHR_cooperative_matrix
    VkPhysicalDeviceCooperativeMatrixFeaturesKHR en_coop = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_COOPERATIVE_MATRIX_FEATURES_KHR,
        .cooperativeMatrix = have_coop.cooperativeMatrix};
    if (coop_ext && have_coop.cooperativeMatrix) en_coop.pNext = f.pNext, f.pNext = &en_coop;
#endif
    VkPhysicalDeviceFeatures *b = &f.features, *h = &have.features;
    b->independentBlend = h->independentBlend;
    b->dualSrcBlend = h->dualSrcBlend;
    b->fillModeNonSolid = h->fillModeNonSolid;
    b->samplerAnisotropy = h->samplerAnisotropy;
    b->textureCompressionBC = h->textureCompressionBC;
    b->logicOp = h->logicOp;
    b->shaderInt64 = h->shaderInt64;
    b->shaderInt16 = h->shaderInt16;
    b->shaderStorageImageReadWithoutFormat = h->shaderStorageImageReadWithoutFormat;
    b->shaderStorageImageWriteWithoutFormat = h->shaderStorageImageWriteWithoutFormat;
    b->depthBiasClamp = h->depthBiasClamp;
    g_vk.depth_clamp = b->depthClamp = h->depthClamp;
    b->largePoints = h->largePoints;
    b->wideLines = h->wideLines;
    b->imageCubeArray = h->imageCubeArray;
    b->sampleRateShading = h->sampleRateShading;
    b->fragmentStoresAndAtomics = h->fragmentStoresAndAtomics;
    b->vertexPipelineStoresAndAtomics = h->vertexPipelineStoresAndAtomics;
    b->robustBufferAccess = h->robustBufferAccess;  // guest shaders index cbufs freely: keep OOB reads harmless
    g_vk.ssbo_chunks = h->fragmentStoresAndAtomics && h->vertexPipelineStoresAndAtomics && h->robustBufferAccess;
    g_vk.logic_op = h->logicOp;
    b->shaderClipDistance = h->shaderClipDistance;
    if (!h->shaderInt64) LOG("[vk] warning: no shaderInt64 (64-bit address math in shaders)\n");
    float prio = 1.0f;
    VkDeviceQueueCreateInfo qi = {.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueFamilyIndex = g_vk.qfam,
                                  .queueCount = 1, .pQueuePriorities = &prio};
    n_ext = dlss_device_extensions(g_vk.inst, g_vk.phys, ext, n_ext, 40);  // (NGX's own list: only when DLSS runs, dlss.c)
    VkDeviceCreateInfo di = {.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .pNext = &f, .queueCreateInfoCount = 1,
                             .pQueueCreateInfos = &qi, .enabledExtensionCount = n_ext, .ppEnabledExtensionNames = ext};
    VK_CHECK(vkCreateDevice(g_vk.phys, &di, NULL, &g_vk.dev));
    vkGetDeviceQueue(g_vk.dev, g_vk.qfam, 0, &g_vk.queue);
    if (framegen_push_descriptor) {
        framegen_push_descriptor_set =
            (PFN_vkCmdPushDescriptorSetKHR)vkGetDeviceProcAddr(g_vk.dev, "vkCmdPushDescriptorSetKHR");
        if (!framegen_push_descriptor_set) {
            LOG("[vk] VK_KHR_push_descriptor present but no vkCmdPushDescriptorSetKHR; frame generation stays off\n");
            framegen_push_descriptor = false;
        } else
            LOG("[vk] push descriptors: %u max, for the frame-interpolation passes\n", framegen_max_push_descriptors);
    }
#ifdef VK_AMD_anti_lag
    if (g_vk.antilag) {
        g_vk.antilag_update = (PFN_vkAntiLagUpdateAMD)vkGetDeviceProcAddr(g_vk.dev, "vkAntiLagUpdateAMD");
        if (g_vk.antilag_update) LOG("[vk] anti-lag 2: on (AMD, VK_AMD_anti_lag)\n");
        else LOG("[vk] anti-lag 2: extension present but vkAntiLagUpdateAMD missing; off\n"), g_vk.antilag = false;
    }
#endif
    if (g_vk.vids) {
        g_vk.set_vertex_input = (PFN_vkCmdSetVertexInputEXT)vkGetDeviceProcAddr(g_vk.dev, "vkCmdSetVertexInputEXT");
        if (!g_vk.set_vertex_input) g_vk.vids = false;
        LOG("[vk] vertex input: %s\n", g_vk.vids ? "dynamic (VK_EXT_vertex_input_dynamic_state)" :
            "in each pipeline (vkCmdSetVertexInputEXT missing)");
    }

    VmaAllocatorCreateInfo ai = {.physicalDevice = g_vk.phys, .device = g_vk.dev, .instance = g_vk.inst,
                                 .vulkanApiVersion = VK_API_VERSION_1_3,
                                 .flags = budget ? VMA_ALLOCATOR_CREATE_EXT_MEMORY_BUDGET_BIT : 0};
    VK_CHECK(vmaCreateAllocator(&ai, &g_vk.vma));
    vk_log_memory("start");

    VkSemaphoreTypeCreateInfo st = {.sType = VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO,
                                    .semaphoreType = VK_SEMAPHORE_TYPE_TIMELINE, .initialValue = 0};
    VkSemaphoreCreateInfo si = {.sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO, .pNext = &st};
    VK_CHECK(vkCreateSemaphore(g_vk.dev, &si, NULL, &g_vk.timeline));
    VkCommandPoolCreateInfo pi = {.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
                                  .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, .queueFamilyIndex = g_vk.qfam};
    VK_CHECK(vkCreateCommandPool(g_vk.dev, &pi, NULL, &g_vk.pool));

    // pipeline cache: cache/vk_pipelines.bin (written by vk_pipeline_cache_save), used only with its tag
    // (vk_pipelines.bin.tag: the translator, the GPU and its driver - another one starts it empty)
    char tag[512];
    pipeline_cache_tag(tag, sizeof tag);
    size_t sz = 0;
    void *data = NULL;
    FILE *fp = shader_cache_tag_ok(PCACHE_TAG, tag) ? fopen(PCACHE_FILE, "rb") : NULL;
    if (!fp && !access(PCACHE_FILE, F_OK)) LOG("[vk] pipeline cache from another build / GPU / driver: starting a new one\n");
    if (fp) {
        fseek(fp, 0, SEEK_END);
        sz = (size_t)ftell(fp);
        fseek(fp, 0, SEEK_SET);
        data = malloc(sz);
        if (fread(data, 1, sz, fp) != sz) sz = 0;
        fclose(fp);
    }
    VkPipelineCacheCreateInfo pc = {.sType = VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO, .initialDataSize = sz,
                                    .pInitialData = data};
    if (vkCreatePipelineCache(g_vk.dev, &pc, NULL, &g_vk.pcache) != VK_SUCCESS) {
        pc.initialDataSize = 0;
        VK_CHECK(vkCreatePipelineCache(g_vk.dev, &pc, NULL, &g_vk.pcache));
    }
    free(data);
    if (pc.initialDataSize) LOG("[vk] pipeline cache: loaded %zu bytes\n", pc.initialDataSize);
    pcache_saved = pc.initialDataSize;
    pcache_saved_ns = SDL_GetTicksNS();
    pthread_t t;  // (kept while it grows, not only at a clean exit)
    pthread_create(&t, NULL, pipeline_cache_saver, NULL);
    pthread_detach(t);
}

// Saved atomically (temp file + rename: a crash mid-write leaves the previous one), with its tag; one save at a time
void vk_pipeline_cache_save(void) {
    static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
    pthread_mutex_lock(&lock);
    size_t sz = 0;
    if (vkGetPipelineCacheData(g_vk.dev, g_vk.pcache, &sz, NULL) == VK_SUCCESS && sz && sz != pcache_saved) {
        void *data = malloc(sz);
        if (vkGetPipelineCacheData(g_vk.dev, g_vk.pcache, &sz, data) == VK_SUCCESS && shader_cache_write(PCACHE_FILE, data, sz)) {
            char tag[512];
            pipeline_cache_tag(tag, sizeof tag);
            if (!shader_cache_tag_ok(PCACHE_TAG, tag)) shader_cache_tag_write(PCACHE_TAG, tag);
            pcache_saved = sz;
            pcache_saved_ns = SDL_GetTicksNS();
            LOG("[vk] pipeline cache: saved %zu bytes\n", sz);
        }
        free(data);
    }
    pthread_mutex_unlock(&lock);
}

// ================================================================== swapchain
// The display's refresh (LARECOMP_INTERP_HZ overrides it, for a run at a fixed cadence): the measure threshold and
// the frame-generation headroom both come from it.
static int interp_display_hz(void) {
    const char *hz_e = getenv("LARECOMP_INTERP_HZ");
    if (hz_e && atoi(hz_e) > 0) return atoi(hz_e);
    const SDL_DisplayMode *dm = SDL_GetCurrentDisplayMode(SDL_GetDisplayForWindow(window));
    return dm ? (int)(dm->refresh_rate + 0.5f) : 0;
}

// runtime/autocal.c: the display's refresh (the same number the frame pacing uses).
int renderer_display_hz(void) { return interp_display_hz(); }

// the frame rate setting runs faster than the display (pace_fast): no FIFO, whose vsync wait would hold the frames at
// the refresh rate and slow the game (its timestep is the target's); the swapchain's choice, to recreate on a change
static bool sc_fast;
// the frame-generation state the swapchain was made with: a maker runs (FIFO) or not; a change recreates it
static bool sc_wait;
static bool sc_vsync;  // the V-Sync setting the swapchain was made with: a change makes a new one (it applies at once)
static bool frames_fast(void) {
    const SDL_DisplayMode *dm = SDL_GetCurrentDisplayMode(SDL_GetDisplayForWindow(window));
    return pace_fast(dm ? (int)(dm->refresh_rate + 0.5f) : 0);
}

// the frame-generation state the swapchain was made with: a maker runs (FIFO) or not; a change recreates it.
// LARECOMP_VK_PRESENT wins (a diagnostic run presents as asked), and then no swapchain is recreated for the maker.
// The game's cadence for the frame generation plan (backend_present_now, fg_wait_present_now): the fps setting's
// target, 60 with Auto (the game's own 60 Hz cadence); Unlocked: the display's own rate, so the plan makes no frames
// (the game already runs as fast as the PC allows, up to 240: with 60 the plan made 2-4 window images a game frame
// for 200 fps of real frames).
static int fg_game_hz(void) {
    int t = rt_fps_target();
    if (t == FPS_UNLOCKED) {
        int d = interp_display_hz();
        return d > 0 ? d : 60;
    }
    return t >= 24 ? t : 60;
}

static bool fg_wait_present_now(void) {
    if (getenv("LARECOMP_VK_PRESENT")) return false;
    return framegen_sched_wants_wait_present(fg_game_hz(), interp_display_hz());
}

static VkPresentModeKHR present_mode(void) {
    // MAILBOX by default: the game paces itself (vi.c's emulated 60 Hz vsync), and with FIFO every submission
    // queued behind the one waiting for a window image, so the game's fence waits followed the presentation engine:
    // a throttled / captured / busy compositor slowed the whole game (4-21 fps with the GPU mostly idle; mailbox:
    // 60). No tearing. LARECOMP_VK_PRESENT=fifo|immediate|mailbox|fifo-latest to choose.
    const char *e = getenv("LARECOMP_VK_PRESENT");
    VkPresentModeKHR want;
    if (e) {
        // (an explicit override wins, for a diagnostic run; frame generation then presents as asked)
        want = !strcmp(e, "mailbox") ? VK_PRESENT_MODE_MAILBOX_KHR
             : !strcmp(e, "immediate") ? VK_PRESENT_MODE_IMMEDIATE_KHR
#ifdef VK_KHR_PRESENT_MODE_FIFO_LATEST_READY_EXTENSION_NAME
             : !strcmp(e, "fifo-latest") ? VK_PRESENT_MODE_FIFO_LATEST_READY_KHR
#endif
             : VK_PRESENT_MODE_FIFO_KHR;
    } else if (fg_wait_present_now()) {
        // A frame maker runs: the display shows every queued image in order, one refresh each - MAILBOX would drop the
        // made frames the maker exists to show (plan todo 10's present rule).
        want = VK_PRESENT_MODE_FIFO_KHR;
    } else {
        want = g_settings.vsync ? VK_PRESENT_MODE_FIFO_KHR : VK_PRESENT_MODE_MAILBOX_KHR;
    }
    uint32_t n = 0;
    vkGetPhysicalDeviceSurfacePresentModesKHR(g_vk.phys, g_vk.surface, &n, NULL);
    VkPresentModeKHR m[16];
    if (n > 16) n = 16;
    vkGetPhysicalDeviceSurfacePresentModesKHR(g_vk.phys, g_vk.surface, &n, m);
    sc_fast = frames_fast();
    sc_wait = fg_wait_present_now();
    sc_vsync = g_settings.vsync;
    for (uint32_t i = 0; i < n; i++) if (m[i] == want) return want;
#ifdef VK_KHR_PRESENT_MODE_FIFO_LATEST_READY_EXTENSION_NAME
    // No MAILBOX and frames above the refresh (Unlocked at 3x/4x): FIFO_LATEST_READY keeps the picture whole, and its
    // presents don't wait a vsync each - IMMEDIATE tore the image there (the tear sits still near 60 fps).
    if (sc_fast && !e && g_vk.fifo_latest)
        for (uint32_t i = 0; i < n; i++) if (m[i] == VK_PRESENT_MODE_FIFO_LATEST_READY_KHR) return m[i];
#endif
    for (uint32_t i = 0; i < n && sc_fast && !e; i++) if (m[i] == VK_PRESENT_MODE_IMMEDIATE_KHR) return m[i];  // (no mailbox)
    return VK_PRESENT_MODE_FIFO_KHR;
}

static void create_swapchain(void) {
    VkSurfaceCapabilitiesKHR caps;
    VK_CHECK(vkGetPhysicalDeviceSurfaceCapabilitiesKHR(g_vk.phys, g_vk.surface, &caps));
    int w, h;
    SDL_GetWindowSizeInPixels(window, &w, &h);
    VkExtent2D ext = caps.currentExtent.width != UINT32_MAX ? caps.currentExtent : (VkExtent2D){(uint32_t)w, (uint32_t)h};
    if (!ext.width || !ext.height) return;  // minimised
    uint32_t nf = 0;
    vkGetPhysicalDeviceSurfaceFormatsKHR(g_vk.phys, g_vk.surface, &nf, NULL);
    VkSurfaceFormatKHR fmts[64];
    if (nf > 64) nf = 64;
    vkGetPhysicalDeviceSurfaceFormatsKHR(g_vk.phys, g_vk.surface, &nf, fmts);
    // scanout shows the bytes the game wrote (see the raw views in the present pass): a UNORM swapchain like Metal's
    VkSurfaceFormatKHR sf = fmts[0];
    for (uint32_t i = 0; i < nf; i++)
        if (fmts[i].format == VK_FORMAT_B8G8R8A8_UNORM && fmts[i].colorSpace == VK_COLOR_SPACE_SRGB_NONLINEAR_KHR) { sf = fmts[i]; break; }
    uint32_t count = caps.minImageCount + 1;
    if (caps.maxImageCount && count > caps.maxImageCount) count = caps.maxImageCount;
    if (count > 8) count = 8;
    VkSwapchainKHR old = g_vk.swapchain;
    VkSwapchainCreateInfoKHR ci = {
        .sType = VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR, .surface = g_vk.surface, .minImageCount = count,
        .imageFormat = sf.format, .imageColorSpace = sf.colorSpace, .imageExtent = ext, .imageArrayLayers = 1,
        .imageUsage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT,
        .imageSharingMode = VK_SHARING_MODE_EXCLUSIVE, .preTransform = caps.currentTransform,
        .compositeAlpha = VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR, .presentMode = present_mode(), .clipped = VK_TRUE,
        .oldSwapchain = old};
    VK_CHECK(vkCreateSwapchainKHR(g_vk.dev, &ci, NULL, &g_vk.swapchain));
    static const char *const modes[] = {"immediate", "mailbox", "fifo", "fifo-relaxed"};
    const char *mode = ci.presentMode < 4 ? modes[ci.presentMode] : "other present mode";
#ifdef VK_KHR_PRESENT_MODE_FIFO_LATEST_READY_EXTENSION_NAME
    if (ci.presentMode == VK_PRESENT_MODE_FIFO_LATEST_READY_KHR) mode = "fifo-latest-ready";
#endif
    LOG("[vk] swapchain %ux%u, %u images, %s\n", ext.width, ext.height, count, mode);
    for (uint32_t i = 0; i < g_vk.sc_count; i++) vkDestroyImageView(g_vk.dev, g_vk.sc_views[i], NULL);
    if (old) vkDestroySwapchainKHR(g_vk.dev, old, NULL);
    g_vk.sc_format = sf.format;
    g_vk.sc_extent = ext;
    g_vk.sc_count = 8;
    vkGetSwapchainImagesKHR(g_vk.dev, g_vk.swapchain, &g_vk.sc_count, g_vk.sc_images);
    for (uint32_t i = 0; i < g_vk.sc_count; i++) {
        VkImageViewCreateInfo vi = {.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = g_vk.sc_images[i],
                                    .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = sf.format,
                                    .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
        VK_CHECK(vkCreateImageView(g_vk.dev, &vi, NULL, &g_vk.sc_views[i]));
    }
}

static void recreate_swapchain(void) {
    rec_drain();  // (every queued present and submission made: the queue is idle for the wait)
    vkDeviceWaitIdle(g_vk.dev);
    create_swapchain();
}

// Time this thread spends waiting here - for a frame slot's GPU work, a window image, the presentation engine -
// counts as idle for the frame pacer (pace.c), like the game's own waits: in FIFO (exclusive fullscreen
// on Windows offers no mailbox) acquire / present block until the display's refresh, and counted as busy that made
// every frame look ~16.6 ms: the game's 30 fps mode outdoors on a fast GPU (issue #44). GPU-bound frames still show
// in the game's GPU counters.
extern __thread uint64_t g_blocked_ns;  // kernel.c
#define WAITING(x) do { uint64_t w0_ = plat_now_ns(); rq_watch(#x, 0); x; rq_watch(NULL, 0); g_blocked_ns += plat_now_ns() - w0_; } while (0)
// the same, also counted by place (dynamic resolution's log / LARECOMP_VK_PROF: 0 frame slot, 1 acquire, 2 present)
uint64_t g_vk_frame_waits[4];
#define WAITING_AT(i, x) do { uint64_t w0_ = plat_now_ns(); rq_watch(#x, 0); x; rq_watch(NULL, 0); uint64_t w1_ = plat_now_ns() - w0_; \
                              g_blocked_ns += w1_; g_vk_frame_waits[i] += w1_; } while (0)

// ================================================================== frames (start screen and game)
// Acquire semaphores rotate per frame in flight; a slot is reused once the submission that waited on it is done.
#define FRAMES 3
static VkSemaphore acquire_sem[FRAMES], done_sem[8];
static uint64_t slot_seq[FRAMES];
static int slot;

static VkSemaphore binary_semaphore(void) {
    VkSemaphoreCreateInfo si = {.sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
    VkSemaphore s;
    VK_CHECK(vkCreateSemaphore(g_vk.dev, &si, NULL, &s));
    return s;
}

static void image_barrier(VkCommandBuffer cb, VkImage img, VkImageLayout from, VkImageLayout to) {
    VkImageMemoryBarrier2 b = {.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2,
                               .srcStageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT, .srcAccessMask = VK_ACCESS_2_MEMORY_WRITE_BIT,
                               .dstStageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT,
                               .dstAccessMask = VK_ACCESS_2_MEMORY_READ_BIT | VK_ACCESS_2_MEMORY_WRITE_BIT,
                               .oldLayout = from, .newLayout = to, .image = img,
                               .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1},
                               .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED};
    VkDependencyInfo di = {.sType = VK_STRUCTURE_TYPE_DEPENDENCY_INFO, .imageMemoryBarrierCount = 1, .pImageMemoryBarriers = &b};
    rec_CmdPipelineBarrier2(cb, &di);
}

// id: frames acquired so far; secondary: the window image's rendering open now is the overlay's (vk_overlay_end), for
// secondary command buffers only; presenter: this frame composes into the presenter's owned picture, not a window
// image; ui_drawn: the menu recorded into the presenter's UI image this frame (composed on the first present)
typedef struct { uint32_t image; VkSemaphore acquired; bool ok, secondary, presenter, ui_drawn; uint64_t id; } Frame;
static Frame cur_frame;
static uint64_t frames;  // (the fps line's counter: game frames since the last line; made presents add from fg_account.h)

// ---- LARECOMP_INTERP (plan todos 5 and 10): measure is the present-seam diagnostic; on/off override the saved
// frame-generation setting, which the scheduler (framegen_sched.c) turns into a maker, a multiplier and a present
// count. Measure presents the real picture again for every window image after the first (no interpolation); on
// presents the real frame and then the maker's made frames. Off, the direct path below is unchanged.
static int interp_env = -1;      // FRAMEGEN_ENV_*; -1: not read yet
static int interp_measure;       // 0: not the measure mode; N > 0: window images one game frame presents
static int interp_measure_hz;    // the refresh the measure count and the stall threshold came from
static FrameGenFrame fg_frame;   // this frame's scheduler answer (framegen_sched_begin_frame)
static uint32_t fg_presents;     // window images this game frame presented (fg_account.h: the FPS counter's share)
static const char *fg_last_why;  // the scheduler's last logged reason
static __thread bool im_in_present;  // (backend_present_now's frames own their presents; the launcher's keep the wait)
static bool im_recreate;             // (this thread's present answered OUT_OF_DATE / SUBOPTIMAL)
static uint64_t im_presents, im_frames, im_t0, im_prev_frame_ns, im_gap_ns;
static const char *interp_measure_why;

static bool interp_measure_on(void) { return interp_env == FRAMEGEN_ENV_MEASURE && interp_measure > 0; }

static void interp_init(void) {
    if (interp_env >= 0) return;
    const char *e = getenv("LARECOMP_INTERP");
    interp_env = framegen_env_of(e);
    interp_measure = 0;
    if (interp_env == FRAMEGEN_ENV_BAD) {
        LOG("[interp] LARECOMP_INTERP=%s: not on/off/measure; the saved frame generation setting is used\n", e ? e : "");
        interp_env = FRAMEGEN_ENV_SETTING;
    }
    if (interp_env != FRAMEGEN_ENV_MEASURE) return;
    int hz = interp_display_hz();
    interp_measure_hz = hz;
    interp_measure = interp_measure_presents(hz, &interp_measure_why);
    if (interp_measure_why) LOG("[interp] measure: %d present per game frame: %s\n", interp_measure, interp_measure_why);
    else LOG("[interp] measure: %d presents per game frame, display %d Hz\n", interp_measure, hz);
}

// The presenter's frame: the game's picture into an owned display-size image. Off (no maker, the launcher, a maker
// failure): the direct path below, which draws into the acquired window image exactly as before.
static Presenter *presenter;
static bool presenter_active(void) { return im_in_present && (interp_measure_on() || fg_frame.presenter); }
// The image this frame's rendering is open on: the presenter's picture, or the acquired window image.
static VkImageView frame_view(void) {
    return cur_frame.presenter ? presenter_picture_view(presenter) : g_vk.sc_views[cur_frame.image];
}

// Acquire the next window image and begin rendering into it (cleared to `clear`). Returns false when there is
// nothing to draw into (minimised window).
bool vk_frame_begin(const float clear[4]) {
    cur_frame.ok = false;
    cur_frame.presenter = false;
    cur_frame.secondary = false;
    cur_frame.ui_drawn = false;
    if (rq_stopping()) return false;  // quitting: no window image after the window closed (#40)
    int w, h;
    SDL_GetWindowSizeInPixels(window, &w, &h);
    if (!w || !h) return false;  // minimised
    // The last present (the recorder's, record.c) must be done before the swapchain is used again - acquire and present
    // on the same swapchain are not allowed at the same time - and it may have asked for a new swapchain.
    // LARECOMP_INTERP=measure: except when the measure presenter owns acquire and present. It presents more images than
    // the game makes frames, and this wait for the last present is exactly the game-to-display coupling the experiment
    // exists to remove; a hang or a lower game frame rate is its answer.
    bool owned = presenter_active();
    if (!owned) WAITING(rec_wait_presents(rec_presents_queued()));
    bool recreated = false;
    if (im_recreate || rec_present_recreate() || (g_vk.swapchain && frames_fast() != sc_fast) ||
        (g_vk.swapchain && sc_wait != fg_wait_present_now()) || (g_vk.swapchain && sc_vsync != g_settings.vsync)) {
        im_recreate = false;
        recreate_swapchain();
        recreated = true;
    }
    if (!g_vk.swapchain || (uint32_t)w != g_vk.sc_extent.width || (uint32_t)h != g_vk.sc_extent.height) {
        recreate_swapchain();
        recreated = true;
    }
    if (!g_vk.swapchain) return false;
    if (recreated && presenter) presenter_swapchain_recreated(presenter);  // (the device was idle: stale slots are gone)
    if (recreated) framegen_sched_reset("the swapchain was recreated");   // (the maker's history belongs to the old one)
    static int trace = -1;
    if (trace < 0) trace = getenv("LARECOMP_VK_TRACE") != NULL;
    if (trace) LOG("[vk] frame begin %dx%d (swapchain %ux%u, %s)\n", w, h, g_vk.sc_extent.width, g_vk.sc_extent.height,
                   owned ? "presenter" : "direct");
    slot = (slot + 1) % FRAMES;
    cur_frame.id++;
    if (owned) {
        if (!presenter) presenter = presenter_create();
        if (presenter && presenter_target(presenter, g_vk.sc_format, (uint32_t)w, (uint32_t)h) &&
            presenter_reuse_picture(presenter)) {
            VkCommandBuffer cb = vk_cmd();
            if (presenter_ui_needs_layout(presenter)) {
                vk_image_init_layout(cb, presenter_ui_image(presenter), VK_IMAGE_ASPECT_COLOR_BIT);
                presenter_ui_layout_done(presenter);
            }
            image_barrier(cb, presenter_picture(presenter), VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
            presenter_picture_layout_rendering(presenter);
            vk_gpu_timer_window_start();  // (the composed picture is this frame's window work)
            VkRenderingAttachmentInfo ca = {.sType = VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO,
                                            .imageView = presenter_picture_view(presenter),
                                            .imageLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
                                            .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR, .storeOp = VK_ATTACHMENT_STORE_OP_STORE,
                                            .clearValue.color.float32 = {clear[0], clear[1], clear[2], clear[3]}};
            VkRenderingInfo ri = {.sType = VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = {{0, 0}, g_vk.sc_extent}, .layerCount = 1,
                                  .colorAttachmentCount = 1, .pColorAttachments = &ca};
            rec_CmdBeginRendering(cb, &ri);
            VkViewport vp = {0, 0, (float)g_vk.sc_extent.width, (float)g_vk.sc_extent.height, 0, 1};
            VkRect2D sc = {{0, 0}, g_vk.sc_extent};
            rec_CmdSetViewport(cb, 0, 1, &vp);
            rec_CmdSetScissor(cb, 0, 1, &sc);
            cur_frame.ok = true;
            cur_frame.presenter = true;
            return true;
        }
        static int fell_back;
        if (fell_back++ < 5)
            LOG("[interp] presenter: %s: the direct path shows this frame\n", presenter ? presenter_why(presenter) : "not created");
    }
    if (!acquire_sem[slot]) acquire_sem[slot] = binary_semaphore();
    WAITING_AT(0, vk_wait_seq(slot_seq[slot]));
    VkResult r;
    WAITING_AT(1, r = vkAcquireNextImageKHR(g_vk.dev, g_vk.swapchain, UINT64_MAX, acquire_sem[slot], VK_NULL_HANDLE, &cur_frame.image));
    if (r == VK_ERROR_OUT_OF_DATE_KHR) {
        recreate_swapchain();
        if (presenter) presenter_swapchain_recreated(presenter);  // (the presenter's slots and window indexes went with it)
        WAITING_AT(1, r = vkAcquireNextImageKHR(g_vk.dev, g_vk.swapchain, UINT64_MAX, acquire_sem[slot], VK_NULL_HANDLE,
                                          &cur_frame.image));
    }
    if (r != VK_SUCCESS && r != VK_SUBOPTIMAL_KHR) { LOG("[vk] acquire failed: %d\n", r); return false; }
    cur_frame.acquired = acquire_sem[slot];
    slot_seq[slot] = vk_pending_seq();
    VkCommandBuffer cb = vk_cmd();
    image_barrier(cb, g_vk.sc_images[cur_frame.image], VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
    vk_gpu_timer_window_start();  // (the GPU timer: this submission's work starts after that barrier, which waits for the image)
    VkRenderingAttachmentInfo ca = {.sType = VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO, .imageView = g_vk.sc_views[cur_frame.image],
                                    .imageLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
                                    .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR, .storeOp = VK_ATTACHMENT_STORE_OP_STORE,
                                    .clearValue.color.float32 = {clear[0], clear[1], clear[2], clear[3]}};
    VkRenderingInfo ri = {.sType = VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = {{0, 0}, g_vk.sc_extent}, .layerCount = 1,
                          .colorAttachmentCount = 1, .pColorAttachments = &ca};
    rec_CmdBeginRendering(cb, &ri);
    VkViewport vp = {0, 0, (float)g_vk.sc_extent.width, (float)g_vk.sc_extent.height, 0, 1};
    VkRect2D sc = {{0, 0}, g_vk.sc_extent};
    rec_CmdSetViewport(cb, 0, 1, &vp);
    rec_CmdSetScissor(cb, 0, 1, &sc);
    cur_frame.ok = true;
    return true;
}

// Passes of their own between vk_frame_begin and vk_frame_end (exec.c post passes): end the window image's
// rendering, and begin it again keeping what was drawn.
void vk_frame_suspend(void) {
    if (cur_frame.ok) rec_CmdEndRendering(vk_cmd());
}
void vk_frame_resume(void) {
    if (!cur_frame.ok) return;
    cur_frame.secondary = false;
    VkCommandBuffer cb = vk_cmd();
    VkRenderingAttachmentInfo ca = {.sType = VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO, .imageView = frame_view(),
                                    .imageLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
                                    .loadOp = VK_ATTACHMENT_LOAD_OP_LOAD, .storeOp = VK_ATTACHMENT_STORE_OP_STORE};
    VkRenderingInfo ri = {.sType = VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = {{0, 0}, g_vk.sc_extent}, .layerCount = 1,
                          .colorAttachmentCount = 1, .pColorAttachments = &ca};
    rec_CmdBeginRendering(cb, &ri);
    VkViewport vp = {0, 0, (float)g_vk.sc_extent.width, (float)g_vk.sc_extent.height, 0, 1};
    VkRect2D sc = {{0, 0}, g_vk.sc_extent};
    rec_CmdSetViewport(cb, 0, 1, &vp);
    rec_CmdSetScissor(cb, 0, 1, &sc);
}

VkExtent2D vk_frame_extent(void) { return g_vk.sc_extent; }
// The window image's command buffer for direct recording (the start screen's ImGui): the recorder has recorded
// everything queued before it, and records what is queued after it.
void *vk_frame_cmd(void) {
    VkCommandBuffer cb = vk_cmd();
    rec_drain();
    return (void *)cb;
}

// ---- the overlay (menu.mm menu_render: ImGui's FPS counter, run timer, cards, the menu)
// ImGui's backend (imgui_impl_vulkan.cpp) makes its vkCmd* calls itself, on the thread that presents. With the recorder
// thread on (record.c), the window image's command buffer and its pool are the recorder's until it has caught up:
// ImGui recording into that buffer needed a full rec_drain first, every frame an overlay was up, which serialised the
// two threads (the render thread waited for the recorder to record the whole frame: ~5 ms a frame on a desktop, 20-30
// on a Steam Deck with only the FPS counter shown). Now ImGui records into a secondary command buffer from a pool of
// this file's - one per frame slot, never recorded by the recorder - and the recorder executes it in its place in the
// window image's commands: the window's rendering ends, a rendering of secondary command buffers begins on the same
// image (its contents loaded) and executes it. That rendering stays open for vk_frame_end to end: nothing is drawn
// into the window image inline after the overlay.
// A slot's buffer is recorded again (its pool reset) only once the GPU finished the submission that executed it - the
// slot comes round after vk_frame_begin waited for the window submission three frames back, so normally that is
// already so - which implies the recorder made that vkCmdExecuteCommands long before: the pool is this thread's alone
// whenever it touches it. ImGui's own objects (pipeline, buffers, descriptor sets) were only ever used by this thread.
// The recorder off, LARECOMP_VK_OVERLAY_DIRECT=1, or a second overlay in one frame: ImGui records into the window
// image's command buffer itself, after rec_drain (a no-op with the recorder off), as before.
static VkCommandPool ov_pool[FRAMES];
static VkCommandBuffer ov_cb[FRAMES];
static uint64_t ov_seq[FRAMES], ov_frame[FRAMES];  // the submission that executed the slot's buffer; the frame it was for
static VkCommandBuffer ov_open;                    // (handed out by vk_overlay_begin, until vk_overlay_end)
static int ov_direct = -1;

static bool ov_slot_ready(void) {  // (the slot's pool and buffer exist, and the buffer is free to record)
    if (!ov_pool[slot]) {
        VkCommandPoolCreateInfo pi = {.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .flags = VK_COMMAND_POOL_CREATE_TRANSIENT_BIT,
                                      .queueFamilyIndex = g_vk.qfam};
        if (vkCreateCommandPool(g_vk.dev, &pi, NULL, &ov_pool[slot]) != VK_SUCCESS) { ov_pool[slot] = VK_NULL_HANDLE; return false; }
        VkCommandBufferAllocateInfo ai = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = ov_pool[slot],
                                          .level = VK_COMMAND_BUFFER_LEVEL_SECONDARY, .commandBufferCount = 1};
        if (vkAllocateCommandBuffers(g_vk.dev, &ai, &ov_cb[slot]) != VK_SUCCESS) {
            vkDestroyCommandPool(g_vk.dev, ov_pool[slot], NULL);
            ov_pool[slot] = VK_NULL_HANDLE;
            return false;
        }
        return true;
    }
    if (ov_seq[slot] > vk_completed_seq()) vk_wait_seq(ov_seq[slot]);  // (normally done already: see above)
    VK_CHECK(vkResetCommandPool(g_vk.dev, ov_pool[slot], 0));
    return true;
}

// The command buffer for ImGui to record the overlay into (window_cmd: the window image's, inside its rendering), then
// vk_overlay_end with both
void *vk_overlay_begin(void *window_cmd) {
    if (ov_direct < 0) {
        const char *e = getenv("LARECOMP_VK_OVERLAY_DIRECT");
        ov_direct = !rec_on() || (e && atoi(e) != 0);
        LOG("[vk] overlay: %s\n", ov_direct ? "recorded into the window image's command buffer" : "a secondary command buffer the recorder executes");
    }
    if ((ov_direct && !cur_frame.presenter) || !cur_frame.ok || ov_open || ov_frame[slot] == cur_frame.id || !ov_slot_ready()) {
        if (cur_frame.ok && cur_frame.secondary) {  // (a second overlay this frame: inline draws again, in a rendering of their own)
            vk_frame_suspend();
            vk_frame_resume();
        }
        rec_drain();  // (ImGui records into window_cmd itself: the recorder caught up and idle first)
        return window_cmd;
    }
    VkCommandBufferInheritanceRenderingInfo ir = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_INHERITANCE_RENDERING_INFO,
                                                  .colorAttachmentCount = 1, .pColorAttachmentFormats = &g_vk.sc_format,
                                                  .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT};
    VkCommandBufferInheritanceInfo ii = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_INHERITANCE_INFO, .pNext = &ir};
    VkCommandBufferBeginInfo bi = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
                                   .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT | VK_COMMAND_BUFFER_USAGE_RENDER_PASS_CONTINUE_BIT,
                                   .pInheritanceInfo = &ii};
    VK_CHECK(vkBeginCommandBuffer(ov_cb[slot], &bi));
    ov_frame[slot] = cur_frame.id;
    ov_open = ov_cb[slot];
    return (void *)ov_open;
}

void vk_overlay_end(void *window_cmd, void *cmd) {
    if (!cmd || cmd == window_cmd || (VkCommandBuffer)cmd != ov_open) return;  // (recorded into window_cmd directly)
    VkCommandBuffer sec = ov_open, cb = (VkCommandBuffer)window_cmd;
    ov_open = VK_NULL_HANDLE;
    VK_CHECK(vkEndCommandBuffer(sec));
    rec_CmdEndRendering(cb);
    if (cur_frame.presenter) {
        // The menu's image is its own: ImGui draws into a transparent display-size image the presenter composes over the
        // first window image (vk_overlay_compose). A second overlay in one frame was recorded into the picture above by
        // vk_overlay_begin's inline branch, as before.
        VkRenderingAttachmentInfo ca = {.sType = VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO, .imageView = presenter_ui_view(presenter),
                                        .imageLayout = VK_IMAGE_LAYOUT_GENERAL,
                                        .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR, .storeOp = VK_ATTACHMENT_STORE_OP_STORE,
                                        .clearValue.color.float32 = {0, 0, 0, 0}};
        VkRenderingInfo ri = {.sType = VK_STRUCTURE_TYPE_RENDERING_INFO, .flags = VK_RENDERING_CONTENTS_SECONDARY_COMMAND_BUFFERS_BIT,
                              .renderArea = {{0, 0}, g_vk.sc_extent}, .layerCount = 1, .colorAttachmentCount = 1, .pColorAttachments = &ca};
        rec_CmdBeginRendering(cb, &ri);
        rec_CmdExecuteCommands(cb, 1, &sec);
        rec_CmdEndRendering(cb);
        // Reopen the picture's rendering so vk_frame_end keeps its single end (nothing draws after the overlay).
        VkRenderingAttachmentInfo pca = {.sType = VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO, .imageView = presenter_picture_view(presenter),
                                         .imageLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
                                         .loadOp = VK_ATTACHMENT_LOAD_OP_LOAD, .storeOp = VK_ATTACHMENT_STORE_OP_STORE};
        VkRenderingInfo pri = {.sType = VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = {{0, 0}, g_vk.sc_extent}, .layerCount = 1,
                               .colorAttachmentCount = 1, .pColorAttachments = &pca};
        rec_CmdBeginRendering(cb, &pri);
        cur_frame.ui_drawn = true;
    } else {
        VkRenderingAttachmentInfo ca = {.sType = VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO, .imageView = g_vk.sc_views[cur_frame.image],
                                        .imageLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
                                        .loadOp = VK_ATTACHMENT_LOAD_OP_LOAD, .storeOp = VK_ATTACHMENT_STORE_OP_STORE};
        VkRenderingInfo ri = {.sType = VK_STRUCTURE_TYPE_RENDERING_INFO, .flags = VK_RENDERING_CONTENTS_SECONDARY_COMMAND_BUFFERS_BIT,
                              .renderArea = {{0, 0}, g_vk.sc_extent}, .layerCount = 1, .colorAttachmentCount = 1, .pColorAttachments = &ca};
        rec_CmdBeginRendering(cb, &ri);
        rec_CmdExecuteCommands(cb, 1, &sec);
    }
    cur_frame.secondary = true;
    ov_seq[slot] = vk_pending_seq();  // (the submission window_cmd goes in)
}

static void save_window_image(VkCommandBuffer cb, VkSpan *out) {
    uint32_t w = g_vk.sc_extent.width, h = g_vk.sc_extent.height;
    *out = vk_readback((uint64_t)w * h * 4);
    image_barrier(cb, g_vk.sc_images[cur_frame.image], VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
    VkBufferImageCopy rg = {.bufferOffset = out->off, .imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
                            .imageExtent = {w, h, 1}};
    rec_CmdCopyImageToBuffer(cb, g_vk.sc_images[cur_frame.image], VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, out->buf, 1, &rg);
    image_barrier(cb, g_vk.sc_images[cur_frame.image], VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
}

// End rendering into the window image and present it. shot_path: also save the window image as PNG.
// The launcher draws ~10 frames a second when idle: with anti-lag on, AMD's driver thread then spins at ~50% of a core
// (measured on a RX 9060 XT; 2.5% with anti-lag off), and a menu has no input latency to save. Mode off for its frames.
static bool antilag_paused;
void vk_antilag_pause(bool on) { antilag_paused = on; }

// The readback as a PNG: the window's channel order and an opaque alpha (both present paths).
static void save_shot_pixels(const char *path, uint8_t *px, uint32_t w, uint32_t h) {
    bool bgr = g_vk.sc_format == VK_FORMAT_B8G8R8A8_UNORM || g_vk.sc_format == VK_FORMAT_B8G8R8A8_SRGB;
    for (uint64_t i = 0; bgr && i < (uint64_t)w * h; i++) { uint8_t t = px[i * 4]; px[i * 4] = px[i * 4 + 2]; px[i * 4 + 2] = t; }
    for (uint64_t i = 0; i < (uint64_t)w * h; i++) px[i * 4 + 3] = 255;
    vk_save_png(path, px, w, h);
}

void vk_frame_end(const char *shot_path) {
    if (!cur_frame.ok) return;
    VkCommandBuffer cb = vk_cmd();
    rec_CmdEndRendering(cb);
    if (cur_frame.presenter) {
        uint32_t w = g_vk.sc_extent.width, h = g_vk.sc_extent.height;
        VkSpan shot = {0};
        if (shot_path) shot = vk_readback((uint64_t)w * h * 4);
        uint64_t seq = vk_pending_seq();
        // Frame generation: the maker's passes record into a submission of their own (vk_framegen_cmd: its GPU time is
        // frame generation's, never the game's or the window step's - fg_account.h / plan todo 14), which follows the
        // picture's submission. The picture is taken to GENERAL in it, the layout the passes copy and sample it in;
        // every present then waits for the maker's submission, so the real frame and the made ones are both complete.
        int nmade = 0;
        const VkImage *made = NULL;
        bool fg_submitted = false;
        if (fg_frame.make && !interp_measure_on()) {
            VkCommandBuffer fgcb = vk_framegen_cmd();  // (closes the picture's work into its own submission)
            VkImageMemoryBarrier2 b = {.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2,
                                       .srcStageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT,
                                       .srcAccessMask = VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT,
                                       .dstStageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT,
                                       .dstAccessMask = VK_ACCESS_2_MEMORY_READ_BIT | VK_ACCESS_2_MEMORY_WRITE_BIT,
                                       .oldLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
                                       .newLayout = VK_IMAGE_LAYOUT_GENERAL, .image = presenter_picture(presenter),
                                       .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1},
                                       .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
                                       .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED};
            VkDependencyInfo di = {.sType = VK_STRUCTURE_TYPE_DEPENDENCY_INFO, .imageMemoryBarrierCount = 1,
                                   .pImageMemoryBarriers = &b};
            rec_CmdPipelineBarrier2(fgcb, &di);  // (in the recorder's order: after the buffer's begin)
            presenter_picture_layout(presenter, VK_IMAGE_LAYOUT_GENERAL);
            rec_drain();  // the recorder caught up: frameinterp's raw vkCmd* calls append to the buffer
            nmade = (int)framegen_sched_record(fgcb, presenter_picture(presenter), presenter_picture_view(presenter),
                                               g_vk.sc_format, w, h, &made);
            fg_submitted = true;
        }
        // The picture's work (and the maker's, after it) goes into the recorder's order; then this thread takes the
        // queue for the presents: an acquire and a present need the swapchain externally synchronised, and the seam
        // keeps them off the game frame.
        vk_submit_extra(VK_NULL_HANDLE, VK_NULL_HANDLE, VK_NULL_HANDLE);
        if (fg_submitted) seq = vk_pending_seq() - 1;  // (the last submission: the one the presents must wait for)
        rec_drain();
        PresentOutcome o;
        if (interp_measure_on()) {
            int want = interp_measure > 1 ? interp_measure : 1;
            o = presenter_present(presenter, seq, cur_frame.ui_drawn, want, shot_path != NULL, shot.buf, shot.off);
        } else {
            // the real frame first, then the made frames, one window image each, in order (presenter.c)
            o = presenter_present_frames(presenter, seq, cur_frame.ui_drawn, made, nmade, shot_path != NULL, shot.buf,
                                         shot.off);
        }
        // (fg_account.h: the game frame's presents, its real frame included; the made ones are the FPS counter's share)
        fg_presents = (uint32_t)o.presents;
        if (o.recreate) im_recreate = true;
        if (im_in_present) im_presents += (uint64_t)o.presents;
        if (o.presents < 1 + nmade) {
            static int n;
            if (n++ < 20) LOG("[interp] presenter: %d of %d presents: %s\n", o.presents, 1 + nmade,
                              o.why ? o.why : "?");
        }
        cur_frame.ok = false;
        if (shot_path) {
            if (o.shot_ready) save_shot_pixels(shot_path, shot.ptr, w, h);
            else LOG("[vk] saving %s failed: the presenter showed no real frame\n", shot_path);
        }
        return;
    }
    VkSpan shot = {0};
    if (shot_path) save_window_image(cb, &shot);
    image_barrier(cb, g_vk.sc_images[cur_frame.image], VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR);
    uint32_t img = cur_frame.image;
    if (!done_sem[img]) done_sem[img] = binary_semaphore();
    uint64_t seq = vk_pending_seq();
    vk_submit_extra(cur_frame.acquired, done_sem[img], VK_NULL_HANDLE);
#ifdef VK_AMD_anti_lag
    if (g_vk.antilag && g_vk.antilag_update) {
        VkAntiLagPresentationInfoAMD pi = {.sType = VK_STRUCTURE_TYPE_ANTI_LAG_PRESENTATION_INFO_AMD,
                                            .stage = VK_ANTI_LAG_STAGE_PRESENT_AMD, .frameIndex = cur_frame.id};
        VkAntiLagDataAMD ad = {.sType = VK_STRUCTURE_TYPE_ANTI_LAG_DATA_AMD, .mode = antilag_paused ? VK_ANTI_LAG_MODE_OFF_AMD : VK_ANTI_LAG_MODE_ON_AMD,
                               .maxFPS = 0, .pPresentationInfo = &pi};
        g_vk.antilag_update(g_vk.dev, &ad);
    }
#endif
    // the present follows the submission in the recorder's order (its wait for the display is the recorder's, counted in
    // g_vk_frame_waits[2]; an out-of-date result makes the next vk_frame_begin recreate the swapchain)
    if (interp_measure_on() && im_in_present) {
        // LARECOMP_INTERP=measure, this frame fell back to the direct path (the presenter was not ready): present here
        // after a drain - the same one-present form the seam had before the presenter owned the frames.
        rec_drain();
        VkPresentInfoKHR pi = {.sType = VK_STRUCTURE_TYPE_PRESENT_INFO_KHR, .waitSemaphoreCount = 1, .pWaitSemaphores = &done_sem[img],
                               .swapchainCount = 1, .pSwapchains = &g_vk.swapchain, .pImageIndices = &img};
        VkResult r = vkQueuePresentKHR(g_vk.queue, &pi);
        if (r == VK_ERROR_OUT_OF_DATE_KHR || r == VK_SUBOPTIMAL_KHR) im_recreate = true;
        else if (r != VK_SUCCESS) { static int n; if (n++ < 10) LOG("[vk] measure present failed: %d\n", r); }
        im_presents++;
        fg_presents = 1;
    } else {
        rec_QueuePresentKHR(done_sem[img], g_vk.swapchain, img);
        fg_presents = 1;
    }
    cur_frame.ok = false;
    if (shot_path) {
        vk_wait_seq(seq);
        save_shot_pixels(shot_path, shot.ptr, g_vk.sc_extent.width, g_vk.sc_extent.height);
    }
}

void vk_save_png(const char *path, const uint8_t *rgba, uint32_t w, uint32_t h) {
    SDL_Surface *s = SDL_CreateSurfaceFrom((int)w, (int)h, SDL_PIXELFORMAT_ABGR8888, (void *)rgba, (int)w * 4);
    if (!s || !SDL_SavePNG(s, path)) LOG("[vk] saving %s failed: %s\n", path, SDL_GetError());
    else LOG("[vk] saved %s (%ux%u)\n", path, w, h);
    SDL_DestroySurface(s);
}

// ================================================================== game presentation (metal.m backend_present)
// Draws the game's image into the window with the widescreen crop, then the overlay menu.
extern void vk_present_draw(VkCommandBuffer cb, TexBackend *b, float vx, float vy, float vw, float vh, const float pv[8]);
extern void vk_post_mark_reshade(void);  // (exec.c: the grade runs inside vk_present_draw now)
extern bool g_debug_frame;  // (exec.c; set in present_hooks, read in the render thread's present)
void renderer_submit(void);
void renderer_set_scale(float sx, float sy);
uint64_t renderer_present_count(void);
void renderer_save_texture_tex(TexBackend *b, const char *path);

static uint64_t total_frames;
uint64_t renderer_present_count(void) { return total_frames; }  // (the game thread's frame: the HLE hooks')
// The frame whose work is being translated (rqueue.h rq_frame): "once per frame" state of the translation. Without the
// render thread, total_frames.
uint64_t renderer_exec_frame(void) { return rq_current_item() ? rq_frame() : total_frames; }
uint64_t vk_frame_counter(void) { return renderer_exec_frame(); }  // (the translation's: total_frames)

// One [interp] line a second: the presents the seam made against the game frames, the average game frame time and the
// worst gap (two refresh intervals or more is a stall: the presenter or the recorder held this thread). A hang shows
// as no line at all.
static void interp_measure_note_frame(uint64_t now_ns) {
    if (!interp_measure_on()) return;
    if (!im_t0) im_t0 = now_ns;
    if (im_prev_frame_ns) {
        uint64_t gap = now_ns - im_prev_frame_ns;
        if (gap > im_gap_ns) im_gap_ns = gap;
    }
    im_prev_frame_ns = now_ns;
    im_frames++;
    if (now_ns - im_t0 < 1000000000ull) return;
    double s = (now_ns - im_t0) / 1e9;
    uint64_t stall_ns = interp_measure_hz >= 24 ? 2000000000ull / (uint64_t)interp_measure_hz : 50000000ull;
    LOG("[interp] measure: %llu presents, %llu game frames, %.2f presents/frame, avg frame time %.2f ms, worst gap %.2f ms (%s)\n",
        (unsigned long long)im_presents, (unsigned long long)im_frames, (double)im_presents / (double)im_frames,
        s * 1e3 / (double)im_frames, im_gap_ns / 1e6, im_gap_ns > stall_ns ? "stall" : "no stall");
    im_presents = im_frames = im_gap_ns = 0;
    im_t0 = now_ns;
}
static float g_shot_crop[4] = {0, 0, 1, 1};
static double last_fps_time;
static NvnTexture *g_last_presented;

const float *vk_shot_crop(void) { return g_shot_crop; }

void backend_present(NvnTexture *t);
void *backend_pool_push(void) { return NULL; }
void backend_pool_pop(void *p) { (void)p; }
void backend_represent(void) {
    if (!g_last_presented) { SDL_Delay(16); return; }
    if (rq_on()) rq_present(g_last_presented, total_frames, false);
    else backend_present_now(g_last_presented, total_frames);
}

// (LARECOMP_VK_PROF) the present's time by part, per frame in the fps line ("present/frame"): submit = the frame's
// last work submitted, acquire = frame slot + window image (waits included), scale = output scale / widescreen /
// dynamic resolution, reshade = the preset's pass (recording), blit = the game image into the window (FSR / blit / AA
// recording), overlay = menu_render (ImGui), end = the window image's submission + vkQueuePresentKHR, rest = test hooks and the fps line
enum { PP_SUBMIT, PP_ACQUIRE, PP_SCALE, PP_RESHADE, PP_BLIT, PP_OVERLAY, PP_END, PP_REST, PP_N };
static int pp_on = -1;
static uint64_t pp_ns[PP_N], pp_frames, pp_t;
static void pp_mark(int part) {
    if (!pp_on) return;
    uint64_t t = SDL_GetTicksNS();
    pp_ns[part] += t - pp_t;
    pp_t = t;
}
void vk_post_mark_reshade(void) { pp_mark(PP_RESHADE); }  // (the grade runs inside vk_present_draw now; this mark closes its span)
static const char *pp_text(void) {
    static char s[224];
    s[0] = 0;
    if (!pp_on || !pp_frames) return s;
    double f = (double)pp_frames * 1e6;
    snprintf(s, sizeof s, " | present/frame submit %.3f acquire %.3f scale %.3f reshade %.3f blit %.3f overlay %.3f end %.3f rest %.3f ms",
             pp_ns[PP_SUBMIT] / f, pp_ns[PP_ACQUIRE] / f, pp_ns[PP_SCALE] / f, pp_ns[PP_RESHADE] / f, pp_ns[PP_BLIT] / f, pp_ns[PP_OVERLAY] / f,
             pp_ns[PP_END] / f, pp_ns[PP_REST] / f);
    memset(pp_ns, 0, sizeof pp_ns);
    pp_frames = 0;
    return s;
}

// The GPU side of a present (the render thread when it's on, rqueue.c): the present pass, the overlay, shots.
// frame: the number of this present (the game thread's frame when it was queued).
void backend_present_now(NvnTexture *t, uint64_t frame) {
    interp_init();
    // Frame generation (plan todo 10): the mode and pacing decision before the picture is begun, from this frame's
    // events - a re-present (the menu's loop, a loading screen: the same picture again), the menu being open, the
    // dynamic-resolution factor having stepped - and the display's refresh. The events that repeat (the menu) only
    // reset the maker's history; the frame shows the real picture, never a made one.
    static const NvnTexture *fg_last_tex;
    static uint64_t fg_last_frame = UINT64_MAX;
    static double fg_last_dyn = -1;
    bool represent = t == fg_last_tex && frame == fg_last_frame;
    bool menu = menu_is_open();
    double dyn = output_scale_dynamic_factor();  // (the factor output_scale() left at the last present)
    if (represent) framegen_sched_reset("a re-present shows the real frame");
    if (menu) framegen_sched_reset("the menu is open");
    if (fg_last_dyn >= 0 && dyn != fg_last_dyn) framegen_sched_reset("the dynamic resolution stepped");
    fg_last_tex = t, fg_last_frame = frame, fg_last_dyn = dyn;
    int game_hz = fg_game_hz();
    FrameGenFrameIn fgi = {.setting = g_settings.framegen, .display_hz = interp_display_hz(), .game_hz = game_hz,
                           .blocked = represent || menu, .scene_reset = false};
    fg_frame = framegen_sched_begin_frame(&fgi);
    if (fg_frame.why && fg_frame.why != fg_last_why) {
        LOG("[framegen] %s\n", fg_frame.why);
        fg_last_why = fg_frame.why;
    }
    fg_presents = 0;
    im_in_present = true;
    if (pp_on < 0) pp_on = getenv("LARECOMP_VK_PROF") != NULL;
    if (pp_on) pp_t = SDL_GetTicksNS();
    TexBackend *b = vk_tex(t, true);
    b->presented = true;
    vk_end_pass();
    // the frame's work goes to the GPU now, in a submission of its own: it starts while we wait for the window's image.
    // Its GPU time is counted, and the window image's submission's from after its wait (exec.c gpu_timer_add)
    renderer_submit();
    pp_mark(PP_SUBMIT);
    static const float black[4] = {0, 0, 0, 1};
    uint64_t t0 = SDL_GetTicksNS();
    bool have = vk_frame_begin(black);
    pp_mark(PP_ACQUIRE);
    uint64_t nd = SDL_GetTicksNS() - t0;
    if (nd > 30000000) {
        static int warned;
        if (warned++ < 20) LOG("[vk] acquire blocked %llums\n", (unsigned long long)(nd / 1000000));
    }
    if (have) {
        double dw = g_vk.sc_extent.width, dh = g_vk.sc_extent.height;
        extern void widescreen_set_factor(float f);
        extern bool widescreen_allowed(void);
        // render scale + placement in the window: runtime/nvn/output_scale.c (Video tab "Internal resolution");
        // GPU time since the last frame (exec.c's GPU timer; -1 without one: dynamic resolution goes by frame times):
        // the game's submissions and the window image's (LARECOMP_DYNRES_COUNT_PRESENT=0: the game's only, as before)
        static int count_present = -1;
        if (count_present < 0) count_present = !getenv("LARECOMP_DYNRES_COUNT_PRESENT") || atoi(getenv("LARECOMP_DYNRES_COUNT_PRESENT"));
        static uint64_t sp_prev[4], wt_prev[4], cw_prev;
        static bool sp_have;
        uint64_t sp[4], wt[4];
        for (int i = 0; i < 4; i++) wt[i] = __atomic_load_n(&g_vk_frame_waits[i], __ATOMIC_RELAXED);  // ([2], [3]: the recorder's)
        double game_ms = -1, win_ms = -1;
        if (vk_gpu_split_ns(sp)) {
            uint64_t cw = vk_cum_wait_ns();
            if (sp_have) {
                double game = (sp[0] - sp_prev[0]) / 1e6, win = (sp[1] - sp_prev[1]) / 1e6;
                game_ms = game, win_ms = count_present ? win : -1;
                double slotw = (wt[0] - wt_prev[0]) / 1e6;
                DynSplit ds = {game, win, (sp[2] - sp_prev[2]) / 1e6, (double)(sp[3] - sp_prev[3]), slotw,
                               (wt[1] - wt_prev[1]) / 1e6, (wt[2] - wt_prev[2]) / 1e6,
                               fmax(0, (cw - cw_prev) / 1e6 - slotw), count_present != 0};
                output_scale_note_split(&ds);
            }
            memcpy(sp_prev, sp, sizeof sp);
            memcpy(wt_prev, wt, sizeof wt_prev);
            cw_prev = cw;
            sp_have = true;
        }
        OutScale os;
        output_scale(dw, dh, widescreen_allowed(), SDL_GetTicksNS() / 1e9, game_ms, win_ms, &os);
        double sx = os.sx, sy = os.sy, vx = os.vx, vy = os.vy, vw = os.vw, vh = os.vh, shape = os.shape;
        extern void temporal_note_output(uint32_t display_w);  // (the camera jitter's phase count, vulkan/exec.c)
        temporal_note_output((uint32_t)vw);
        output_scale_log((unsigned long long)frame, dw, dh, &os);  // (diagnostics: [scale] on a change)
        // interiors / dungeons: their 16:9 centre, or the part inside a room wider than one screen
        extern void widescreen_present_crop(uint64_t, double, float *, double *, double *, double *, double *);
        float crop[4];  // uv origin and size
        widescreen_present_crop(frame, shape, crop, &vx, &vy, &vw, &vh);
        output_window_crop(t->present_crop, t->width, t->height, crop);
        widescreen_set_factor((float)shape);
        extern void renderer_set_alloc_scale(float ax, float ay);
        renderer_set_alloc_scale((float)os.ax, (float)os.ay);
        renderer_set_scale((float)sx, (float)sy);
        pp_mark(PP_SCALE);
        VkCommandBuffer cb = vk_cmd();
        float pv[8] = {renderer_origin_lower_left() ? 1.0f : 0.0f, 0, 0, 0, crop[0], crop[1], crop[2], crop[3]};
        memcpy(g_shot_crop, crop, sizeof crop);
        vk_present_draw(cb, b, (float)vx, (float)vy, (float)vw, (float)vh, pv);
        pp_mark(PP_BLIT);
        static long menu_at = -1;
        if (menu_at < 0) menu_at = getenv("LARECOMP_MENU_AT") ? atol(getenv("LARECOMP_MENU_AT")) : 0;
        if (menu_at && (long)frame + 1 == menu_at) { extern void menu_test_open(void); menu_test_open(); }
        // (ImGui records through vk_overlay_begin / vk_overlay_end, when it draws anything)
        menu_render((void *)cb, g_vk.sc_extent.width, g_vk.sc_extent.height);
        {   // first-run calibration / "Recalibrate": measures on the frames it gets (runtime/autocal.c)
            extern void autocal_frame(uint64_t now_ns);
            autocal_frame(SDL_GetTicksNS());
        }
        pp_mark(PP_OVERLAY);
        static long win_shot = -1, ws_from = -1, ws_n;
        if (win_shot < 0) win_shot = getenv("LARECOMP_WINDOW_SHOT") ? atol(getenv("LARECOMP_WINDOW_SHOT")) : 0;
        // LARECOMP_WINDOW_SHOTS=<from>,<count>: the window image of that many frames in a row -> build/window_<frame>.png
        if (ws_from < 0 && (ws_from = 0, getenv("LARECOMP_WINDOW_SHOTS"))) sscanf(getenv("LARECOMP_WINDOW_SHOTS"), "%ld,%ld", &ws_from, &ws_n);
        bool shot = win_shot && (long)frame + 1 == win_shot;
        char ws_path[64];
        bool series = ws_from && (long)frame + 1 >= ws_from && (long)frame + 1 < ws_from + ws_n;
        if (series) snprintf(ws_path, sizeof ws_path, "build/window_%05ld.png", (long)frame + 1);
        vk_frame_end(shot ? "build/window.png" : series ? ws_path : NULL);
        if (shot && getenv("LARECOMP_EXIT_AFTER_SHOT")) exit_after_shot();
    } else {
        renderer_submit();
    }
    pp_mark(PP_END);
    pp_frames++;
    extern void vk_prof_frame(uint64_t frame, uint64_t present_ns);
    vk_prof_frame(frame, SDL_GetTicksNS() - t0);
    frames++;
    static long shot_every = -1;
    if (shot_every < 0) { const char *e = getenv("LARECOMP_SCREENSHOT_EVERY"); shot_every = e ? atol(e) : 0; }
    {   // LARECOMP_GPUPROF_AT=<frame>[,<frame>...]: GPU time per pass of those frames ("[gpuprof]" in the log).
        // LARECOMP_GPUPROF_RANGE=<first>,<count>: the same marks on count consecutive frames, pooled into one p50/p95
        // table per pass. One frame's numbers move several-fold between runs, so only the pooled table can carry a claim.
        extern bool g_gpuprof_frame;
        extern void vk_gpuprof_report(void);
        extern void vk_gpuprof_accumulate(bool on);
        extern void vk_gpuprof_summary(void);
        if (g_gpuprof_frame) { g_gpuprof_frame = false; vk_gpuprof_report(); }
        static long r_first = -1, r_count, r_left;
        static int r_init, r_pending_summary;
        if (!r_init) {
            r_init = 1;
            const char *r = getenv("LARECOMP_GPUPROF_RANGE");
            if (r && *r) {
                r_first = strtol(r, NULL, 10);
                const char *c = strchr(r, ',');
                r_count = c && c[1] ? strtol(c + 1, NULL, 10) : 60;
                if (r_count < 1) r_count = 1;
                r_left = r_count;
                LOG("[gpuprof] range: frames %ld..%ld pooled\n", r_first, r_first + r_count - 1);
            }
        }
        if (r_pending_summary) {  // (the last frame's rows are in: print the table once)
            vk_gpuprof_summary();
            r_pending_summary = 0, r_first = -1;
        } else if (r_first >= 0 && r_left > 0 && (long)frame + 1 >= r_first) {
            if (r_left == r_count) vk_gpuprof_accumulate(true);
            g_gpuprof_frame = true;
            if (--r_left == 0) r_pending_summary = 1;
        }
        const char *e = getenv("LARECOMP_GPUPROF_AT");
        for (const char *p = e; p && *p;) {
            long at = strtol(p, (char **)&p, 10);
            if (at == (long)frame) { g_gpuprof_frame = true; break; }
            if (*p == ',') p++; else break;
        }
    }
    if (g_debug_frame) LOG("===== debug frame %llu =====\n", (unsigned long long)frame);
    {   // LARECOMP_SHOT_AT=<frame>,<frame>,... (ascending): the game image at those frames -> build/frames/frame_N.png
        static const char *next;
        static int init;
        if (!init) { init = 1; next = getenv("LARECOMP_SHOT_AT"); if (next) mkdir("build/frames", 0755); }
        while (next && *next) {
            long at = strtol(next, (char **)&next, 10);
            if ((long)frame < at) { while (next > getenv("LARECOMP_SHOT_AT") && next[-1] != ',') next--; break; }
            if ((long)frame == at) {
                char path[256];
                snprintf(path, sizeof path, "build/frames/frame_%05llu.png", (unsigned long long)frame);
                renderer_save_texture_tex(b, path);
            }
            if (*next == ',') next++;
        }
    }
    static long shot_from = -1;
    if (shot_from < 0) { const char *e = getenv("LARECOMP_SCREENSHOT_FROM"); shot_from = e ? atol(e) : 0; }
    if (shot_every && frame % shot_every == 0 && (long)frame >= shot_from) {
        char path[256];
        if (shot_from) mkdir("build/frames", 0755);
        snprintf(path, sizeof path, shot_from ? "build/frames/frame_%05llu.png" : "build/frame_%05llu.png",
                 (unsigned long long)frame);
        renderer_save_texture_tex(b, path);
        // a series (SCREENSHOT_FROM) runs on until LARECOMP_WINDOW_SHOT exits
        if (getenv("LARECOMP_EXIT_AFTER_SHOT") && !shot_from) exit_after_shot();
    }
    extern char g_window_shot_request[256];  // input script's shot step (runtime/hle/input.c): save the next frame here
    if (g_window_shot_request[0]) {
        // shots land in LARECOMP_SHOT_DIR (default build/)
        const char *sd = getenv("LARECOMP_SHOT_DIR"); sd = (sd && *sd) ? sd : "build";
        const char *base = strrchr(g_window_shot_request, '/'); base = base ? base + 1 : g_window_shot_request;
        char spath[300]; snprintf(spath, sizeof spath, "%s/%s", sd, base);
        mkdir(sd, 0755);  // (like the frame series above; fails harmlessly when it exists)
        // (the save below reports nothing itself: say why a shot never lands)
        if (access(sd, W_OK))
            LOG("[shot] cannot write screenshots to %s - does it exist, and is it protected?\n", sd);
        else
            renderer_save_texture_tex(b, spath);
        g_window_shot_request[0] = 0;
    }
    double now = SDL_GetTicks() / 1000.0;
    static double fps_iv = -1, prev_present, max_gap;
    if (fps_iv < 0) fps_iv = getenv("LARECOMP_FPS_INTERVAL") ? atof(getenv("LARECOMP_FPS_INTERVAL")) : 2.0;
    if (prev_present > 0 && now - prev_present > max_gap) max_gap = now - prev_present;
    static double hitch_ms = -1;  // LARECOMP_LOG_HITCH_MS=<ms>: every present gap over that (tests: hitches per run)
    if (hitch_ms < 0) hitch_ms = getenv("LARECOMP_LOG_HITCH_MS") ? atof(getenv("LARECOMP_LOG_HITCH_MS")) : 0;
    if (hitch_ms > 0 && prev_present > 0 && (now - prev_present) * 1000 > hitch_ms)
        LOG("[hitch] t=%.2f frame %llu gap %.0f ms\n", now, (unsigned long long)frame, (now - prev_present) * 1000);
    prev_present = now;
    pp_mark(PP_REST);  // (the fps line itself is not counted)
    if (now - last_fps_time >= fps_iv) {
        // (fg_account.h: the made frames since the last line are the FPS counter's share only; the pacer and dynamic
        // resolution never see them - plan todo 14. A measure duplicate is not a made frame.)
        uint64_t made = fg_made_presents_take();
        extern const char *game_level_name(void);
        if (last_fps_time > 0)
            LOG("[vk] t=%.1f frame %llu %.1f fps max %.0fms level %s (%s%s)\n", now, (unsigned long long)frame,
                (frames + made) / (now - last_fps_time), max_gap * 1000.0, game_level_name(), renderer_stats(), pp_text());
        max_gap = 0;
        frames = 0;
        last_fps_time = now;
    }
    // (memory in steady state: a minute in, then every 10 minutes; LARECOMP_VK_MEMLOG=<seconds>: that interval, to see
    // what a heavy render scale holds per heap)
    static double mem_at = 60.0, mem_iv = -1;
    if (mem_iv < 0) { const char *e = getenv("LARECOMP_VK_MEMLOG"); mem_iv = e && atof(e) >= 1 ? atof(e) : 600.0; if (mem_iv < 600.0) mem_at = mem_iv; }
    if (now >= mem_at) { vk_log_memory("playing"); mem_at = now + mem_iv; }
    if (interp_measure_on()) interp_measure_note_frame(SDL_GetTicksNS());
    // (fg_account.h, once a game frame: its presents, the real one included; the idle release counts made frames)
    fg_present_note(interp_measure_on() && fg_presents > 0 ? 1 : fg_presents);
    framegen_sched_note_present(fg_presents > 1 && !interp_measure_on());
    im_in_present = false;
}

// The game thread's side of a present: the frame counters and the per-frame hooks (input, pacing, test hooks).
static void present_hooks(void) {
    total_frames++;
    {   // LARECOMP_FPS_AT=<frame>:<auto|30|60|90|120|unlocked>: change the frame rate setting at that presented frame
        static long at = -1;
        static int val;
        if (at < 0) {
            const char *e = getenv("LARECOMP_FPS_AT");
            at = 0;
            char v[32];
            if (e && sscanf(e, "%ld:%31s", &at, v) == 2)
                val = !strcmp(v, "unlocked") ? FPS_UNLOCKED : !strcmp(v, "auto") ? FPS_AUTO : atoi(v);
            else at = 0;
        }
        if (at && (long)total_frames == at) {
            g_settings.fps_target = val;
            LOG("[test] frame rate -> %d at frame %ld\n", val, at);
        }
    }
    pace_frame();  // (pace.c: the game's 30 fps mode when frames don't fit 60)
    extern void input_frame(uint64_t frame);
    input_frame(total_frames);
    static long slow_ms = -1;  // LARECOMP_SIM_SLOW_FRAME_MS=<ms>: sleep per presented frame (simulate a slow machine)
    if (slow_ms < 0) slow_ms = getenv("LARECOMP_SIM_SLOW_FRAME_MS") ? atol(getenv("LARECOMP_SIM_SLOW_FRAME_MS")) : 0;
    static long slow_until = -1;  // LARECOMP_SLOW_FRAME_UNTIL=<frame>: the stall ends there (frame pacing recovery tests)
    if (slow_until < 0) slow_until = getenv("LARECOMP_SLOW_FRAME_UNTIL") ? atol(getenv("LARECOMP_SLOW_FRAME_UNTIL")) : 0;
    if (slow_ms > 0 && total_frames > 2600 && (!slow_until || (long)total_frames < slow_until)) SDL_Delay((Uint32)slow_ms);
    extern void fnprof_frame(uint64_t frame);
    fnprof_frame(total_frames);
    extern void reboot_test_frame(uint64_t frame);  // runtime/main.c (LARECOMP_REBOOT_AT)
    reboot_test_frame(total_frames);
    extern void audio_test_frame(uint64_t frame);  // runtime/services/audio.c (LARECOMP_AUDIO_OUTPUT_AT)
    audio_test_frame(total_frames);
    extern void cheats_frame(uint64_t frame);
    cheats_frame(total_frames);
    extern void vk_level_change_check(void);
    vk_level_change_check();
    static long debug_at = -1;
    if (debug_at < 0) { const char *e = getenv("LARECOMP_DEBUG_FRAME"); debug_at = e ? atol(e) : 0; }
    extern volatile int g_debug_frame_request;
    if (g_debug_frame_request) {
        g_debug_frame_request = 0;
        debug_at = (long)total_frames + 1;
        extern void rdoc_trigger(void);  // rdoc.c: the same frame as a RenderDoc capture, when RenderDoc is loaded
        rdoc_trigger();
    }
    // LARECOMP_DEBUG_FRAMES=<n> (with LARECOMP_DEBUG_FRAME / F9): dump n consecutive frames (build/pass_<frame>_NNN.png)
    static long debug_n = -1;
    if (debug_n < 0) { const char *e = getenv("LARECOMP_DEBUG_FRAMES"); debug_n = e && atol(e) > 1 ? atol(e) : 1; }
    g_debug_frame = debug_at && total_frames >= (uint64_t)debug_at && total_frames < (uint64_t)debug_at + (uint64_t)debug_n;
}

void backend_present(NvnTexture *t) {
    g_last_presented = t;
    uint64_t frame = total_frames, t0 = plat_now_ns();
    if (rq_on()) rq_present(t, frame, true);
    else backend_present_now(t, frame);
    uint64_t t1 = plat_now_ns();
    g_present_ns += t1 - t0;  // (LARECOMP_LOG_PACE, pace.c)
    present_hooks();
    g_hooks_ns += plat_now_ns() - t1;
}

// ================================================================== UI thread
void vk_exec_init(void);
void vk_shaders_init(void);

// The end of a validation run (LARECOMP_VK_VALIDATION, after backend_quit: the GPU idle, the pipeline cache kept):
// the debug messenger goes, then the process ends at once - no vkDestroyDevice / vkDestroyInstance, no atexit
// handlers, no DLL teardown. _exit() alone isn't enough on Windows: it ends in ExitProcess, which runs the layer's
// and the driver's DLL teardown after every other thread is gone, and with the Khronos layer on NVIDIA that left the
// process hung there and unkillable (one thread waiting, gigabytes of the layer's state).
static _Noreturn void validation_exit(void) {
    if (messenger) {
        PFN_vkDestroyDebugUtilsMessengerEXT f =
            (PFN_vkDestroyDebugUtilsMessengerEXT)vkGetInstanceProcAddr(g_vk.inst, "vkDestroyDebugUtilsMessengerEXT");
        VkDebugUtilsMessengerEXT m = messenger;
        messenger = VK_NULL_HANDLE;
        if (f) f(g_vk.inst, m, NULL);
    }
    LOG("[vk] validation run: ending without GPU teardown\n");
    fflush(stdout);
    fflush(stderr);
#if defined(_WIN32) || defined(__linux__)
    plat_terminate();
#endif
    _Exit(0);
}

// LARECOMP_EXIT_AFTER_SHOT: the test run ends with its shot. As it always did (_exit: no cache save), except under
// validation: backend_quit, then validation_exit.
static void exit_after_shot(void) {
    fflush(stderr);
    if (validating) {
        backend_quit();
        validation_exit();
    }
    crash_detect_clean_exit();
    _exit(0);
}

// Quitting, before exit() (the window closed; also from exit() itself, quick_exit_handler): the render thread stops
// between items, so no image is acquired or presented any more; the recorder thread stops making driver calls (the
// packets it still had are dropped, record.c rec_quit) and is idle; then the GPU finishes and the pipeline cache is
// kept. All of it before exit() runs the atexit handlers and the libraries' destructors: a Vulkan layer loaded with
// the instance (the Steam overlay on the Steam Deck, #40) tears its swapchain state down there, and a present from
// the render thread after that crashed in vkQueuePresentKHR. The swapchain, surface and window are never destroyed
// explicitly: the process ends with them.
void backend_quit(void) {
    static atomic_flag once = ATOMIC_FLAG_INIT;
    if (atomic_flag_test_and_set(&once)) return;
    static int trace = -1;
    if (trace < 0) trace = getenv("LARECOMP_VK_TRACE") != NULL;
    if (trace) LOG("[vk] quit: stopping the render thread\n");
    rq_stop();
    if (trace) LOG("[vk] quit: stopping the recorder\n");
    rec_quit();  // (what it still had is dropped, not run: no submission or present after this; the queue idle for the wait)
    if (!g_vk.dev) return;
    if (trace) LOG("[vk] quit: waiting for the GPU\n");
    vkDeviceWaitIdle(g_vk.dev);
    fsr_shutdown();  // save FSR's own pipeline cache and unload AMD's DLLs
    if (trace) LOG("[vk] quit: saving the pipeline cache\n");
    vk_pipeline_cache_save();
}

// exit() from any thread: backend_quit (when the window close didn't already), then end the process without the DLL
// teardown (driver / validation-layer threads can stall it for minutes while the game's threads still run).
static void quick_exit_handler(void) {
    backend_quit();
    if (validating) validation_exit();
    fflush(stdout);
    fflush(stderr);
#if defined(_WIN32) || defined(__linux__)
    plat_terminate();
#endif
}

void ui_window_init(void) {
    if (window) return;
    atexit(quick_exit_handler);
    settings_load();
    input_apply_background();  // controllers in the background: "Allow background inputs" (Controls tab)
#ifdef __ANDROID__
    // SDL maps both hints to USER_LANDSCAPE, which can honor Android's portrait rotation lock.
    SDL_SetHint(SDL_HINT_ORIENTATIONS, "LandscapeLeft");
#endif
    if (!SDL_Init(SDL_INIT_VIDEO | SDL_INIT_GAMEPAD)) FATAL("SDL_Init: %s\n", SDL_GetError());
    input_load_user_mappings();
    int win_w = 1280, win_h = 720;
    if (getenv("LARECOMP_WINDOW")) sscanf(getenv("LARECOMP_WINDOW"), "%dx%d", &win_w, &win_h);
    SDL_WindowFlags wflags = SDL_WINDOW_VULKAN | SDL_WINDOW_RESIZABLE | SDL_WINDOW_HIGH_PIXEL_DENSITY;
    if (getenv("LARECOMP_HIDDEN")) wflags |= SDL_WINDOW_HIDDEN;
    {   // scripted test runs (user input ignored: runtime/hle/input.c input_user_blocked) open without taking the
        // keyboard focus from whatever the player is doing
        const char *v = getenv("LARECOMP_NO_USER_INPUT");
        bool scripted = v ? atoi(v) != 0 : (getenv("LARECOMP_INPUT") ||
                                            getenv("LARECOMP_HOST_INPUT") || getenv("LARECOMP_BIND_TEST"));
        if (scripted) SDL_SetHint(SDL_HINT_WINDOW_ACTIVATE_WHEN_SHOWN, "0");
    }
    window = SDL_CreateWindow("SkywardRecomp", win_w, win_h, wflags);
    if (!window) FATAL("SDL_CreateWindow: %s\n", SDL_GetError());
    rt_window_icon(window);
    // the Fullscreen setting applies from the start screen on (not only once the game runs); test windows stay windows
    if (g_settings.fullscreen && !getenv("LARECOMP_WINDOW") && !getenv("LARECOMP_HIDDEN")) SDL_SetWindowFullscreen(window, true);
    extern void rdoc_init(void);  // rdoc.c: RenderDoc, when asked for (before the instance: its Vulkan layer)
    rdoc_init();
    create_instance();
    if (!SDL_Vulkan_CreateSurface(window, g_vk.inst, NULL, &g_vk.surface)) FATAL("SDL_Vulkan_CreateSurface: %s\n", SDL_GetError());
    pick_device();
    create_device();
    framegen_sched_init();  // (after the device: the maker probes and LARECOMP_INTERP, before the first swapchain)
    create_swapchain();
    vk_exec_init();
    vk_shaders_init();
}

SDL_Window *ui_window(void) { return window; }
bool ui_window_focused(void) { return window && (SDL_GetWindowFlags(window) & SDL_WINDOW_INPUT_FOCUS); }  // (any thread, for a log)

void backend_init(void) {
    while (!atomic_load(&ui_ready)) SDL_Delay(1);
    LOG("[vk] %s, swapchain %ux%u\n", g_vk.props.deviceName, g_vk.sc_extent.width, g_vk.sc_extent.height);
}

// ---- in-place reboot (runtime/main.c teardown; main thread, guest threads stopped)
void backend_reset(void) {
    if (!g_vk.dev) return;
    rq_drain();  // (the render thread: everything queued ran; it idles while the game is down)
    rec_drain();  // (the recorder: everything the render thread queued is recorded and submitted)
    vkDeviceWaitIdle(g_vk.dev);
    extern void vk_textures_reset(void);
    extern void vk_exec_reset(void);
    vk_textures_reset();
    vk_exec_reset();
    g_last_presented = NULL;
}
void backend_guest_memory_reset(void) {}  // (exec.c re-imports the heap on first use)
void backend_clear_window(void) {
    if (rq_stopping()) return;
    rq_drain();
    static const float black[4] = {0, 0, 0, 1};
    if (g_vk.dev && vk_frame_begin(black)) vk_frame_end(NULL);
}

static bool rel;
static void mouse_mode_sync(void) {  // relative mouse mode while the mouse steers the game (runtime/hle/input.c)
    bool want = input_mouse_captured();
    if (want != rel && SDL_SetWindowRelativeMouseMode(window, want)) rel = want;  // (a failed call retries next poll)
}

// The game is going down (reboot / back to the start screen): the start screen needs a free, visible pointer, but the
// game may have left the mouse captured (relative mode) and the cursor hidden (pad / key play).
static void mouse_release(void) {
    if (rel && SDL_SetWindowRelativeMouseMode(window, false)) rel = false;
    input_cursor_show();
}

int ui_run(void) {
    ui_window_init();
    atomic_store(&ui_ready, true);
    for (;;) {
        if (rt_reboot_requested()) { mouse_release(); return rt_reboot_requested(); }  // (runtime/main.c tears the game down)
        SDL_Event e;
        if (SDL_WaitEventTimeout(&e, 16)) {
            do {
                if (rt_reboot_requested()) { mouse_release(); return rt_reboot_requested(); }
                mouse_mode_sync();
                input_rumble_poll();
                if (e.type == SDL_EVENT_QUIT) {
                    input_rumble_shutdown();
                    input_led_stop();
                    LOG("window closed\n");
                    backend_quit();  // (before exit(): see there)
                    exit(0);
                }
                extern bool input_user_blocked(const SDL_Event *e);
                if (input_user_blocked(&e)) continue;  // scripted test runs: the real keyboard / mouse / pads do nothing (as metal.m)
                input_cursor_event(&e);
                if (menu_handle_event(&e)) continue;
                input_handle_event(&e);
            } while (SDL_PollEvent(&e));
        }
        mouse_mode_sync();
        menu_apply_window_requests(window);
        input_rumble_poll();
        input_led_poll();
    }
}
