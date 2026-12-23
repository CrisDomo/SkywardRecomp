
#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan.h>
#ifdef _WIN32
#define setenv(k, v, o) _putenv_s(k, v)  // (MinGW has no setenv)
#endif
#define FRAMES 3
#define LOG(...) fprintf(stderr, __VA_ARGS__)
#define VK_CHECK(x) do { VkResult r_ = (x); assert(r_ == VK_SUCCESS); } while (0)
static struct { VkDevice dev; uint32_t qfam; VkFormat sc_format; VkExtent2D sc_extent; VkImageView sc_views[8]; } g_vk = {
    (VkDevice)0x10, 0, VK_FORMAT_B8G8R8A8_UNORM, {1280, 800}, {(VkImageView)0x100, (VkImageView)0x101}};
typedef struct { uint32_t image; VkSemaphore acquired; bool ok, secondary, presenter, ui_drawn; uint64_t id; } Frame;
static Frame cur_frame;
static void *presenter;  // (device.c's presenter pointer: the overlay block only reads it while cur_frame.presenter)
static VkImageView presenter_ui_view(const void *p) { (void)p; return g_vk.sc_views[0]; }
static VkImageView presenter_picture_view(const void *p) { (void)p; return g_vk.sc_views[1]; }
static int slot;
static bool recorder_on;
static uint64_t pending = 1, completed, waited_for;
static char trace[4096];
static void note(const char *s) { strcat(trace, s); strcat(trace, " "); }
static bool rec_on(void) { return recorder_on; }
static void rec_drain(void) { note("drain"); }
static uint64_t vk_pending_seq(void) { return pending; }
static uint64_t vk_completed_seq(void) { return completed; }
static void vk_wait_seq(uint64_t s) { note("gpu-wait"); waited_for = s; if (completed < s) completed = s; }
static void vk_frame_suspend(void) { note("end"); }
static void vk_frame_resume(void) { note("begin-inline"); cur_frame.secondary = false; }
static void rec_CmdEndRendering(VkCommandBuffer cb) { assert(cb == (VkCommandBuffer)0x500); note("end"); }
static VkRenderingFlags begun_flags;
static void rec_CmdBeginRendering(VkCommandBuffer cb, const VkRenderingInfo *ri) {
    assert(cb == (VkCommandBuffer)0x500);
    assert(ri->colorAttachmentCount == 1 && ri->pColorAttachments[0].loadOp == VK_ATTACHMENT_LOAD_OP_LOAD);
    assert(ri->pColorAttachments[0].imageView == g_vk.sc_views[cur_frame.image]);
    assert(ri->renderArea.extent.width == 1280 && ri->renderArea.extent.height == 800);
    begun_flags = ri->flags;
    note(ri->flags & VK_RENDERING_CONTENTS_SECONDARY_COMMAND_BUFFERS_BIT ? "begin-secondary" : "begin-inline");
}
static VkCommandBuffer executed;
static void rec_CmdExecuteCommands(VkCommandBuffer cb, uint32_t n, const VkCommandBuffer *cbs) {
    assert(cb == (VkCommandBuffer)0x500 && n == 1);
    executed = cbs[0];
    note("execute");
}
// the driver: pools and secondary buffers (state: 0 initial, 1 recording, 2 executable)
static int pools, resets, cb_state[8];
static uintptr_t next_cb = 0x900;
VKAPI_ATTR VkResult VKAPI_CALL vkCreateCommandPool(VkDevice d, const VkCommandPoolCreateInfo *ci, const VkAllocationCallbacks *a, VkCommandPool *p) {
    (void)d; (void)a;
    assert(ci->flags == VK_COMMAND_POOL_CREATE_TRANSIENT_BIT);
    *p = (VkCommandPool)(uintptr_t)(0x700 + pools++);
    note("create-pool");
    return VK_SUCCESS;
}
VKAPI_ATTR VkResult VKAPI_CALL vkAllocateCommandBuffers(VkDevice d, const VkCommandBufferAllocateInfo *ai, VkCommandBuffer *cb) {
    (void)d;
    assert(ai->level == VK_COMMAND_BUFFER_LEVEL_SECONDARY && ai->commandBufferCount == 1);
    *cb = (VkCommandBuffer)next_cb++;
    return VK_SUCCESS;
}
VKAPI_ATTR void VKAPI_CALL vkDestroyCommandPool(VkDevice d, VkCommandPool p, const VkAllocationCallbacks *a) { (void)d; (void)p; (void)a; }
VKAPI_ATTR VkResult VKAPI_CALL vkResetCommandPool(VkDevice d, VkCommandPool p, VkCommandPoolResetFlags f) {
    (void)d; (void)f;
    int i = (int)((uintptr_t)p - 0x700);
    assert(cb_state[i] == 2);  // (only a buffer that was recorded is reset again)
    cb_state[i] = 0;
    resets++;
    note("reset-pool");
    return VK_SUCCESS;
}
VKAPI_ATTR VkResult VKAPI_CALL vkBeginCommandBuffer(VkCommandBuffer cb, const VkCommandBufferBeginInfo *bi) {
    int i = (int)((uintptr_t)cb - 0x900);
    assert(cb_state[i] == 0);
    assert(bi->flags == (VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT | VK_COMMAND_BUFFER_USAGE_RENDER_PASS_CONTINUE_BIT));
    const VkCommandBufferInheritanceRenderingInfo *ir = bi->pInheritanceInfo->pNext;
    assert(ir->sType == VK_STRUCTURE_TYPE_COMMAND_BUFFER_INHERITANCE_RENDERING_INFO && ir->colorAttachmentCount == 1);
    assert(ir->pColorAttachmentFormats[0] == g_vk.sc_format && ir->rasterizationSamples == VK_SAMPLE_COUNT_1_BIT);
    assert(ir->flags == 0);  // (the rendering's flags but the contents bit)
    cb_state[i] = 1;
    return VK_SUCCESS;
}
VKAPI_ATTR VkResult VKAPI_CALL vkEndCommandBuffer(VkCommandBuffer cb) {
    int i = (int)((uintptr_t)cb - 0x900);
    assert(cb_state[i] == 1);
    cb_state[i] = 2;
    note("end-secondary");
    return VK_SUCCESS;
}
