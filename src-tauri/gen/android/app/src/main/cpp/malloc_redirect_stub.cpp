// 1.26.70 起 libminecraftpe.so 把 libMallocRedirect.so（mimalloc shim）列为第一个
// DT_NEEDED。游戏包里的真实实现会让引擎的 malloc/free 落到 mimalloc，而未打 tag 的
// 指针再经 bionic 的 free 释放会触发 "Pointer tag ... was truncated" 的 SIGABRT。
//
// 这里提供一个不导出 malloc/free 的空实现：链接器解析引擎的 DT_NEEDED 时命中它，
// 引擎与 libc++_shared 的 malloc/free 因此统一回落到 bionic（与 1.26.62 无该库时一致）。
// 保留 mimalloc 需要把 shim 与 libc++_shared 载入同一个 linker group，Java 的
// System.load 无法把实例缓存目录加入链接器搜索路径，留作后续 native 方案。

extern "C" int copper_malloc_redirect_stub(void) { return 0; }
