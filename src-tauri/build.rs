// SPDX-License-Identifier: GPL-3.0-only
//
//! 构建脚本：Tauri 代码生成 + 应用清单。
//!
//! ## 平台判定必须用「目标」而不是 `cfg(windows)`
//!
//! 这个文件是**构建脚本**，永远由**宿主**编译器编译。因此在 Windows 上做
//! `cargo build --target aarch64-linux-android` 时，`cfg(windows)` 仍然为真——
//! 用它会走进「编译并链接 Windows 资源」的分支，产出的 COFF `.lib` 被塞进安卓链接
//! 命令，lld 直接报 `unknown file type`，表现为 `could not compile copper-core`。
//!
//! 所以下面一律用 `cfg!(target_os = "windows")` 与 cargo 提供的
//! `CARGO_CFG_TARGET_OS`（它们描述的是**目标**平台）来判断。

/// 本次构建的目标平台是否为 Windows。
///
/// 构建脚本里 `cfg!(target_os = ...)` 对**宿主**求值（cargo 用宿主的 rustc 编译构建
/// 脚本，且不会为目标平台设置 `--cfg`），所以唯一可靠的事实源是 cargo 注入的
/// `CARGO_CFG_TARGET_OS`。
fn target_is_windows() -> bool {
    std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
}

/// Common Controls v6 应用清单内容。
///
/// 依赖链里的 `muda` / `tao` 引用了 `comctl32!TaskDialogIndirect`，该导出只存在于
/// Common Controls v6。没有声明 v6 依赖的 PE 会让系统把 `comctl32.dll` 解析到 v5，
/// 加载器随即以 `0xc0000139 STATUS_ENTRYPOINT_NOT_FOUND` 终止进程。表现是
/// `cargo check --workspace` 完全正常，`cargo test --workspace` 却一条测试都跑不起来
/// （测试二进制根本没机会执行）。
///
/// 内容与 `tauri-build` 自带的清单逐字一致。
///
/// 无条件编译：本文件的 `cfg` 描述的都是宿主，而这份清单只在**目标**是 Windows 时才
/// 使用（判断见 `target_is_windows`）。宿主非 Windows 时它是死代码。
#[allow(dead_code)]
const APP_MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity
        type="win32"
        name="Microsoft.Windows.Common-Controls"
        version="6.0.0.0"
        processorArchitecture="*"
        publicKeyToken="6595b64144ccf1df"
        language="*"
      />
    </dependentAssembly>
  </dependency>
</assembly>
"#;

/// 编译应用清单资源，并把它链接到**本 crate 的所有目标**。
///
/// 为什么要接管清单的所有权：`tauri-build` 走 `WindowsResource::compile()`，而该
/// 函数只在「本 crate 带 bin 目标」时发 `cargo:rustc-link-arg-bins`——只覆盖可执行
/// 体。测试二进制 `deps/copper_core_lib-*.exe` 因此完全没有资源段，加载期即失败。
///
/// 为什么不用 `cargo:rustc-link-arg-tests`（语义上最贴切）：Cargo 1.98 直接以
/// `invalid instruction` 拒绝该指令（已用最小 crate 复现），`cargo:` 与 `cargo::`
/// 两种写法都一样，构建会硬失败。
///
/// 为什么让 `tauri-build` 不再自带清单：`rustc-link-arg` 覆盖全部目标，如果
/// `tauri-build` 再嵌一份自己的 `RT_MANIFEST`，同一个可执行体里就会出现两个同名资源，
/// `cvtres` 直接报 `CVT1100: 资源重复`。因此这里用
/// `WindowsAttributes::new_without_app_manifest()` 关掉它自带的那份，由本脚本提供
/// 唯一一份——所有目标（可执行体、cdylib、测试）共享同一个资源对象，既不重复也不遗漏。
///
/// 注意：`embed-resource` 自己的 `compile()` 只有在**没有** bin 目标时才退回全目标
/// 链接，本 crate 有 `src/main.rs`，所以那条路走不通。
///
/// 无条件编译，由 `main` 用 `target_is_windows()` 决定是否调用（原因见文件头：
/// 这里的 `cfg` 只描述宿主，而「要不要嵌 Windows 资源」取决于目标）。
#[allow(dead_code)]
fn embed_app_manifest() {
    let out_dir =
        std::path::PathBuf::from(std::env::var("OUT_DIR").expect("cargo 必须提供 OUT_DIR"));
    let manifest_file = out_dir.join("copper-core-app-manifest.xml");
    let resource_file = out_dir.join("copper-core-app-manifest.rc");
    if let Err(error) = std::fs::write(&manifest_file, APP_MANIFEST) {
        panic!("写入应用清单失败: {error}");
    }
    // 资源 ID 1 / 类型 24（RT_MANIFEST）。
    let content = format!(
        "#pragma code_page(65001)\n1 24 \"{}\"\n",
        manifest_file.display().to_string().replace('\\', "\\\\")
    );
    if let Err(error) = std::fs::write(&resource_file, content) {
        panic!("写入资源脚本失败: {error}");
    }

    // 自己驱动资源编译，拿到确定的 .lib 路径后再自己发链接参数。
    //
    // 刻意用 `compile_for` 而不是 `compile`：后者会自己再发一条
    // `cargo:rustc-link-arg-bins`，与下面这条全局指令叠加后，同一个可执行体里会
    // 出现两份同名 `RT_MANIFEST`，`cvtres` 直接报 `CVT1100: 资源重复`。
    let object = out_dir.join("copper-core-app-manifest.lib");
    let rc = embed_resource::compile_for(&resource_file, std::iter::empty::<&str>(), embed_resource::NONE);
    if let Err(error) = rc.manifest_required() {
        // 失败必须显式爆出来：悄悄跳过只会退化成加载期 0xc0000139，
        // 而那个现象正是本函数要消除的、最难定位的失败模式。
        panic!("编译应用清单资源失败（需要 Windows SDK 的 rc.exe）: {error:?}");
    }
    // 全局指令：覆盖可执行体、cdylib、示例、测试与基准，主程序那份已由
    // `WindowsAttributes::new_without_app_manifest()` 让出，因此不会重复。
    println!("cargo:rustc-link-arg={}", object.display());
}

/// 定位（或就地构建）hook DLL，并把绝对路径交给编译期。
///
/// 内核启动游戏前要把这个 DLL 写进实例目录，所以字节必须**编进二进制**：
/// 运行时去 target 目录找产物，在发布安装包里不存在。
///
/// 三级查找：
/// 1. `COPPER_HOOK_DLL_DIR` 显式覆盖（CI / 特殊布局）；
/// 2. 本次 profile 对应的 workspace 产物（`CopperCore/target/<triple>/<profile>/`）——
///    `cargo build -p copper-core-hook` 已经产出过就直接用；
/// 3. 都没有就**自己编一份**到 `native/hook/target-embed/<triple>/`。
///
/// # 产物新鲜度
///
/// 光「文件存在」不够：改完 `native/hook/src/**` 后那份产物就旧了，而
/// `include_bytes!` 编进去的仍是旧字节 —— 表现为「改了注入侧代码，实机行为一点没变」，
/// 是最难自查的一类假象。因此这里额外比一次时间戳：产物比任何 hook 源文件旧就重编，
/// 并对 `native/hook` 声明 `rerun-if-changed`，保证改源码后本脚本一定重跑。
///
/// 第 3 步必须用**独立的 target 目录**：父 cargo 正持有 workspace target 的
/// 文件锁，嵌套构建指向同一目录会死锁。多编一次 `serde` 的代价，换来
/// `cargo check` / `cargo test` 在任何机器上开箱可用 —— 否则每个新克隆都得
/// 先手工编 DLL。
///
/// DLL 最终仍拿不到时构建失败：没有 DLL = 没有隔离、没有加载器注入。
/// 「构建过了但用户发现资源装不起来」比构建失败难查得多。
fn export_hook_dll_path() {
    if !target_is_windows() {
        return;
    }
    let manifest_dir = std::path::PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").expect("cargo 必须提供 CARGO_MANIFEST_DIR"),
    );
    let hook_dir = manifest_dir.join("..").join("native").join("hook");
    // 改了 hook 源码必须让本脚本重跑，否则内嵌的仍是上一版 DLL。
    println!("cargo:rerun-if-changed={}", hook_dir.join("src").display());
    println!("cargo:rerun-if-changed={}", hook_dir.join("Cargo.toml").display());
    let triple = std::env::var("TARGET").unwrap_or_else(|_| "unknown-target".to_string());
    // 跟随本次构建的 profile，而不是写死 release：`cargo check` / `cargo test` 走 debug。
    let profile = std::env::var("PROFILE").unwrap_or_else(|_| "debug".to_string());
    const DLL_NAME: &str = "copper_core_hook.dll";

    let workspace_dll = manifest_dir
        .join("..")
        .join("target")
        .join(&triple)
        .join(&profile)
        .join(DLL_NAME);

    let dll = match std::env::var("COPPER_HOOK_DLL_DIR") {
        Ok(custom) => {
            let candidate = std::path::PathBuf::from(custom).join(DLL_NAME);
            if is_fresh(&candidate, &hook_dir) {
                candidate
            } else {
                build_hook_dll(&hook_dir, &profile, &triple)
            }
        }
        Err(_) => {
            if is_fresh(&workspace_dll, &hook_dir) {
                workspace_dll
            } else {
                build_hook_dll(&hook_dir, &profile, &triple)
            }
        }
    };

    println!("cargo:rustc-env=COPPER_HOOK_DLL={}", dll.display());
    println!("cargo:rerun-if-changed={}", dll.display());
}

/// DLL 产物是否比 `hook_dir` 下的所有源码都新。
///
/// 缺产物（`None`）一律判为不新鲜。比较的是修改时间：Rust 侧的增量构建保证
/// 「产物 mtime 晚于源文件」即等价于「产物由这批源码产出」，这与 cargo 自己的
/// 判定口径一致，不需要再引一套指纹机制。
fn is_fresh(dll: &std::path::Path, hook_dir: &std::path::Path) -> bool {
    let Ok(dll_time) = std::fs::metadata(dll).and_then(|m| m.modified()) else {
        return false;
    };
    let mut newest = dll_time;
    let mut stack = vec![hook_dir.join("src")];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Ok(time) = entry.metadata().and_then(|m| m.modified()) else {
                continue;
            };
            if time > newest {
                newest = time;
            }
        }
    }
    if let Ok(time) = std::fs::metadata(hook_dir.join("Cargo.toml")).and_then(|m| m.modified()) {
        if time > newest {
            newest = time;
        }
    }
    dll_time >= newest
}

/// 在独立 target 目录里编出 hook DLL，返回产物路径。
fn build_hook_dll(
    hook_dir: &std::path::Path,
    profile: &str,
    triple: &str,
) -> std::path::PathBuf {
    let target_dir = hook_dir.join("target-embed").join(triple);
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let mut command = std::process::Command::new(cargo);
    command
        .current_dir(hook_dir)
        .arg("build")
        .arg("-p")
        .arg("copper-core-hook")
        .env("CARGO_TARGET_DIR", &target_dir);
    if profile == "release" {
        command.arg("--release");
    }
    match command.status() {
        Ok(status) if status.success() => {}
        Ok(status) => panic!(
            "构建 hook DLL 失败（退出码 {status}）。请手动执行：\
             cargo build -p copper-core-hook{}",
            if profile == "release" { " --release" } else { "" }
        ),
        Err(error) => panic!(
            "无法启动 cargo 构建 hook DLL：{error}。\
             请手动执行 cargo build -p copper-core-hook，\
             或用 COPPER_HOOK_DLL_DIR 指向已构建好的产物。"
        ),
    }
    // 带 --target 时产物在 <target>/<triple>/<profile>/；这里没传 --target，
    // 因此落在 <target>/<profile>/。两处都查一遍，避免 cargo 版本差异导致找不到。
    for candidate in [
        target_dir.join(profile).join("copper_core_hook.dll"),
        target_dir.join(triple).join(profile).join("copper_core_hook.dll"),
    ] {
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!(
        "hook DLL 构建成功但产物不在预期位置（已查 {} 与 {}）",
        target_dir.join(profile).display(),
        target_dir.join(triple).join(profile).display()
    );
}

// BLoader is a pinned, independent workspace. Always let its own incremental
// build determine freshness; never embed an unverified prebuilt DLL.
fn export_bloader_dll_path() {
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("x86_64") {
        return;
    }
    let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let source = root.join("..").join("native").join("bloader");
    let manifest = source.join("Cargo.toml");
    assert!(
        manifest.is_file(),
        "pinned BLoader source is missing; run `git submodule update --init --recursive -- native/bloader` from the repository root"
    );
    let patch = root.join("..").join("native").join("bloader-copper.patch");
    println!("cargo:rerun-if-changed={}", patch.display());
    assert!(patch.is_file(), "managed BLoader patch missing: {}", patch.display());
    let git_apply = |options: &[&str]| {
        std::process::Command::new("git").current_dir(&source).arg("apply")
            .args(options).arg(&patch).status().expect("start git apply for BLoader")
    };
    if !git_apply(&["--reverse", "--check"]).success() {
        assert!(git_apply(&["--check"]).success(), "BLoader patch does not match pinned source");
        assert!(git_apply(&[]).success(), "apply managed BLoader patch failed");
    }
    for name in ["src", "resources", "vendor", "Cargo.toml", "Cargo.lock", "build.rs"] {
        println!("cargo:rerun-if-changed={}", source.join(name).display());
    }
    let target_dir = root.join("..").join("target").join("bloader-embed");
    let target = std::env::var("TARGET").unwrap();
    let profile = std::env::var("PROFILE").unwrap();
    let mut cargo = std::process::Command::new(std::env::var_os("CARGO").unwrap());
    cargo.current_dir(&source).args(["build", "--locked", "--manifest-path"])
        .arg(&manifest).args(["--target", &target])
        .env("CARGO_TARGET_DIR", &target_dir);
    if profile == "release" { cargo.arg("--release"); }
    let status = cargo.status().expect("start pinned BLoader build");
    assert!(status.success(), "pinned BLoader build failed: {status}");
    let dll = target_dir.join(target).join(if profile == "release" { "release" } else { "debug" }).join("BLoader.dll");
    assert!(dll.is_file(), "BLoader artifact missing: {}", dll.display());
    println!("cargo:rustc-env=COPPER_BLOADER_DLL={}", dll.display());
    println!("cargo:rerun-if-changed={}", dll.display());
}

fn main() {
    // 只在目标平台是 Windows 时嵌清单：构建脚本跑在宿主上，用 `cfg(windows)` 会在
    // 「Windows 宿主 + 安卓目标」时错误地嵌进一份 COFF 资源库（见文件头说明）。
    if target_is_windows() {
        embed_app_manifest();
        export_hook_dll_path();
        export_bloader_dll_path();
    }
    // `new_without_app_manifest()` 对所有平台都给：它关掉的是 `tauri-build` 自己那份
    // `RT_MANIFEST`。本 crate 的 Windows 资源由上面的 `embed_app_manifest()` 独占提供，
    // 所以这条不会造成重复；而在移动端它同时避免 tauri-build 往链接参数里塞资源。
    use tauri_build::{Attributes, WindowsAttributes};
    let attributes =
        Attributes::new().windows_attributes(WindowsAttributes::new_without_app_manifest());
    if let Err(error) = tauri_build::try_build(attributes) {
        panic!("tauri-build 失败: {error:#}");
    }
}
