
#include <assert.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
typedef int VkResult;
enum { VK_SUCCESS=0, VK_TIMEOUT=2, VK_ERROR_OUT_OF_HOST_MEMORY=-1, VK_ERROR_DEVICE_LOST=-4,
       VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO=1000207004 };
typedef struct { int sType; unsigned semaphoreCount; const int *pSemaphores; const uint64_t *pValues; } VkSemaphoreWaitInfo;
static struct { int dev, timeline; } g_vk={1,2};
static unsigned calls, faults, dumps, accounts;
static uint64_t resolved, stat_wait_ns, cum_wait, ticks;
static const char *wait_why;
static VkResult result;
#define LOG(...) fprintf(stderr, __VA_ARGS__)
#define FATAL(...) do { fprintf(stderr, __VA_ARGS__); fflush(stderr); _Exit(17); } while (0)
static uint64_t SDL_GetTicksNS(void) { return ++ticks; }
static void wait_account(uint64_t elapsed) { assert(elapsed); accounts++; wait_why=NULL; }
static void cq_resolve_done(uint64_t seq) { resolved=seq; }
void vk_device_fault_report(void) { faults++; }
void vk_devlost_dump(void) { dumps++; }
void rq_watch(const char *what, uint64_t arg) { (void)what; (void)arg; }  // (the render thread's hang dump view)
// the recorder thread (record.c): what the translating thread queued (submit_seq), what the driver has (rec_submitted)
static pthread_mutex_t seq_lock=PTHREAD_MUTEX_INITIALIZER;
static uint64_t submit_seq=100, rec_sub=100, rec_waited;
uint64_t rec_submitted(void) { return rec_sub; }
void rec_wait_submitted(uint64_t seq) { assert(seq<=submit_seq && seq>rec_sub); rec_waited=seq; rec_sub=seq; }
static VkResult vkGetSemaphoreCounterValue(int device, int semaphore, uint64_t *value) {
    assert(device==1 && semaphore==2); calls++;
    *value=result==VK_SUCCESS ? 42 : 999; // output is unusable after an API error
    return result;
}
static VkResult vkWaitSemaphores(int device, const VkSemaphoreWaitInfo *info, uint64_t timeout) {
    assert(device==1 && info->semaphoreCount==1 && *info->pSemaphores==2 && *info->pValues==9);
    assert(timeout==10000000000ull); calls++;
    return result;
}
