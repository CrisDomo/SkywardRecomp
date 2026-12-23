
static void *const window = (void *)0x500;
static void frame_begin(void) {  // (vk_frame_begin)
    slot = (slot + 1) % FRAMES;
    cur_frame.ok = true;
    cur_frame.id++;
    cur_frame.secondary = false;
    cur_frame.presenter = false;
    cur_frame.ui_drawn = false;
    cur_frame.image = (uint32_t)(cur_frame.id & 1);
}
static void frame_end(void) { pending++; cur_frame.ok = false; }  // (vk_frame_end: the window submission)
static const char *overlay(void) {  // menu_render: ImGui records into what it is handed
    trace[0] = 0;
    void *cmd = vk_overlay_begin(window);
    if (cmd != window) assert(cb_state[(uintptr_t)cmd - 0x900] == 1);
    vk_overlay_end(window, cmd);
    return trace;
}
int main(int argc, char **argv) {
    (void)argc;
    recorder_on = strcmp(argv[1], "off") != 0;
    if (!strcmp(argv[1], "direct")) setenv("LARECOMP_VK_OVERLAY_DIRECT", "1", 1);
    if (!recorder_on || !strcmp(argv[1], "direct")) {
        for (int f = 0; f < 6; f++) {
            frame_begin();
            assert(!strcmp(overlay(), "drain "));
            frame_end();
        }
        assert(!pools);
        puts("ok");
        return 0;
    }
    // frames 1-3: a pool per slot, no drain, the recorder gets end / begin (secondary contents) / execute
    for (int f = 0; f < 3; f++) {
        frame_begin();
        uint64_t seq = pending;
        assert(!strcmp(overlay(), "create-pool end-secondary end begin-secondary execute "));
        assert(executed == (VkCommandBuffer)(uintptr_t)(0x900 + f) && cur_frame.secondary);
        assert(ov_seq[slot] == seq);
        frame_end();
    }
    // frame 4: slot 1 again, its submission done (vk_frame_begin waited for it): reset, no GPU wait
    completed = 3;
    frame_begin();
    assert(!strcmp(overlay(), "reset-pool end-secondary end begin-secondary execute "));
    // a second overlay in the same frame: inline again, after a drain (the slot's buffer is in this frame's submission)
    assert(!strcmp(overlay(), "end begin-inline drain "));
    assert(!cur_frame.secondary);
    frame_end();
    // frame 5: slot 2, whose submission (2) is done
    frame_begin();
    assert(!strcmp(overlay(), "reset-pool end-secondary end begin-secondary execute "));
    frame_end();
    // frame 6 (slot 0) without an overlay; frame 7: slot 1 again, its submission (4) not done: the GPU wait, then the reset
    frame_begin();
    frame_end();
    frame_begin();
    assert(slot == 1 && ov_seq[1] == 4 && completed == 3);
    assert(!strcmp(overlay(), "gpu-wait reset-pool end-secondary end begin-secondary execute "));
    assert(waited_for == 4);
    frame_end();
    // no frame (minimised window): the window's command buffer path, no secondary handed out
    trace[0] = 0;
    assert(vk_overlay_begin(window) == window && !strcmp(trace, "drain "));
    assert(pools == 3);
    puts("ok");
}
