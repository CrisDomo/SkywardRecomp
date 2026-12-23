
#undef AssignProcessToJobObject
static DWORD read_pid(const char *path) {
    for(int i=0;i<250;++i) {
        FILE *f=fopen(path,"rb"); DWORD pid=0;
        if(f) { fscanf(f,"%lu",&pid); fclose(f); if(pid)return pid; }
        Sleep(20);
    }
    assert(!"child did not start"); return 0;
}
int main(int argc,char **argv) {
    char exe[1024]; assert(GetModuleFileNameA(NULL,exe,sizeof exe));
    if(argc>1&&!strcmp(argv[1],"--sleep")) { Sleep(30000); return 0; }
    if(argc>1&&!strcmp(argv[1],"--code")) { ExitProcess(argc>2?7:0xc0000005u); }
    if(argc>2&&!strcmp(argv[1],"--parent")) {
        // A real compiler's child does not call plat_spawn itself.
        char cmd[2048]=""; append_arg(cmd,sizeof cmd,exe);append_arg(cmd,sizeof cmd,"--sleep");
        STARTUPINFOA si={.cb=sizeof si}; PROCESS_INFORMATION pi;
        assert(CreateProcessA(exe,cmd,NULL,NULL,FALSE,CREATE_NO_WINDOW,NULL,NULL,&si,&pi));
        FILE *f=fopen(argv[2],"wb");assert(f);fprintf(f,"%lu",pi.dwProcessId);fclose(f);
        CloseHandle(pi.hThread);CloseHandle(pi.hProcess);Sleep(30000);return 0;
    }
    if(argc>1&&!strcmp(argv[1],"--fastfail")) { ExitProcess(0xC0000409u); }
    if(argc>1&&!strcmp(argv[1],"--cfg")) {  // 0: Control Flow Guard off in this process
        PROCESS_MITIGATION_CONTROL_FLOW_GUARD_POLICY p={0};
        if(!GetProcessMitigationPolicy(GetCurrentProcess(),ProcessControlFlowGuardPolicy,&p,sizeof p)) return 3;
        return p.EnableControlFlowGuard?1:0;
    }
    assert(argc==2);
    char a[1200],b[1200];snprintf(a,sizeof a,"%s/first.pid",argv[1]);snprintf(b,sizeof b,"%s/second.pid",argv[1]);
    const char *one[]={exe,"--parent",a,NULL},*two[]={exe,"--parent",b,NULL};
    PlatProc first=plat_spawn(one,NULL,false),second=plat_spawn(two,NULL,false);assert(first&&second);
    HANDLE child1=OpenProcess(SYNCHRONIZE,FALSE,read_pid(a)),child2=OpenProcess(SYNCHRONIZE,FALSE,read_pid(b));
    assert(child1&&child2&&plat_proc_wait(first,false)==-1&&plat_proc_wait(second,false)==-1);
    plat_proc_kill(first);
    assert(WaitForSingleObject(child1,5000)==WAIT_OBJECT_0);
    assert(WaitForSingleObject(child2,0)==WAIT_TIMEOUT&&plat_proc_wait(second,false)==-1);
    plat_proc_kill(second);assert(WaitForSingleObject(child2,5000)==WAIT_OBJECT_0);
    CloseHandle(child1);CloseHandle(child2);
    const char *code[]={exe,"--code","7",NULL},*crash[]={exe,"--code",NULL};
    assert(plat_proc_wait(plat_spawn(code,NULL,false),true)==7);
    assert(plat_proc_wait(plat_spawn(crash,NULL,false),true)==255);
    const char *fastfail[]={exe,"--fastfail",NULL},*cfg[]={exe,"--cfg",NULL};
    assert(plat_proc_wait(plat_spawn(fastfail,NULL,false),true)==PLAT_PROC_FAST_FAIL);
    unsigned long cfg_error=1;
    PlatProc nocfg=plat_spawn_no_cfg(cfg,NULL,false,&cfg_error);
    assert(nocfg&&cfg_error==0&&plat_proc_wait(nocfg,true)==0);
    reject_job=true;
    assert(plat_proc_wait(plat_spawn(code,NULL,false),true)==7);
    const char *sleeper[]={exe,"--sleep",NULL};
    PlatProc fallback=plat_spawn(sleeper,NULL,false);
    assert(fallback && !((WinProcess *)fallback)->job && plat_proc_wait(fallback,false)==-1);
    plat_proc_kill(fallback);
    reject_job=false;
    // A file this process has open while it starts a child isn't the child's too: it can be replaced while the child runs
    // (the compile pool's threads start compilers and store objects side by side).
    char held[1200],other[1200];snprintf(held,sizeof held,"%s/held",argv[1]);snprintf(other,sizeof other,"%s/other",argv[1]);
    FILE *f=fopen(held,"wb"),*g=fopen(other,"wb");assert(f&&g);fclose(g);  // (fopen: an inheritable handle)
    PlatProc running=plat_spawn(sleeper,NULL,false);
    unsigned long error=1;
    PlatProc generator=plat_spawn_no_cfg(sleeper,NULL,false,&error);
    PlatProc reader=plat_spawn_stdin(sleeper,NULL,false,other);
    fclose(f);
    assert(running&&generator&&reader&&plat_proc_wait(running,false)==-1);
    assert(MoveFileExA(other,held,MOVEFILE_REPLACE_EXISTING)==0);  // (the reader's own stdin is in use, as it should be)
    plat_proc_kill(reader);
    assert(MoveFileExA(other,held,MOVEFILE_REPLACE_EXISTING)!=0);
    plat_proc_kill(running);plat_proc_kill(generator);
    puts("Windows process trees: isolated cancellation, crash status, CFG-off start, no stray handles and fallback without job assignment passed");
    return 0;
}
