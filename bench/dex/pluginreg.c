// The same primitive as plugin.c (doCommand = cmd*1000+arg), but bound at load time by JNI_OnLoad
// through RegisterNatives instead of an exported Java_ symbol -- the way a protected library really
// binds its natives. The plugin dex is unchanged; only how doCommand is resolved differs, so the
// F10 end-to-end test exercises the RegisterNatives dispatch path as well as the Java_ export one.
#include <jni.h>

static jint doCommand(JNIEnv* env, jclass clazz, jint cmd, jint arg) {
    (void)env;
    (void)clazz;
    return cmd * 1000 + arg;
}

JNIEXPORT jint JNI_OnLoad(JavaVM* vm, void* reserved) {
    (void)reserved;
    JNIEnv* env;
    if ((*vm)->GetEnv(vm, (void**)&env, JNI_VERSION_1_6) != JNI_OK) {
        return -1;
    }
    jclass c = (*env)->FindClass(env, "plugin/Orchestrator");
    JNINativeMethod methods[] = {
        {"doCommand", "(II)I", (void*)doCommand},
    };
    if ((*env)->RegisterNatives(env, c, methods, 1) != 0) {
        return -2;
    }
    return JNI_VERSION_1_6;
}
