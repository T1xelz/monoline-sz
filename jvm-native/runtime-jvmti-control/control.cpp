// Positive control for the JVMTI ABI, redefinition and JIT caller invalidation.
#include <jni.h>
#include <jvmti.h>

#include <cstddef>
#include <cstdio>
#include <string>
#include <vector>

static_assert(offsetof(jvmtiInterface_1_, RedefineClasses) == 86 * sizeof(void*));
static_assert(offsetof(jvmtiInterface_1_, GetVersionNumber) == 87 * sizeof(void*));
static_assert(offsetof(jvmtiInterface_1_, GetCapabilities) == 88 * sizeof(void*));
static_assert(offsetof(jvmtiInterface_1_, GetPotentialCapabilities) == 139 * sizeof(void*));
static_assert(offsetof(jvmtiInterface_1_, AddCapabilities) == 141 * sizeof(void*));

static jvmtiEnv* sz_jvmti_control_env = nullptr;

extern "C" JNIEXPORT jint JNICALL Agent_OnLoad(JavaVM* vm, char*, void*) {
    if (vm->GetEnv(reinterpret_cast<void**>(&sz_jvmti_control_env), JVMTI_VERSION_1_2) != JNI_OK) {
        std::fprintf(stderr, "JVMTI control: GetEnv failed\n");
        return JNI_ERR;
    }
    jvmtiCapabilities capabilities{};
    capabilities.can_redefine_classes = 1;
    if (sz_jvmti_control_env->AddCapabilities(&capabilities) != JVMTI_ERROR_NONE) {
        std::fprintf(stderr, "JVMTI control: AddCapabilities failed\n");
        return JNI_ERR;
    }
    jint version = 0;
    if (sz_jvmti_control_env->GetVersionNumber(&version) != JVMTI_ERROR_NONE) {
        return JNI_ERR;
    }
    std::fprintf(stderr, "JVMTI control: version=0x%x redefine=yes\n", version);
    return JNI_OK;
}

extern "C" JNIEXPORT jint JNICALL JNI_OnLoad(JavaVM*, void*) {
    return JNI_VERSION_1_8;
}

extern "C" JNIEXPORT void JNICALL Java_HotSwapControl_replace(JNIEnv* env, jclass klass, jbyteArray input) {
    if (!sz_jvmti_control_env || !input) {
        const auto error = env->FindClass("java/lang/IllegalStateException");
        if (error) {
            env->ThrowNew(error, "JVMTI agent is not initialized or class bytes are null");
        }
        return;
    }
    const auto length = env->GetArrayLength(input);
    std::vector<jbyte> bytes(static_cast<std::size_t>(length));
    env->GetByteArrayRegion(input, 0, length, bytes.data());
    if (env->ExceptionCheck()) {
        return;
    }
    const jvmtiClassDefinition definition{
        klass, length, reinterpret_cast<const unsigned char*>(bytes.data())
    };
    const auto result = sz_jvmti_control_env->RedefineClasses(1, &definition);
    if (result != JVMTI_ERROR_NONE) {
        const auto error = env->FindClass("java/lang/IllegalStateException");
        if (error) {
            const auto message = "RedefineClasses failed: " + std::to_string(result);
            env->ThrowNew(error, message.c_str());
        }
    }
}
