
#include <windows.h>
#include <assert.h>
#include <stdio.h>
#include "platform.h"
static bool reject_job;
static BOOL assign_job(HANDLE job, HANDLE process) {
    if (reject_job) { SetLastError(ERROR_ACCESS_DENIED); return FALSE; }
    return AssignProcessToJobObject(job, process);
}
#define AssignProcessToJobObject assign_job
