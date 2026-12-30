// JNI surface for the CopperGolem game process.
//
// The upstream target already exports a JNI surface bound to another launcher's
// package name, so this file provides our own class-bound entry points and
// forwards to the same public C++ interfaces:
//
//   ModManager::LoadModLibrary / EnableLoadedMods / DisableAndUnloadLoadedMods
//   pl::runtime::ConfigureGameHooks
//
// Keeping the wrapper in-tree means the upstream source stays a pristine
// submodule and the only CopperGolem-specific glue is this file plus
// CopperPreloaderBridge.kt.

#include <jni.h>

#include <exception>
#include <filesystem>
#include <optional>
#include <string>

#include "pl/Logger.hpp"
#include "pl/internal/ModManager.h"
#include "pl/runtime/GameHooks.h"
#include "pl/runtime/JavaRuntime.h"
#include "pl/runtime/ModMenuBridge.h"

#include "ProcessIdentitySpoof.h"

namespace {

std::optional<std::string> ToStdString(JNIEnv *env, jstring value) {
  if (value == nullptr) {
    return std::nullopt;
  }
  const char *chars = env->GetStringUTFChars(value, nullptr);
  if (chars == nullptr) {
    return std::nullopt;
  }
  std::string result(chars);
  env->ReleaseStringUTFChars(value, chars);
  return result;
}

} // namespace

extern "C" {

JNIEXPORT jboolean JNICALL
Java_com_copperlamp_coppergolem_game_CopperPreloaderBridge_nativeLoadMod(
    JNIEnv *env, jclass clazz, jstring libraryPath, jstring modRootPath) {
  (void)clazz;

  const auto library = ToStdString(env, libraryPath);
  if (!library || library->empty()) {
    preloaderLogger.error("Preloader rejected an empty mod library path");
    return JNI_FALSE;
  }

  std::optional<std::filesystem::path> modRoot;
  if (const auto root = ToStdString(env, modRootPath); root && !root->empty()) {
    modRoot = std::filesystem::path(*root);
  }

  JavaVM *vm = pl::runtime::GetJavaVm();
  if (vm == nullptr) {
    preloaderLogger.error("Preloader JavaVM is not initialized");
    return JNI_FALSE;
  }

  try {
    const bool loaded =
        ModManager::LoadModLibrary(std::filesystem::path(*library), modRoot, vm);
    if (!loaded) {
      preloaderLogger.error("Preloader could not load {}", *library);
    }
    return loaded ? JNI_TRUE : JNI_FALSE;
  } catch (const std::exception &error) {
    preloaderLogger.error("Preloader load threw for {}: {}", *library,
                          error.what());
    return JNI_FALSE;
  } catch (...) {
    preloaderLogger.error("Preloader load threw an unknown exception for {}",
                          *library);
    return JNI_FALSE;
  }
}

JNIEXPORT void JNICALL
Java_com_copperlamp_coppergolem_game_CopperPreloaderBridge_nativeEnableLoadedMods(
    JNIEnv *env, jclass clazz) {
  (void)env;
  (void)clazz;
  try {
    ModManager::EnableLoadedMods();
    preloaderLogger.info("Native mod activation finished: modules={}, buttons={}",
                         pl::runtime::GetRegisteredModuleCount(),
                         pl::runtime::GetRegisteredButtonCount());
  } catch (const std::exception &error) {
    preloaderLogger.error("Preloader enable threw: {}", error.what());
  } catch (...) {
    preloaderLogger.error("Preloader enable threw an unknown exception");
  }
}

JNIEXPORT void JNICALL
Java_com_copperlamp_coppergolem_game_CopperPreloaderBridge_nativeDisableAndUnloadLoadedMods(
    JNIEnv *env, jclass clazz) {
  (void)env;
  (void)clazz;
  try {
    ModManager::DisableAndUnloadLoadedMods();
  } catch (const std::exception &error) {
    preloaderLogger.error("Preloader unload threw: {}", error.what());
  } catch (...) {
    preloaderLogger.error("Preloader unload threw an unknown exception");
  }
}

JNIEXPORT void JNICALL
Java_com_copperlamp_coppergolem_game_CopperPreloaderBridge_nativeConfigureSignatureRules(
    JNIEnv *env, jclass clazz, jstring rulesPath, jstring minecraftVersion) {
  (void)clazz;
  const auto rules = ToStdString(env, rulesPath);
  const auto version = ToStdString(env, minecraftVersion);
  try {
    pl::runtime::ConfigureGameHooks(rules.value_or(std::string{}),
                                    version.value_or(std::string{}));
  } catch (const std::exception &error) {
    preloaderLogger.error("Preloader rules configuration threw: {}",
                          error.what());
  } catch (...) {
    preloaderLogger.error(
        "Preloader rules configuration threw an unknown exception");
  }
}


/// 把 :game 进程身份改写成 target（仅在模组 dlopen 之前调用一次）。
/// 返回：bit0 = cmdline 已生效，bit1 = progname/comm 已改写，bit2 = 本来就是目标名。
JNIEXPORT jint JNICALL
Java_com_copperlamp_coppergolem_game_CopperPreloaderBridge_nativeSpoofProcessIdentity(
    JNIEnv *env, jclass clazz, jstring targetName) {
  (void)clazz;
  const auto target = ToStdString(env, targetName);
  if (!target || target->empty()) return -1;
  const auto result = copper::panel::RewriteProcessIdentity(target->c_str());
  if (!result.failure[0]) {
    preloaderLogger.info("process identity rewritten to {}", *target);
  } else {
    preloaderLogger.warn("process identity rewrite incomplete: {} (cmdline={})", result.failure,
                         result.cmdline);
  }
  int bits = 0;
  if (result.cmdline) bits |= 1;
  if (result.prognameAndComm) bits |= 2;
  if (result.alreadyTarget) bits |= 4;
  return bits;
}

/// 读回当前进程身份，供 Kotlin 侧记录日志确认是否真的生效。
JNIEXPORT jstring JNICALL
Java_com_copperlamp_coppergolem_game_CopperPreloaderBridge_nativeReadProcessIdentity(
    JNIEnv *env, jclass clazz) {
  (void)clazz;
  char cmdline[256] = {0};
  char comm[32] = {0};
  copper::panel::ReadProcessIdentity(cmdline, sizeof(cmdline), comm, sizeof(comm));
  std::string text = "cmdline=";
  text += cmdline;
  text += " comm=";
  text += comm;
  return env->NewStringUTF(text.c_str());
}
} // extern "C"
