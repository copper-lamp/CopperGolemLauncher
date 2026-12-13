// 进程身份改写（仅 :game 进程）。
//
// 部分 Levi 模组会校验启动器包名/进程名，不匹配就拒绝加载或注册。这里在模组
// dlopen 之前把**本进程**的内核身份一次性改写成 LeviLauncher 的名字，让那些
// 校验放行；读方代码一行都不用改。
//
// 作用域严格限定在调用它的进程：prctl(PR_SET_MM) 与 bionic 的 __progname 都是
// 进程私有状态，启动器主进程完全不受影响。
//
// 全部步骤 fail-open：失败只记录，不抛异常、不回滚，避免因为伪装失败导致游戏起不来。

#pragma once

namespace copper::panel {

struct SpoofResult {
    /** /proc/self/cmdline 已指向目标名（PR_SET_MM 被内核/SELinux 允许）。 */
    bool cmdline = false;
    /** bionic __progname 与 task comm 已改写。 */
    bool prognameAndComm = false;
    /** 本来就已经是目标名，没有写入。 */
    bool alreadyTarget = false;
    /** 完全没改写时的静态原因；成功时为空串。 */
    const char *failure = "";
};

/** 把当前进程身份改写成 target。幂等，可重复调用。 */
SpoofResult RewriteProcessIdentity(const char *target);

/** 读回 /proc/self/cmdline 与 /proc/self/comm，用于确认是否真的生效。 */
void ReadProcessIdentity(char *cmdlineOut, int cmdlineSize, char *commOut, int commSize);

} // namespace copper::panel
