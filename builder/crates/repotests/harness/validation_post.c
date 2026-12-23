
static void cleanup(void) { puts("cleanup"); }
int main(int argc, char **argv) {
    assert(argc==2); scenario=argv[1]; atexit(cleanup);
    create_instance();
    bool wanted=getenv("LARECOMP_VK_VALIDATION") || getenv("LARECOMP_VK_VALIDATION_STOP");
    assert(requested_validation==wanted);
    if (!strcmp(scenario,"missing-layer")) assert(instance_calls==2 && !callback_calls);
    else assert(instance_calls==1);
    VkDebugUtilsMessengerCallbackDataEXT message={.sType=VK_STRUCTURE_TYPE_DEBUG_UTILS_MESSENGER_CALLBACK_DATA_EXT,
                                                  .pMessage="synthetic warning"};
    if (!strcmp(scenario,"limit-error"))
        for (int i=0;i<501;i++) debug_cb(VK_DEBUG_UTILS_MESSAGE_SEVERITY_WARNING_BIT_EXT,0,&message,NULL);
    if (!strcmp(scenario,"warning")) debug_cb(VK_DEBUG_UTILS_MESSAGE_SEVERITY_WARNING_BIT_EXT,0,&message,NULL);
    if (!strcmp(scenario,"error") || !strcmp(scenario,"limit-error")) {
        message.pMessage="synthetic validation error";
        debug_cb(VK_DEBUG_UTILS_MESSAGE_SEVERITY_ERROR_BIT_EXT,0,&message,NULL);
    }
    puts("completed");
}
