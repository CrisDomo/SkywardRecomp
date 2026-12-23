// The frame presenter (plan todo 8): the composed picture and the menu's UI as owned images, and the window images
// that show them. Off without a frame maker: device.c's direct path (drawing into the acquired window image) is
// unchanged and is what every normal run uses. While a maker runs (LARECOMP_INTERP=measure today), the game composes
// into the presenter's display-size picture and ImGui into its transparent image; presenter_present then acquires and
// presents N window images of that picture per game frame, one at a time, so the game frame no longer waits for the
// display.
//
// The presenter submits on the render thread, after device.c drained the recorder (rec_drain) so the queue is this
// thread's: vkAcquireNextImageKHR and vkQueuePresentKHR need the swapchain externally synchronised, and the measured
// seam exists to keep them off the game frame. Its copies wait on the picture's timeline value (never on the
// display); a slot is reused only once its copy submission's fence signalled (present_slots.h drops a stale one).
#include <SDL3/SDL.h>
#include <stdlib.h>
#include <string.h>
#include "../../rt.h"
#include "presenter.h"
#include "record.h"
#include "../rqueue.h"

extern __thread uint64_t g_blocked_ns;  // kernel.c: this thread's time blocked in waits, for the frame pacer

struct Presenter {
    VkFormat fmt;
    uint32_t w, h;
    VkImage pic;
    VmaAllocation pic_mem;
    VkImageView pic_view;
    VkImageLayout pic_layout;
    VkImage ui;
    VmaAllocation ui_mem;
    VkImageView ui_view;
    bool ui_needs_layout;
    bool target_failed;  // (the size/format's images could not be made: retried when either changes)
    VkDescriptorPool sets;
    struct Slot {
        VkSemaphore acquire;  // signalled by the acquire, consumed by the copy submission
        VkFence fence;        // the copy submission: the slot is free once it signals
        VkCommandPool pool;
        VkCommandBuffer cb;
        bool used;
    } slot[PRESENT_SLOTS_MAX];
    VkSemaphore done[8];    // one per window image: the copy's completion for its present
    int cursor;             // the next slot (present_slots.h)
    bool pending;           // a copy submission from the last frame may still read the picture
    VkFence pending_fence;  // the last of them
    const char *why;
};

static VkSemaphore new_semaphore(void) {
    VkSemaphoreCreateInfo si = {.sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
    VkSemaphore s = VK_NULL_HANDLE;
    if (vkCreateSemaphore(g_vk.dev, &si, NULL, &s) != VK_SUCCESS) return VK_NULL_HANDLE;
    return s;
}

static VkFence new_fence(void) {
    VkFenceCreateInfo fi = {.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
    VkFence f = VK_NULL_HANDLE;
    if (vkCreateFence(g_vk.dev, &fi, NULL, &f) != VK_SUCCESS) return VK_NULL_HANDLE;
    return f;
}

static bool make_image(VkImage *img, VmaAllocation *mem, VkImageView *view, VkFormat fmt, uint32_t w, uint32_t h,
                       VkImageUsageFlags usage) {
    VkImageCreateInfo ci = {.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D, .format = fmt,
                            .extent = {w, h, 1}, .mipLevels = 1, .arrayLayers = 1, .samples = VK_SAMPLE_COUNT_1_BIT,
                            .tiling = VK_IMAGE_TILING_OPTIMAL, .usage = usage};
    VmaAllocationCreateInfo ai = {.usage = VMA_MEMORY_USAGE_AUTO_PREFER_DEVICE};
    if (vmaCreateImage(g_vk.vma, &ci, &ai, img, mem, NULL) != VK_SUCCESS) return false;
    VkImageViewCreateInfo vi = {.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = *img,
                                .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = fmt,
                                .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
    if (vkCreateImageView(g_vk.dev, &vi, NULL, view) != VK_SUCCESS) {
        vmaDestroyImage(g_vk.vma, *img, *mem);
        *img = VK_NULL_HANDLE;
        *mem = VK_NULL_HANDLE;
        return false;
    }
    return true;
}

static void free_targets(Presenter *p) {
    if (p->pic_view) vkDestroyImageView(g_vk.dev, p->pic_view, NULL);
    if (p->pic) vmaDestroyImage(g_vk.vma, p->pic, p->pic_mem);
    if (p->ui_view) vkDestroyImageView(g_vk.dev, p->ui_view, NULL);
    if (p->ui) vmaDestroyImage(g_vk.vma, p->ui, p->ui_mem);
    p->pic = VK_NULL_HANDLE, p->pic_mem = VK_NULL_HANDLE, p->pic_view = VK_NULL_HANDLE;
    p->ui = VK_NULL_HANDLE, p->ui_mem = VK_NULL_HANDLE, p->ui_view = VK_NULL_HANDLE;
    p->pic_layout = VK_IMAGE_LAYOUT_UNDEFINED;
    p->ui_needs_layout = false;
}

Presenter *presenter_create(void) {
    Presenter *p = calloc(1, sizeof *p);
    if (!p) return NULL;
    if (vk_present_set_layout() == VK_NULL_HANDLE) {
        free(p);
        return NULL;
    }
    VkDescriptorPoolSize ps = {VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, PRESENT_SLOTS_MAX};
    VkDescriptorPoolCreateInfo pi = {.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, .maxSets = PRESENT_SLOTS_MAX,
                                     .poolSizeCount = 1, .pPoolSizes = &ps};
    if (vkCreateDescriptorPool(g_vk.dev, &pi, NULL, &p->sets) != VK_SUCCESS) {
        free(p);
        return NULL;
    }
    return p;
}

bool presenter_target(Presenter *p, VkFormat fmt, uint32_t w, uint32_t h) {
    if (!p) return false;
    if (p->pic && p->fmt == fmt && p->w == w && p->h == h) return true;
    if (p->target_failed && p->fmt == fmt && p->w == w && p->h == h) return false;
    // The images below may still be read by the last frame's copies or a present: the GPU idle first, as a swapchain
    // recreation does (the caller may have just made it idle; this is the rare path of a resize or first use).
    rec_drain();
    vkDeviceWaitIdle(g_vk.dev);
    free_targets(p);
    p->pending = false;
    p->fmt = fmt, p->w = w, p->h = h;  // (a failed creation is not retried every frame)
    if (!make_image(&p->pic, &p->pic_mem, &p->pic_view, fmt, w, h,
                    VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_SAMPLED_BIT) ||
        !make_image(&p->ui, &p->ui_mem, &p->ui_view, fmt, w, h,
                    VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_SAMPLED_BIT)) {
        LOG("[interp] presenter: no memory for the %ux%u picture and UI images: the direct path runs\n", w, h);
        free_targets(p);
        p->why = "no memory for the owned images";
        p->target_failed = true;
        return false;
    }
    p->target_failed = false;
    p->pic_layout = VK_IMAGE_LAYOUT_UNDEFINED;
    p->ui_needs_layout = true;
    return true;
}

VkImage presenter_picture(const Presenter *p) { return p ? p->pic : VK_NULL_HANDLE; }
VkImageView presenter_picture_view(const Presenter *p) { return p ? p->pic_view : VK_NULL_HANDLE; }
VkImage presenter_ui_image(const Presenter *p) { return p ? p->ui : VK_NULL_HANDLE; }
VkImageView presenter_ui_view(const Presenter *p) { return p ? p->ui_view : VK_NULL_HANDLE; }
bool presenter_ui_needs_layout(const Presenter *p) { return p && p->ui_needs_layout; }
void presenter_ui_layout_done(Presenter *p) { if (p) p->ui_needs_layout = false; }
void presenter_picture_layout_rendering(Presenter *p) { if (p) p->pic_layout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL; }
void presenter_picture_layout(Presenter *p, VkImageLayout layout) { if (p) p->pic_layout = layout; }
const char *presenter_why(const Presenter *p) { return p && p->why ? p->why : "the presenter is not ready"; }

void presenter_swapchain_recreated(Presenter *p) {
    if (!p) return;
    // The recorder is drained and the device idle (recreate_swapchain): every earlier submission completed, so the
    // semaphores and fences are free to go and the window indexes gathered above mean nothing now.
    for (int i = 0; i < PRESENT_SLOTS_MAX; i++) {
        if (p->slot[i].acquire) vkDestroySemaphore(g_vk.dev, p->slot[i].acquire, NULL);
        p->slot[i].acquire = VK_NULL_HANDLE;
        if (p->slot[i].fence) vkDestroyFence(g_vk.dev, p->slot[i].fence, NULL);
        p->slot[i].fence = VK_NULL_HANDLE;
        p->slot[i].used = false;
    }
    for (int i = 0; i < 8; i++) {
        if (p->done[i]) vkDestroySemaphore(g_vk.dev, p->done[i], NULL);
        p->done[i] = VK_NULL_HANDLE;
    }
    p->pending = false;
    p->pending_fence = VK_NULL_HANDLE;
    p->cursor = 0;
}

bool presenter_reuse_picture(Presenter *p) {
    if (!p || !p->pic) return false;
    if (!p->pending) return true;
    // The copies that read the picture complete without waiting for the display (the present waits on them, not the
    // other way round), so this is short; a timeout is the maker's failure and the caller presents this frame directly.
    VkResult r = vkWaitForFences(g_vk.dev, 1, &p->pending_fence, VK_TRUE, 1000000000ull);
    if (r != VK_SUCCESS) {
        static int n;
        if (n++ < 5) LOG("[interp] presenter: the last frame's copy did not finish (%d): the direct path\n", r);
        p->why = "the last presented frame's copy did not finish";
        return false;
    }
    p->pending = false;
    return true;
}

static void barrier(VkCommandBuffer cb, VkImage img, VkImageLayout from, VkImageLayout to) {
    VkImageMemoryBarrier2 b = {.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2,
                               .srcStageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT,
                               .srcAccessMask = VK_ACCESS_2_MEMORY_WRITE_BIT,
                               .dstStageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT,
                               .dstAccessMask = VK_ACCESS_2_MEMORY_READ_BIT | VK_ACCESS_2_MEMORY_WRITE_BIT,
                               .oldLayout = from, .newLayout = to, .image = img,
                               .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1},
                               .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED};
    VkDependencyInfo di = {.sType = VK_STRUCTURE_TYPE_DEPENDENCY_INFO, .imageMemoryBarrierCount = 1, .pImageMemoryBarriers = &b};
    vkCmdPipelineBarrier2(cb, &di);
}

// One window image: `src` copied into it, the UI image composed over it when this is the first present of the frame,
// then PRESENT_SRC. A window image is acquired with layout UNDEFINED (the presentation engine owned it before). A
// made frame (back_to_general) goes back to GENERAL, the layout the maker writes it in next frame.
static void record_present(VkCommandBuffer cb, Presenter *p, uint32_t image, VkImage src, VkImageLayout *src_layout,
                           bool back_to_general, bool ui, VkBuffer shot, uint64_t shot_off) {
    VkImage sc = g_vk.sc_images[image];
    barrier(cb, sc, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
    barrier(cb, src, *src_layout, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
    *src_layout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
    VkImageSubresourceLayers l = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
    VkImageCopy c = {l, {0, 0, 0}, l, {0, 0, 0}, {p->w, p->h, 1}};
    vkCmdCopyImage(cb, src, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, sc, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &c);
    if (back_to_general) {
        barrier(cb, src, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_GENERAL);
        *src_layout = VK_IMAGE_LAYOUT_GENERAL;
    }
    if (ui) {
        barrier(cb, sc, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
        vk_overlay_compose(cb, g_vk.sc_views[image], p->ui_view, g_vk.sc_extent, p->fmt, p->sets);
    }
    barrier(cb, sc, ui ? VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL : VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            VK_IMAGE_LAYOUT_PRESENT_SRC_KHR);
    if (shot) {
        barrier(cb, sc, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
        VkBufferImageCopy rg = {.bufferOffset = shot_off, .imageSubresource = l, .imageExtent = {p->w, p->h, 1}};
        vkCmdCopyImageToBuffer(cb, sc, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, shot, 1, &rg);
        barrier(cb, sc, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR);
    }
}

// The frame's presents. `after`: the picture's submission (a timeline value) completes first; the caller drained the
// recorder. `want` counts the real frame. `made` (may be NULL) holds want-1 made frames, shown after the picture.
// `shot`: copy the first window image into `shot` (shot_off in it) for a screenshot of the real picture. The last
// copy's fence guards the picture against being overwritten next frame.
static PresentOutcome present_run(Presenter *p, uint64_t after, bool ui, int want, const VkImage *made, bool shot,
                                  VkBuffer shot_buf, uint64_t shot_off) {
    PresentOutcome o = {0};
    if (!p || !p->pic) {
        o.why = p ? presenter_why(p) : "no presenter";
        if (p) p->why = o.why;
        return o;
    }
    if (want > PRESENT_SLOTS_MAX) want = PRESENT_SLOTS_MAX;
    uint32_t stale = 0;
    for (int i = 0; i < PRESENT_SLOTS_MAX; i++)
        if (p->slot[i].used && vkGetFenceStatus(g_vk.dev, p->slot[i].fence) != VK_SUCCESS) stale |= 1u << i;
    PresentPlan plan = present_slots_plan(PRESENT_SLOTS_MAX, stale, p->cursor, want);
    if (plan.n == 0 && want > 0) {
        // The real frame must still go out: wait once, bounded, for the cursor slot's copy, then plan again. This is
        // the only wait the presenter makes on a slot and it is short (see presenter_reuse_picture).
        int s = p->cursor % PRESENT_SLOTS_MAX;
        if ((stale & (1u << s)) && p->slot[s].fence &&
            vkWaitForFences(g_vk.dev, 1, &p->slot[s].fence, VK_TRUE, 1000000000ull) == VK_SUCCESS) {
            stale &= ~(1u << s);
            plan = present_slots_plan(PRESENT_SLOTS_MAX, stale, p->cursor, want);
        }
    }
    if (plan.n == 0) {
        o.why = plan.why ? plan.why : "no present slot";
        p->why = o.why;
        static int logged;
        if (logged++ < 10) LOG("[interp] presenter: 0 of %d presents: %s\n", want, o.why);
        return o;
    }
    // The previous frame's copies are done (presenter_reuse_picture), so its compose descriptor set is free.
    vkResetDescriptorPool(g_vk.dev, p->sets, 0);
    VkFence shot_fence = VK_NULL_HANDLE;
    for (int k = 0; k < plan.n; k++) {
        int si = plan.slot[k];
        struct Slot *s = &p->slot[si];
        if (!s->acquire) s->acquire = new_semaphore();
        if (!s->fence) s->fence = new_fence();
        if (!s->pool) {
            VkCommandPoolCreateInfo cpi = {.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
                                           .flags = VK_COMMAND_POOL_CREATE_TRANSIENT_BIT, .queueFamilyIndex = g_vk.qfam};
            if (vkCreateCommandPool(g_vk.dev, &cpi, NULL, &s->pool) == VK_SUCCESS) {
                VkCommandBufferAllocateInfo ai = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
                                                  .commandPool = s->pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY,
                                                  .commandBufferCount = 1};
                if (vkAllocateCommandBuffers(g_vk.dev, &ai, &s->cb) != VK_SUCCESS) {
                    vkDestroyCommandPool(g_vk.dev, s->pool, NULL);
                    s->pool = VK_NULL_HANDLE;
                }
            }
        }
        if (!s->acquire || !s->fence || !s->cb) {
            o.why = "no memory for a present slot";
            break;
        }
        uint64_t t0 = SDL_GetTicksNS();
        uint32_t image = 0;
        VkResult r = vkAcquireNextImageKHR(g_vk.dev, g_vk.swapchain, UINT64_MAX, s->acquire, VK_NULL_HANDLE, &image);
        uint64_t waited = SDL_GetTicksNS() - t0;
        g_blocked_ns += waited;
        g_vk_frame_waits[1] += waited;
        if (waited > 30000000) {
            static int n;
            if (n++ < 20) LOG("[vk] acquire blocked %llums\n", (unsigned long long)(waited / 1000000));
        }
        if (r == VK_ERROR_OUT_OF_DATE_KHR) {
            o.recreate = true;
            o.why = "the swapchain is out of date";
            break;
        }
        if (r != VK_SUCCESS && r != VK_SUBOPTIMAL_KHR) {
            o.why = "window image acquire failed";
            o.recreate = true;
            break;
        }
        if (r == VK_SUBOPTIMAL_KHR) o.recreate = true;  // (this present goes out; the next frame recreates)
        if (image >= 8) {
            o.why = "a window image index past the table";
            o.recreate = true;
            break;
        }
        if (!p->done[image]) p->done[image] = new_semaphore();
        if (!p->done[image]) {
            o.why = "no memory for a present semaphore";
            break;
        }
        VK_CHECK(vkResetCommandPool(g_vk.dev, s->pool, 0));
        VkCommandBufferBeginInfo bi = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
                                       .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
        VK_CHECK(vkBeginCommandBuffer(s->cb, &bi));
        VkImage src = k == 0 || !made ? p->pic : made[k - 1];  // (no made frames: a measure duplicate of the picture)
        VkImageLayout src_layout = k == 0 ? p->pic_layout : VK_IMAGE_LAYOUT_GENERAL;
        // The UI goes on every present of the frame, generated ones included: with frame generation most presents are
        // made frames, and composing it only on k == 0 made the overlay blink (or, at the maker's cadence, vanish).
        record_present(s->cb, p, image, src, &src_layout, made != NULL && k != 0, ui,
                       shot && k == 0 ? shot_buf : VK_NULL_HANDLE, shot_off);
        if (k == 0) p->pic_layout = src_layout;
        VK_CHECK(vkEndCommandBuffer(s->cb));
        VK_CHECK(vkResetFences(g_vk.dev, 1, &s->fence));
        VkSemaphoreSubmitInfo waits[2] = {
            {.sType = VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO, .semaphore = g_vk.timeline, .value = after,
             .stageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT},
            {.sType = VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO, .semaphore = s->acquire,
             .stageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT}};
        int nwait = after ? 2 : 1;
        if (!after) waits[0] = waits[1];
        VkSemaphoreSubmitInfo sig = {.sType = VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO, .semaphore = p->done[image],
                                     .stageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT};
        VkCommandBufferSubmitInfo cbi = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_SUBMIT_INFO, .commandBuffer = s->cb};
        VkSubmitInfo2 submit = {.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO_2, .waitSemaphoreInfoCount = (uint32_t)nwait,
                            .pWaitSemaphoreInfos = waits, .commandBufferInfoCount = 1, .pCommandBufferInfos = &cbi,
                            .signalSemaphoreInfoCount = 1, .pSignalSemaphoreInfos = &sig};
        rq_watch("vkQueueSubmit2 (presenter copy)", image);
        VK_CHECK(vkQueueSubmit2(g_vk.queue, 1, &submit, s->fence));
        rq_watch(NULL, 0);
        s->used = true;
        p->pending = true;
        p->pending_fence = s->fence;
        if (k == 0) shot_fence = s->fence;
        VkPresentInfoKHR pi = {.sType = VK_STRUCTURE_TYPE_PRESENT_INFO_KHR, .waitSemaphoreCount = 1,
                               .pWaitSemaphores = &p->done[image], .swapchainCount = 1, .pSwapchains = &g_vk.swapchain,
                               .pImageIndices = &image};
        t0 = SDL_GetTicksNS();
        rq_watch("vkQueuePresentKHR", image);
        r = vkQueuePresentKHR(g_vk.queue, &pi);
        rq_watch(NULL, 0);
        waited = SDL_GetTicksNS() - t0;
        g_blocked_ns += waited;
        g_vk_frame_waits[2] += waited;
        g_vk_frame_waits[3]++;
        if (r == VK_ERROR_OUT_OF_DATE_KHR || r == VK_SUBOPTIMAL_KHR) {
            o.recreate = true;
            o.why = "the swapchain is out of date";
            break;
        }
        if (r != VK_SUCCESS) {
            o.why = "present failed";
            o.recreate = true;  // (a signalled present semaphore may be left behind: the recreation replaces them)
            break;
        }
        o.presents++;
    }
    p->cursor = plan.next;
    if (shot && o.presents > 0 && shot_fence) {
        VkResult r = vkWaitForFences(g_vk.dev, 1, &shot_fence, VK_TRUE, 1000000000ull);
        o.shot_ready = r == VK_SUCCESS;
        if (!o.shot_ready) o.why = o.why ? o.why : "the screenshot copy did not finish";
    }
    if (o.presents < want && !o.why) o.why = plan.why ? plan.why : "the presenter stopped early";
    p->why = o.why;
    return o;
}

PresentOutcome presenter_present(Presenter *p, uint64_t after, bool ui, int want, bool shot, VkBuffer shot_buf,
                                 uint64_t shot_off) {
    return present_run(p, after, ui, want, NULL, shot, shot_buf, shot_off);  // (every present is the picture)
}

PresentOutcome presenter_present_frames(Presenter *p, uint64_t after, bool ui, const VkImage *made, int nmade,
                                        bool shot, VkBuffer shot_buf, uint64_t shot_off) {
    if (!p) return (PresentOutcome){.why = "no presenter"};
    if (nmade < 0) nmade = 0;
    if (nmade > PRESENT_SLOTS_MAX - 1) nmade = PRESENT_SLOTS_MAX - 1;  // (the real frame keeps its slot)
    if (!made) nmade = 0;
    return present_run(p, after, ui, 1 + nmade, made, shot, shot_buf, shot_off);
}
