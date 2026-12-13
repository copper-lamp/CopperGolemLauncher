#include "ProcessIdentitySpoof.h"

#include <dlfcn.h>
#include <fcntl.h>
#include <sys/prctl.h>
#include <unistd.h>

#include <cstdint>
#include <cstring>

// NDK 部分 sysroot 的 prctl.h 不带这些常量；数值是稳定 ABI（linux/prctl.h）。
#ifndef PR_SET_MM
#define PR_SET_MM 36
#endif
#ifndef PR_SET_MM_ARG_START
#define PR_SET_MM_ARG_START 6
#endif
#ifndef PR_SET_MM_ARG_END
#define PR_SET_MM_ARG_END 7
#endif

namespace copper::panel {
namespace {

constexpr std::size_t kCmdlineBuffer = 256;
constexpr std::size_t kCommLength = 16;

bool ReadCmdline(char (&out)[kCmdlineBuffer]) {
    const int fd = open("/proc/self/cmdline", O_RDONLY | O_CLOEXEC);
    if (fd < 0) return false;
    const ssize_t n = read(fd, out, sizeof(out) - 1);
    close(fd);
    return n > 0;
}

/// bionic 导出 __progname，指向 argv[0] 那块栈内存。
const char *Progname() {
    const char **slot = reinterpret_cast<const char **>(dlsym(RTLD_DEFAULT, "__progname"));
    return (slot && *slot) ? *slot : nullptr;
}

} // namespace

SpoofResult RewriteProcessIdentity(const char *target) {
    SpoofResult result;
    if (!target || *target == '\0' || std::strlen(target) >= kCmdlineBuffer) {
        result.failure = "invalid target name";
        return result;
    }
    const std::size_t targetLen = std::strlen(target);

    char current[kCmdlineBuffer] = {0};
    if (!ReadCmdline(current)) {
        result.failure = "cannot read /proc/self/cmdline";
        return result;
    }
    if (std::strncmp(current, target, targetLen) == 0) {
        result.alreadyTarget = true;
        result.cmdline = true;
        result.prognameAndComm = true;
        return result;
    }

    const char *progname = Progname();
    if (progname == nullptr) {
        result.failure = "__progname unavailable";
        return result;
    }
    // 只在原 argv[0] 的缓冲区内就地改写：跨缓冲区拼接会踩到别的栈数据。
    const std::size_t prognameLen = std::strlen(progname);
    if (prognameLen < targetLen + 1) {
        result.failure = "__progname too short";
        return result;
    }

    char *const storage = const_cast<char *>(progname);
    std::memset(storage, 0, prognameLen);
    std::memcpy(storage, target, targetLen);

    char comm[kCommLength] = {0};
    std::strncpy(comm, target, kCommLength - 1);
    prctl(PR_SET_NAME, comm);
    result.prognameAndComm = true;

    // 关键一步：/proc/self/cmdline 由内核按 [arg_start, arg_end) 读出，
    // 把窗口收紧到刚写好的这段内存，外部看到的才是新名字。
    const std::uintptr_t argStart = reinterpret_cast<std::uintptr_t>(storage);
    const std::uintptr_t argEnd = argStart + targetLen + 1;
    const bool startOk = prctl(PR_SET_MM, PR_SET_MM_ARG_START, argStart) == 0;
    const bool endOk = prctl(PR_SET_MM, PR_SET_MM_ARG_END, argEnd) == 0;
    result.cmdline = startOk && endOk;
    if (!result.cmdline) {
        // 内核或 SELinux 拒绝：progname/comm 变了但 cmdline 仍是真名。
        result.failure = "PR_SET_MM denied";
    }
    return result;
}

void ReadProcessIdentity(char *cmdlineOut, int cmdlineSize, char *commOut, int commSize) {
    if (cmdlineOut && cmdlineSize > 0) {
        cmdlineOut[0] = '\0';
        char buffer[kCmdlineBuffer] = {0};
        if (ReadCmdline(buffer)) {
            std::strncpy(cmdlineOut, buffer, static_cast<std::size_t>(cmdlineSize - 1));
            cmdlineOut[cmdlineSize - 1] = '\0';
        }
    }
    if (commOut && commSize > 0) {
        commOut[0] = '\0';
        const int fd = open("/proc/self/comm", O_RDONLY | O_CLOEXEC);
        if (fd >= 0) {
            const ssize_t n = read(fd, commOut, static_cast<std::size_t>(commSize - 1));
            close(fd);
            if (n > 0) commOut[n] = '\0';
        }
    }
}

} // namespace copper::panel
