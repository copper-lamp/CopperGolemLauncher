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
    pl::runtime::InitGameHooks();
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

} // extern "C"
