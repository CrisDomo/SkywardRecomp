// The crash classifier (runtime/crash_class.c): each known cause, the order the checks run in, and the unknown case.
#include <assert.h>
#include <stdio.h>
#include "crash_class.h"
int main(void) {
    assert(crash_classify("", 0, 0, 10, 20, 0, 0, 0, 0, 0) == CRASH_ROMFS_INCOMPLETE);
    assert(crash_classify("doesn't fit its language", 0, 0, 20, 20, 0, 100, 100, 0, 0) == CRASH_TEXT_CHANGED);
    assert(crash_classify("built for another version", 0, 0, 20, 20, 0, 100, 100, 0, 0) == CRASH_BUILT_FOR_OTHER);
    assert(crash_classify("unsupported version of the game", 0, 0, 20, 20, 0, 100, 100, 0, 0) == CRASH_WRONG_VERSION);
    assert(crash_classify("no font for the game's text", 0, 0, 20, 20, 0, 100, 100, 0, 0) == CRASH_NO_FONT);
    assert(crash_classify("", 0, 0, 20, 20, 1, 100, 100, 0, 0) == CRASH_ROMFS_DAMAGED);
    assert(crash_classify("", 0, 0, 20, 20, 0, 100, 200, 0, 0) == CRASH_ROMFS_DAMAGED);
    assert(crash_classify("get_terminate", 0, 0, 20, 20, 0, 100, 100, 0, 0) == CRASH_GAME_EXCEPTION);
    assert(crash_classify("uncaught C++ exception boom", 0, 0, 20, 20, 0, 100, 100, 0, 0) == CRASH_GAME_EXCEPTION);
    assert(crash_classify("signal 11 accessing 0x10", 0, 1, 20, 20, 0, 100, 100, 0, 0) == CRASH_GPU_DRIVER);
    assert(crash_classify("VK_ERROR_DEVICE_LOST", 0, 0, 20, 20, 0, 100, 100, 0, 0) == CRASH_VULKAN);
    assert(crash_classify("out of memory", 0, 0, 20, 20, 0, 100, 100, 0, 0) == CRASH_OUT_OF_MEMORY);
    assert(crash_classify("signal 11 accessing 0x0", 1, 0, 20, 20, 0, 100, 100, 1, 1) == CRASH_CHEAT_CORRUPTED);
    assert(crash_classify("signal 11 accessing 0x0", 1, 0, 20, 20, 0, 100, 100, 1, 0) == CRASH_GAME);
    assert(crash_classify("exception c0000005 accessing 0x0", 1, 0, 20, 20, 0, 100, 100, 0, 0) == CRASH_GAME);
    assert(crash_classify("something else", 0, 0, 20, 20, 0, 100, 100, 0, 0) == CRASH_UNKNOWN);
    assert(crash_classify(NULL, 0, 0, 0, 0, 0, 0, 0, 0, 0) == CRASH_UNKNOWN);
    // the order: a missing game file is named before anything else; the driver before Vulkan text; an exception before the driver
    assert(crash_classify("doesn't fit its language", 0, 1, 10, 20, 0, 0, 0, 0, 0) == CRASH_ROMFS_INCOMPLETE);
    assert(crash_classify("out of memory Vulkan get_terminate", 0, 1, 20, 20, 0, 100, 100, 0, 0) == CRASH_GAME_EXCEPTION);
    assert(crash_classify("out of memory Vulkan VK_", 0, 1, 20, 20, 0, 100, 100, 0, 0) == CRASH_GPU_DRIVER);
    puts("crash class: ok");
    return 0;
}
