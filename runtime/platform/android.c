// Android uses Linux's POSIX platform layer. The Linux implementation below is compiled for arm64 by the NDK;
// Android-specific process and path behavior is handled under __ANDROID__ in linux.c and paths.c.
#if !defined(__ANDROID__)
#error "runtime/platform/android.c must be built with the Android NDK"
#endif
#include "linux.c"
