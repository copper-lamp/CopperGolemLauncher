cmake_minimum_required(VERSION 3.22)

# Android preloader integration.
#
# The upstream project is vendored as a submodule under
# `<repo>/native/preloader-android` and is only ever built for Android. This
# wrapper keeps the build out of the upstream tree, appends our own JNI bridge
# source, and pins the output directory so CI can collect the artifact without
# walking the CMake binary tree.

project(copper_preloader_wrapper LANGUAGES CXX)

if(NOT ANDROID)
    message(FATAL_ERROR "The preloader can only be built with the Android toolchain.")
endif()

if(NOT CMAKE_ANDROID_ARCH_ABI STREQUAL "arm64-v8a")
    message(FATAL_ERROR
            "The preloader is shipped for arm64-v8a only, got ${CMAKE_ANDROID_ARCH_ABI}")
endif()

set(PRELOADER_SOURCE_DIR
        "${CMAKE_CURRENT_LIST_DIR}/../../../../../../../native/preloader-android")

if(NOT EXISTS "${PRELOADER_SOURCE_DIR}/CMakeLists.txt")
    message(FATAL_ERROR
            "Preloader submodule is missing at ${PRELOADER_SOURCE_DIR}. "
            "Fetch git submodules or build with -Pcopper.preloader=false.")
endif()

# Keep the produced shared object at a predictable path for CI collection.
set(CMAKE_LIBRARY_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/preloader")
set(CMAKE_RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/preloader")
set(CMAKE_ARCHIVE_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/preloader")

add_subdirectory(
        "${PRELOADER_SOURCE_DIR}"
        "${CMAKE_BINARY_DIR}/preloader-build")

# Our original JNI surface. The source is appended to the upstream target so it
# shares the same visibility settings and static dependencies.
target_sources(preloader PRIVATE
        "${CMAKE_CURRENT_LIST_DIR}/preloader_jni.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/ProcessIdentitySpoof.cpp")

# In-game mod panel. Appended to the same target so it links against EGL,
# GLESv3, GlossHook, lunasvg and the public runtime headers without rebuilding
# any of them.
set(COPPER_PANEL_SOURCES
        "${CMAKE_CURRENT_LIST_DIR}/panel/PanelAtlas.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/PanelBatch.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/PanelConfigView.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/PanelGl.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/PanelGlass.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/PanelHudEditorView.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/PanelHudLayer.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/PanelInput.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/PanelJni.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/PanelJson.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/PanelLog.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/PanelModulesView.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/PanelPrefs.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/PanelRegistry.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/PanelSettingsView.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/PanelShell.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/PanelTheme.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/PanelTypes.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/PanelUi.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/OverlayHost.cpp"
        "${CMAKE_CURRENT_LIST_DIR}/panel/panel_jni.cpp")

target_sources(preloader PRIVATE ${COPPER_PANEL_SOURCES})
target_include_directories(preloader PRIVATE "${CMAKE_CURRENT_LIST_DIR}/panel")

# 1.26.70+ 引擎把 mimalloc shim 列为第一个 DT_NEEDED；启动器自带一个不导出
# malloc/free 的空实现顶替它（详见 malloc_redirect_stub.cpp）。SONAME 必须是
# libMallocRedirect.so，链接器才能按引擎的 DT_NEEDED 解析到它。
add_library(copper_malloc_redirect SHARED "${CMAKE_CURRENT_LIST_DIR}/malloc_redirect_stub.cpp")
set_target_properties(copper_malloc_redirect PROPERTIES OUTPUT_NAME "MallocRedirect")
