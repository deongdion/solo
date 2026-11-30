// The companion native for the plugin dex (F10 end to end): the dex's Orchestrator.doCommand is
// native, implemented here and bound by its exported JNI name. The orchestration that decides the
// command sequence stays in the dex bytecode; this is only the per-command primitive.
#include <jni.h>

JNIEXPORT jint JNICALL Java_plugin_Orchestrator_doCommand(JNIEnv* env, jclass clazz, jint cmd, jint arg) {
    (void)env;
    (void)clazz;
    return cmd * 1000 + arg;
}
