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
        "${CMAKE_CURRENT_LIST_DIR}/preloader_jni.cpp")
