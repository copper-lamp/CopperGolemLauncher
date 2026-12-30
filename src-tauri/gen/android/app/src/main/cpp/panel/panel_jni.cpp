// JNI entry points for the in-game panel.
//
// Kotlin counterpart: com.copperlamp.coppergolem.game.CopperPanelBridge.
//
// The activity forwards every input event twice: first it asks the panel
// whether it wants the event (`nativeShouldConsume*`), then it either pushes it
// into the panel or hands it to the mod bridge. This file is deliberately thin:
// all state lives in OverlayHost.

#include <jni.h>

#include <cmath>

#include <string>
#include <utility>

#include "pl/Input.hpp"
#include "pl/runtime/InputBridge.h"
#include "pl/runtime/ModMenuBridge.h"

#include "OverlayHost.h"

namespace {

std::string ToStdString(JNIEnv *env, jstring value) {
    if (value == nullptr) {
        return {};
    }
    const char *chars = env->GetStringUTFChars(value, nullptr);
    if (chars == nullptr) {
        return {};
    }
    std::string result(chars);
    env->ReleaseStringUTFChars(value, chars);
    return result;
}

} // namespace

using copper::panel::OverlayHost;
using copper::panel::TouchAction;

extern "C" {

JNIEXPORT jboolean JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeInitialize(JNIEnv *env, jobject thiz, jstring filesDir,
                                                                        jobject activity, jstring panelDir,
                                                                        jstring resetId, jboolean showEntry) {
    (void)thiz;
    const std::string directory = ToStdString(env, filesDir);
    const std::string panelDirectory = ToStdString(env, panelDir);
    if (directory.empty() || panelDirectory.empty()) {
        return JNI_FALSE;
    }
    OverlayHost &host = OverlayHost::Instance();
    host.Initialize(env, activity, directory, panelDirectory, ToStdString(env, resetId), showEntry == JNI_TRUE);
    return host.IsHookInstalled() ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT void JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeShutdown(JNIEnv *env, jobject thiz) {
    (void)env;
    (void)thiz;
    OverlayHost::Instance().Shutdown();
}

JNIEXPORT void JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeAttachActivity(JNIEnv *env, jobject thiz,
                                                                            jobject activity) {
    (void)thiz;
    OverlayHost::Instance().AttachActivity(env, activity);
}

JNIEXPORT void JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeDetachActivity(JNIEnv *env, jobject thiz) {
    (void)env;
    (void)thiz;
    OverlayHost::Instance().DetachActivity();
}

JNIEXPORT void JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeSetViewSize(JNIEnv *env, jobject thiz, jint width,
                                                                         jint height) {
    (void)env;
    (void)thiz;
    OverlayHost::Instance().SetViewSize(width, height);
}

JNIEXPORT void JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeSetDensity(JNIEnv *env, jobject thiz, jfloat density) {
    (void)env;
    (void)thiz;
    OverlayHost::Instance().SetDensity(density);
}

JNIEXPORT void JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeSetInsets(JNIEnv *env, jobject thiz, jfloat left,
                                                                       jfloat top, jfloat right, jfloat bottom) {
    (void)env;
    (void)thiz;
    OverlayHost::Instance().SetInsets(left, top, right, bottom);
}

JNIEXPORT void JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeSetSystemDark(JNIEnv *env, jobject thiz, jboolean dark) {
    (void)env;
    (void)thiz;
    OverlayHost::Instance().SetSystemDark(dark == JNI_TRUE);
}

JNIEXPORT void JNICALL Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeRequestOpen(JNIEnv *env, jobject thiz) {
    (void)env;
    (void)thiz;
    OverlayHost::Instance().RequestOpen();
}

JNIEXPORT void JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeRequestClose(JNIEnv *env, jobject thiz) {
    (void)env;
    (void)thiz;
    OverlayHost::Instance().RequestClose();
}

JNIEXPORT void JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeRequestToggle(JNIEnv *env, jobject thiz) {
    (void)env;
    (void)thiz;
    OverlayHost::Instance().RequestToggle();
}

JNIEXPORT jboolean JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeIsOpen(JNIEnv *env, jobject thiz) {
    (void)env;
    (void)thiz;
    return OverlayHost::Instance().IsOpen() ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jobjectArray JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeCompatButtons(JNIEnv *env, jobject) {
    const auto snapshot = OverlayHost::Instance().GetCompatSnapshot();
    jclass strings = env->FindClass("java/lang/String");
    if (strings == nullptr) return nullptr;
    auto result = env->NewObjectArray(static_cast<jsize>(snapshot.buttons.size() * 3), strings, nullptr);
    if (result == nullptr) return nullptr;
    jsize index = 0;
    for (const auto &button : snapshot.buttons) {
        const char flags[] = {button.active ? '1' : '0', button.iconVisible ? '1' : '0',
                              button.requested ? '1' : '0', button.moduleEnabled ? '1' : '0', '\0'};
        for (const char *part : {button.id.c_str(), button.moduleId.c_str(), static_cast<const char *>(flags)}) {
            jstring item = env->NewStringUTF(part);
            if (item == nullptr) return nullptr;
            env->SetObjectArrayElement(result, index++, item);
            env->DeleteLocalRef(item);
            if (env->ExceptionCheck()) return nullptr;
        }
    }
    return result;
}

JNIEXPORT jintArray JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeCompatPosition(JNIEnv *env, jobject, jstring id) {
    const auto position = OverlayHost::Instance().GetCompatPosition(ToStdString(env, id));
    if (!position) return nullptr;
    const jint values[] = {static_cast<jint>(std::lround(position->x)), static_cast<jint>(std::lround(position->y))};
    auto result = env->NewIntArray(2);
    if (result != nullptr) env->SetIntArrayRegion(result, 0, 2, values);
    return result;
}

JNIEXPORT jboolean JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeCompatEditorActive(JNIEnv *, jobject) {
    return OverlayHost::Instance().GetCompatSnapshot().editing ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jboolean JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeCompatModuleEnabled(
    JNIEnv *env, jobject, jstring id, jboolean fallback) {
    const auto moduleId = ToStdString(env, id);
    std::vector<pl::runtime::RegisteredModule> entries;
    pl::runtime::GetRegisteredModulesInfo(entries);
    for (const auto &entry : entries) {
        if (entry.module_id == moduleId) return entry.enabled ? JNI_TRUE : JNI_FALSE;
    }
    return fallback;
}

JNIEXPORT void JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeCompatButtonCommand(
    JNIEnv *env, jobject, jstring id, jint command, jint x, jint y, jfloat value) {
    OverlayHost::Instance().QueueCompatButtonCommand(ToStdString(env, id), command, x, y, value);
}

JNIEXPORT jboolean JNICALL Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeShouldConsumeTouch(
    JNIEnv *env, jobject thiz, jint action, jint pointerId, jfloat x, jfloat y) {
    (void)env;
    (void)thiz;
    return OverlayHost::Instance().ShouldConsumeTouch(static_cast<TouchAction>(action), pointerId, x, y) ? JNI_TRUE
                                                                                                        : JNI_FALSE;
}

JNIEXPORT void JNICALL Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeTouch(
    JNIEnv *env, jobject thiz, jint action, jint pointerId, jfloat x, jfloat y) {
    (void)env;
    (void)thiz;
    OverlayHost::Instance().PushTouch(static_cast<TouchAction>(action), pointerId, x, y);
}

JNIEXPORT jboolean JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeShouldConsumeKey(JNIEnv *env, jobject thiz, jint keyCode,
                                                                              jboolean down) {
    (void)env;
    (void)thiz;
    return OverlayHost::Instance().ShouldConsumeKey(keyCode, down == JNI_TRUE) ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT void JNICALL Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeKey(
    JNIEnv *env, jobject thiz, jint keyCode, jint unicode, jboolean down) {
    (void)env;
    (void)thiz;
    OverlayHost::Instance().PushKey(keyCode, static_cast<unsigned int>(unicode), down == JNI_TRUE);
}

JNIEXPORT jboolean JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeShouldConsumeText(JNIEnv *env, jobject thiz) {
    (void)env;
    (void)thiz;
    return OverlayHost::Instance().ShouldConsumeText() ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT void JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeText(JNIEnv *env, jobject thiz, jstring text) {
    (void)thiz;
    OverlayHost::Instance().PushText(ToStdString(env, text));
}

JNIEXPORT jboolean JNICALL Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeDispatchTouchToMods(
    JNIEnv *env, jobject thiz, jint action, jint pointerId, jfloat x, jfloat y) {
    (void)env;
    (void)thiz;
    return OverlayHost::Instance().DispatchTouchToMods(static_cast<TouchAction>(action), pointerId, x, y) ? JNI_TRUE
                                                                                                         : JNI_FALSE;
}

JNIEXPORT jboolean JNICALL Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeDispatchKeyToMods(
    JNIEnv *env, jobject thiz, jint keyCode, jint unicode, jboolean down) {
    (void)env;
    (void)thiz;
    return OverlayHost::Instance().DispatchKeyToMods(keyCode, static_cast<unsigned int>(unicode), down == JNI_TRUE)
               ? JNI_TRUE
               : JNI_FALSE;
}

JNIEXPORT jboolean JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeDispatchTextToMods(JNIEnv *env, jobject thiz,
                                                                                jstring text) {
    (void)thiz;
    return OverlayHost::Instance().DispatchTextToMods(ToStdString(env, text)) ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jboolean JNICALL Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeDispatchMouseToMods(
    JNIEnv *env, jobject thiz, jint button, jboolean down) {
    (void)env;
    (void)thiz;
    return OverlayHost::Instance().DispatchMouseToMods(button, down == JNI_TRUE) ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT void JNICALL Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeDispatchDocumentResult(
    JNIEnv *env, jobject thiz, jboolean success, jstring path, jstring displayName, jstring error) {
    (void)thiz;
    pl::input::DocumentResult result;
    result.success = success == JNI_TRUE;
    result.path = ToStdString(env, path);
    result.displayName = ToStdString(env, displayName);
    result.error = ToStdString(env, error);
    pl::runtime::DispatchDocumentResult(std::move(result));
}

JNIEXPORT void JNICALL
Java_com_copperlamp_coppergolem_game_CopperPanelBridge_nativeClearDocumentRequest(JNIEnv *env, jobject thiz) {
    (void)env;
    (void)thiz;
    pl::runtime::ClearDocumentRequest();
}

} // extern "C"
