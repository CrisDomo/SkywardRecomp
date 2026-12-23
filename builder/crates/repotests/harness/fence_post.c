
int main(void) {
    assert(renderer_fence_seq()==0);
    for (unsigned generation=1;generation<=33;generation++) {
        // Returning to a ring slot leaves the completed generation's begun
        // flags set. sub() clears them only when the next recording starts.
        assert(renderer_fence_seq()==submit_seq);
        subs[cur_sub].seq=generation;
        subs[cur_sub].main_begun=false; subs[cur_sub].upload_begun=true;
        assert(renderer_fence_seq()==generation);
        subs[cur_sub].upload_begun=false; subs[cur_sub].main_begun=true;
        assert(renderer_fence_seq()==generation);
        submit_seq=generation; cur_sub=(cur_sub+1)%8;
        assert(renderer_fence_seq()==submit_seq); // empty QueueFenceSync + submit
    }
    // A prepared but empty slot also has no pending submission.
    subs[cur_sub].seq=submit_seq+1;
    subs[cur_sub].main_begun=subs[cur_sub].upload_begun=false;
    assert(renderer_fence_seq()==submit_seq);
    puts("PASS: initial, pending upload/main, empty fences and repeated ring wraps");
}
