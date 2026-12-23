
#include <windows.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <io.h>
#include <fcntl.h>
#include <stdint.h>
static BOOL hard_link(const char *link, const char *source, LPSECURITY_ATTRIBUTES security) {
    if (getenv("TEST_NO_HARDLINK")) { SetLastError(ERROR_NOT_SUPPORTED); return FALSE; }
    return CreateHardLinkA(link, source, security);
}
#define CreateHardLinkA hard_link
static HANDLE create_file(const char *path, DWORD access, DWORD share, LPSECURITY_ATTRIBUTES security,
                          DWORD disposition, DWORD flags, HANDLE template) {
    bool collision = disposition == CREATE_NEW && getenv("TEST_LOG_TIME_COLLISION");
    HANDLE file = CreateFileA(path, access | (collision ? FILE_WRITE_ATTRIBUTES : 0), share, security, disposition, flags, template);
    if (file != INVALID_HANDLE_VALUE && collision) {
        FILETIME same = {.dwLowDateTime = 1, .dwHighDateTime = 1};
        if (!SetFileTime(file, &same, NULL, NULL)) exit(11);
    }
    return file;
}
#define CreateFileA create_file
