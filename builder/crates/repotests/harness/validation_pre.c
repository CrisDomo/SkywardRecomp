
#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan.h>
typedef uint32_t Uint32;
static struct { VkInstance inst; } g_vk;
static VkDebugUtilsMessengerEXT messenger;
static const char *scenario;
static unsigned instance_calls, callback_calls;
static bool requested_validation;
#define ngx (getenv("HARNESS_NGX") ? 1u : 0u)
#define LOG(...) fprintf(stderr,__VA_ARGS__)
#define FATAL(...) do { fprintf(stderr,__VA_ARGS__); fflush(stderr); _Exit(19); } while (0)
// NGX's instance extensions (dlss.c): one stand-in name when HARNESS_NGX is set, none otherwise
static unsigned dlss_instance_extensions(const char **names, unsigned count, unsigned cap) {
    if (!getenv("HARNESS_NGX")) return count;
    assert(count<cap); names[count]="VK_FAKE_ngx_extension"; return count+1;
}
static const char *const *SDL_Vulkan_GetInstanceExtensions(Uint32 *count) {
    static const char *extensions[]={"VK_KHR_surface"}; *count=1; return extensions;
}
VKAPI_ATTR VkResult VKAPI_CALL vkCreateInstance(const VkInstanceCreateInfo *info, const VkAllocationCallbacks *allocator, VkInstance *instance) {
    (void)allocator; instance_calls++;
    assert(info->pApplicationInfo->apiVersion==VK_API_VERSION_1_3);
    if (info->enabledLayerCount) {
        requested_validation=true;
        assert(info->enabledLayerCount==1 && !strcmp(info->ppEnabledLayerNames[0],"VK_LAYER_KHRONOS_validation"));
        // surface, then NGX's (when asked), then the debug-utils one last: a failed validation setup drops the last one
        assert(info->enabledExtensionCount==2+ngx && !strcmp(info->ppEnabledExtensionNames[1+ngx],VK_EXT_DEBUG_UTILS_EXTENSION_NAME));
        if (ngx) assert(!strcmp(info->ppEnabledExtensionNames[1],"VK_FAKE_ngx_extension"));
        if (!strcmp(scenario,"missing-layer")) return VK_ERROR_LAYER_NOT_PRESENT;
    } else {
        assert(info->enabledExtensionCount==1+ngx);  // (the retry: the debug-utils one gone, NGX's kept)
        if (ngx) assert(!strcmp(info->ppEnabledExtensionNames[1],"VK_FAKE_ngx_extension"));
    }
    *instance=(VkInstance)(uintptr_t)1; return VK_SUCCESS;
}
static VKAPI_ATTR VkResult VKAPI_CALL create_callback(VkInstance instance, const VkDebugUtilsMessengerCreateInfoEXT *info,
                                                     const VkAllocationCallbacks *allocator, VkDebugUtilsMessengerEXT *output) {
    (void)allocator; callback_calls++;
    assert(instance && info->pfnUserCallback);
    if (!strcmp(scenario,"callback-error")) return VK_ERROR_OUT_OF_HOST_MEMORY;
    *output=(VkDebugUtilsMessengerEXT)(uintptr_t)2; return VK_SUCCESS;
}
VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL vkGetInstanceProcAddr(VkInstance instance, const char *name) {
    assert(instance && !strcmp(name,"vkCreateDebugUtilsMessengerEXT"));
    return !strcmp(scenario,"missing-callback") ? NULL : (PFN_vkVoidFunction)create_callback;
}
