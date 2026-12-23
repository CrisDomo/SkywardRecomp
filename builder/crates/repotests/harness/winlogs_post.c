
int main(int argc, char **argv) {
    if (argc != 2) return 2;
    bool console = !strcmp(argv[1], "console");
    bool handoff = !strcmp(argv[1], "handoff");
    // Model a GUI launch without a console while keeping the test runner's own handles untouched.
    if (!console && strcmp(argv[1], "child-inherited")) SetStdHandle(STD_ERROR_HANDLE, NULL);
    log_to_file_without_console();
    if (!strcmp(argv[1], "reject")) return g_log_path[0] ? 3 : 0;
    if (console ? g_log_path[0] != 0 : g_log_path[0] == 0) return 4;
    if (fprintf(stdout, "stdout:%s\n", argv[1]) < 0 || fflush(stdout)) return 9;
    if (fprintf(stderr, "stderr:%s\n", argv[1]) < 0 || fflush(stderr)) return 10;
    if (!strcmp(argv[1], "parent") || handoff) {
        char exe[MAX_PATH], command[MAX_PATH + 32];
        if (!GetModuleFileNameA(NULL, exe, sizeof exe)) return 5;
        snprintf(command, sizeof command, "\"%s\" %s", exe, handoff ? "child-inherited" : "child");
        STARTUPINFOA startup = {.cb = sizeof startup};
        if (handoff) {
            startup.dwFlags = STARTF_USESTDHANDLES;
            startup.hStdOutput = (HANDLE)_get_osfhandle(_fileno(stdout));
            startup.hStdError = (HANDLE)_get_osfhandle(_fileno(stderr));
            SetHandleInformation(startup.hStdOutput, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT);
            SetHandleInformation(startup.hStdError, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT);
        }
        PROCESS_INFORMATION child = {0};
        if (!CreateProcessA(NULL, command, NULL, NULL, handoff, CREATE_NO_WINDOW, NULL, NULL, &startup, &child)) return 6;
        DWORD waited = WaitForSingleObject(child.hProcess, 10000), status = 7;
        if (waited == WAIT_TIMEOUT) TerminateProcess(child.hProcess, 8);
        GetExitCodeProcess(child.hProcess, &status);
        CloseHandle(child.hThread); CloseHandle(child.hProcess);
        if (waited != WAIT_OBJECT_0 || status) return 7;
        if (handoff) ExitProcess(0);  // Relaunch bypasses the parent's atexit publisher.
        fprintf(stderr, "parent-after-child\n");
    } else if (!strncmp(argv[1], "independent", 11)) Sleep(500);
    else if (!strcmp(argv[1], "hold")) {
        char ready[MAX_PATH], done[MAX_PATH];
        snprintf(ready, sizeof ready, "%s.ready", g_log_path);
        snprintf(done, sizeof done, "%s.done", g_log_path);
        FILE *f = fopen(ready, "wb"); if (!f) return 8; fclose(f);
        for (int i=0; i<1000 && GetFileAttributesA(done)==INVALID_FILE_ATTRIBUTES; i++) Sleep(20);
        fprintf(stderr, "hold-finished\n");
    }
    return 0;
}
