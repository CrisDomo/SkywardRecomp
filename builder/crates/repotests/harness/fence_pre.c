
#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <pthread.h>
#include <stdio.h>
static pthread_mutex_t seq_lock=PTHREAD_MUTEX_INITIALIZER;
typedef struct { uint64_t seq; bool main_begun,upload_begun; } Sub;
static Sub subs[8];
static unsigned cur_sub;
static uint64_t submit_seq;
