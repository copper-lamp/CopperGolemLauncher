// Diagnostics implementation.

#include "PanelLog.h"

#include <android/log.h>

#include <atomic>
#include <cstdarg>
#include <cstdio>
#include <cstring>
#include <mutex>
#include <string>

namespace copper::panel::log {

namespace {

constexpr const char *kTag = "CopperPanel";

std::mutex g_mutex;
std::string g_logFile;
std::atomic<unsigned long long> g_lines{0};

void Write(int priority, const char *level, const char *format, va_list args) {
    char message[1024];
    const int written = std::vsnprintf(message, sizeof(message), format, args);
    if (written < 0) {
        return;
    }
    __android_log_write(priority, kTag, message);

    std::lock_guard<std::mutex> lock(g_mutex);
    if (g_logFile.empty()) {
        return;
    }
    std::FILE *file = std::fopen(g_logFile.c_str(), "ab");
    if (file == nullptr) {
        return;
    }
    std::fprintf(file, "[%s] %s\n", level, message);
    std::fclose(file);
    g_lines.fetch_add(1, std::memory_order_relaxed);
}

} // namespace

void SetLogFile(const char *path) {
    std::lock_guard<std::mutex> lock(g_mutex);
    g_logFile = path != nullptr ? path : "";
}

void Info(const char *format, ...) {
    va_list args;
    va_start(args, format);
    Write(ANDROID_LOG_INFO, "I", format, args);
    va_end(args);
}

void Warn(const char *format, ...) {
    va_list args;
    va_start(args, format);
    Write(ANDROID_LOG_WARN, "W", format, args);
    va_end(args);
}

void Error(const char *format, ...) {
    va_list args;
    va_start(args, format);
    Write(ANDROID_LOG_ERROR, "E", format, args);
    va_end(args);
}

unsigned long long WrittenLines() { return g_lines.load(std::memory_order_relaxed); }

} // namespace copper::panel::log
