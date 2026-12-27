<div align="center">

  <img src="https://pic1.imgdb.cn/i/034UdJzMuWwoLY5CW8v4qx.png">

  <h1>Copper Golem Launcher</h1>
  <p><strong>下载游戏、管理账号、畅装内容,一次抵达。</strong></p>
  <p>为 Minecraft Bedrock 打造的现代化模块化启动器：把版本、账户与游戏内容，收进一个干净、迅捷的入口。</p>

  <p>
    <img src="https://img.shields.io/badge/release-0.1.4--pre-4c8bf5?style=flat-square" alt="release v0.1.4 pre-release">
    <img src="https://img.shields.io/badge/Minecraft%20Bedrock-Windows%20x64-62b47a?style=flat-square" alt="Windows x64 Minecraft Bedrock">
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0-blue?style=flat-square" alt="GPL-3.0 许可证"></a>
  </p>

  <p>
    <a href="README.en.md">English</a>
    ·
    <a href="#快速开始">快速开始</a>
    ·
    <a href="https://github.com/copper-lamp/CopperGolemLauncher/releases">发行版本</a>
    ·
    <a href="CHANGELOG.md">更新日志</a>
    ·
    <a href="EULA.md">用户协议</a>
    ·
    <a href="https://github.com/copper-lamp/CopperGolemLauncher/issues">问题反馈</a>
    ·
    <a href=".github/CONTRIBUTING.md">参与贡献</a>
    ·
    <a href="https://discord.gg/sr9nMpxx9">Discord 社区</a>
  </p>

</div>

> [!WARNING]
> 铜傀儡目前处于内测阶段，公开版本均为预发布（Pre-release）测试版本。使用前请备份重要的世界与存档；当 Minecraft 或启动器自身更新后，不保证旧配置与旧实例完全兼容。内测QQ群（1090069270）

Windows 开发自动化可用 `cglctl.exe schema --json` 发现本机命令。找不到命令时，检查安装目录或 Windows App Paths 中的 `cglctl.exe` 登记；工具不依赖 Node（开发模组部署除外）。

铜傀儡是一款面向 Minecraft Bedrock 的现代化启动器。它把**版本下载、账号登录与游戏内容**统一到一个干净、迅捷的入口——你花在「准备」上的时间更少，花在「游玩」上的时间更多。

## 快速开始

> [!IMPORTANT]
> 建议从光鲜的官方来源下载，并从干净的环境开始。

1. 从 [发行版本](https://github.com/copper-lamp/CopperGolemLauncher/releases) 下载最新安装包。
2. 安装并启动铜傀儡。
3. 登录你的 Minecraft Bedrock 正版账号。
4. 下载游戏版本与想要的内容，然后点击启动，开玩。

## 为什么选铜傀儡

- **一站管理** — 游戏版本、账号、启动，一个入口全搞定，不再来回倒腾。
- **内容中枢** — 地图、光影、资源、模组，逛逛就能装，装好即玩。
- **轻巧迅捷** — 启动快、占用低，把宝贵的资源留给游戏本身。
- **正版体验** — 原生支持 Minecraft Bedrock 正版账号登录。
- **开放可扩展** — 模块化架构，需要什么装上即用，社区可共建、可生长。
- **以人为本** — 细节打磨到位，界面主题随夜幕与日光自然切换。

## 为谁而生

- **玩家** — 下载游戏、登录账号、一键开玩，轻松管理多个版本与内容。
- **内容作者** — 在统一的内容中心分发作品，触达更广的玩家。
- **开发者** — 基于开放的模块体系扩展启动器，无需改动内核。

## 版本与兼容性

铜傀儡遵循语义化版本约定，当前发布状态如下。

| 平台 | 版本 | 状态 |
| --- | --- | --- |
| Windows x64 · Minecraft Bedrock（基岩版） | `0.1.4` | 预发布（NSIS / MSI；支持 Xbox 多账号、按实例选择账号和 V5 WASM 扩展） |
| Android arm64 · Minecraft Bedrock（基岩版） | `0.1.4` | 预发布（内测 APK；支持原生模组、游戏内模组面板与 Xbox 账户登录，debug 签名） |

> [!NOTE]
> Android 端仍在内测，本版提供内测 APK（挂在 Release 资产里），已支持原生模组加载、游戏内模组面板与 Xbox 账户登录。安装包使用仓库内固定的 debug keystore 签名，可覆盖安装；首次安装需要在系统里允许「安装未知来源应用」。CI 的 APK 打包已恢复，见 `release` 工作流。

> [!NOTE]
> 具体变更见 [更新日志](CHANGELOG.md)。发布自动打包生成，见仓库工作流的 `release` 说明。

## 常见问题

### 铜傀儡是什么？

铜傀儡是一款可扩展、模块化的 Minecraft Bedrock（基岩版）启动器。它把版本下载、正版账号登录与游戏内容管理整合到一个干净、高效的桌面入口中。

### 需要正版账号吗？

登录 Minecraft Bedrock 正版账号，以获得完整联机与内容体验。

### 可以安装地图、光影、资源、模组吗？

可以。铜傀儡内置**内容中心**模块，可浏览、下载并安装游戏内容；模块化架构也允许按需扩展更多内容来源。

### 会支持其他平台吗？

目前提供 Windows x64 和 Android arm64 预发布安装包；Linux 暂无发布安装包。

### 从哪里下载最安全？

始终从本仓库的 [发行版本](https://github.com/copper-lamp/CopperGolemLauncher/releases) 或公告渠道获取，避免使用不明来源的分发包。

## 开发状态与计划

- **已具备** — 铜内核能力服务与模块化桌面骨架；游戏版本下载与安装、实例隔离与启动（含 LeviLamina 加载器）、正版账户登录、内容中心（CurseForge / LIP / addon）、统一下载中心（含加载器安装任务）与更新系统；外部模块本地导入、安装/卸载与重启加载。
- **进行中** — 安卓端适配、附加模块（Agent / MCP）隔离与兼容性持续完善、下载与安装链路的持续打磨。
- **规划** — 整合包导出与导入、更多内容源与镜像策略、Linux 端的可行性评估。

> [!TIP]
> **测试重点：** 报告问题时，请附上操作系统版本、启动器版本、复现步骤与相关日志，能极大加快定位。

## 已知限制

- 项目处于早期阶段，界面与能力仍在积极开发，不代表最终形态；预发布版本之间可能存在不兼容变更。
- 桌面端仅支持 Windows x64 平台的基岩版；Android 端仍在适配，只有内测 APK（debug 签名、需允许安装未知来源应用，游戏启动链路仍有未验收分支）；Linux 有 CI 构建产物但启动链路尚未适配；macOS 暂无产物。
- 附加模块支持本地 `.cglm` 导入和已审批来源安装，安装后需重启；只安装可信代码。独立整合包工坊不内置于启动器，外部模块的发布/扫描及工具授权不在本版完整性承诺内。
- 真实 Windows Store 账户的端到端安装验收覆盖有限，异常账户状态的问题定位仍依赖用户日志。
- 不同的 Minecraft 或系统更新后，可能需要重新确认兼容性。

如需报告可复现问题，请[创建 Issue](https://github.com/copper-lamp/CopperGolemLauncher/issues)。

## 参与贡献

我们非常欢迎社区一同塑造铜傀儡。构建与开发环境说明见 [CONTRIBUTING](.github/CONTRIBUTING.md)，可了解分支、Pull Request 与提交规范。

请阅读并遵守 [行为准则](.github/CODE_OF_CONDUCT.md)。参与本项目即表示你同意其条款。安全问题请按 [SECURITY](.github/SECURITY.md) 私下报告，**不要**为安全漏洞创建公开 Issue。

## 行为准则

铜傀儡采用 Contributor Covenant 行为准则。请在参与 Issue、Pull Request 或讨论之前阅读 [CODE_OF_CONDUCT.md](.github/CODE_OF_CONDUCT.md)。

## 致谢

感谢 Minecraft Bedrock 玩家社区与开源生态，以及我们深入参考的开源项目（如 LeviLauncher）及其社区——它们的工程经验为铜傀儡的实现提供了宝贵帮助。

## 许可证

Copyright (C) 2026 [copper-lamp](https://github.com/copper-lamp)

铜傀儡采用 [GNU GPL v3.0](LICENSE) 发布。分发修改版本时必须继续使用 GPL-3.0，并提供对应源代码；第三方组件保留各自许可证。
