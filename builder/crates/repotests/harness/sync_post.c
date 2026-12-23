
int main(int argc, char **argv) {
    assert(argc==2);
    const char *mode=argv[1];
    if (!strcmp(mode,"query-ok")) {
        assert(vk_completed_seq()==42 && calls==1);
    } else if (!strncmp(mode,"query-",6)) {
        result=!strcmp(mode,"query-lost") ? VK_ERROR_DEVICE_LOST : VK_ERROR_OUT_OF_HOST_MEMORY;
        vk_completed_seq();
        puts("accepted a failed timeline query");
    } else if (!strcmp(mode,"wait-zero")) {
        wait_why="no submission"; result=VK_TIMEOUT;
        vk_wait_seq(0);
        assert(!calls && !accounts && !resolved && !wait_why);
    } else if (!strcmp(mode,"wait-recorder")) {  // not handed to the driver yet: the recorder first, then the GPU
        rec_sub=3;
        vk_wait_seq(9);
        assert(rec_waited==9 && calls==1 && accounts==1 && resolved==9);
    } else if (!strcmp(mode,"wait-unqueued")) {  // nothing queued at all: no wait
        submit_seq=0; rec_sub=0; wait_why="unqueued";
        vk_wait_seq(9);
        assert(!rec_waited && !calls && !accounts && !resolved && !wait_why);
    } else {
        result=!strcmp(mode,"wait-timeout") ? VK_TIMEOUT : !strcmp(mode,"wait-lost") ? VK_ERROR_DEVICE_LOST : VK_SUCCESS;
        vk_wait_seq(9);
        if (result!=VK_SUCCESS) puts("reused in-flight resources after a failed wait");
        else assert(calls==1 && accounts==1 && resolved==9 && stat_wait_ns && cum_wait && !faults && !dumps);
    }
    puts("completed");
}
