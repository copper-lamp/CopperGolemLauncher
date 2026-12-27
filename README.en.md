<div align="center">

  <img src="https://pic1.imgdb.cn/i/034UdJzMuWwoLY5CW8v4qx.png">

  <h1>CopperGolem</h1>
  <p><strong>Download the game. Manage your account. Install content. All in one place.</strong></p>
  <p>A modern, modular launcher for Minecraft Bedrock — bringing versions, accounts, and game content together in one clean, fast entry point.</p>

  <p>
    <img src="https://img.shields.io/badge/release-0.1.4--pre-4c8bf5?style=flat-square" alt="release v0.1.4 pre-release">
    <img src="https://img.shields.io/badge/Minecraft%20Bedrock-Windows%20x64-62b47a?style=flat-square" alt="Windows x64 Minecraft Bedrock">
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0-blue?style=flat-square" alt="GPL-3.0 License"></a>
  </p>

  <p>
    <a href="README.md">中文</a>
    ·
    <a href="#quick-start">Quick Start</a>
    ·
    <a href="https://github.com/copper-lamp/CopperGolemLauncher/releases">Releases</a>
    ·
    <a href="CHANGELOG.md">Changelog</a>
    ·
    <a href="EULA.en.md">User Agreement</a>
    ·
    <a href="https://github.com/copper-lamp/CopperGolemLauncher/issues">Issues</a>
    ·
    <a href=".github/CONTRIBUTING.md">Contribute</a>
  </p>

</div>

> [!WARNING]
> CopperGolem is in early development; public releases are all pre-release test builds. Back up important worlds and data before use. Compatibility with older setups and instances is not guaranteed after Minecraft or launcher updates.

CopperGolem is a modern launcher built for Minecraft Bedrock. It unifies **version download, account sign-in, and game content** into one clean, fast entry point — so you spend less time getting ready and more time playing.

## Quick Start

> [!IMPORTANT]
> Always install from official sources, and start from a clean environment.

1. Download the latest installer from the [Releases](https://github.com/copper-lamp/CopperGolemLauncher/releases) page.
2. Install and launch CopperGolem.
3. Sign in with your Minecraft Bedrock account.
4. Download a game version and any content you want, press play, and enjoy.

## Why CopperGolem

- **Everything in one place** — manage game versions, accounts, and launching from a single entry; no more bouncing between tools.
- **A home for content** — maps, shaders, resources, and mods: browse, install, and play.
- **Light and fast** — quick to start, low overhead, keeping resources where they matter: your game.
- **Genuine experience** — native support for Minecraft Bedrock account sign-in.
- **Open and extendable** — a modular architecture you can grow with; install what you need, and let the community build together.
- **Human-centered** — details matter; the interface theme shifts naturally with your night or daylight.

## Made For

- **Players** — download the game, sign in, and start in one click while managing multiple versions and content with ease.
- **Creators** — share your work through a unified content center and reach a wider audience.
- **Developers** — extend the launcher through an open module system without touching the core.

## Version & Compatibility

CopperGolem follows semantic versioning. Current release status:

| Platform | Version | Status |
| --- | --- | --- |
| Windows x64 · Minecraft Bedrock | `0.1.4` | Pre-release (NSIS / MSI; multiple Xbox accounts, per-instance account selection, and V5 WASM extensions) |
| Android arm64 · Minecraft Bedrock | `0.1.4` | Pre-release (closed-beta APK attached to the release, debug-signed) |

> [!NOTE]
> Android is still being adapted; this release ships a closed-beta APK attached to the release. It is signed with a debug keystore committed in the repo so later builds can overwrite it, and the first install requires allowing installs from unknown sources. The CI APK job is enabled again (see the `release` workflow).


> [!NOTE]
> See the [changelog](CHANGELOG.md) for details. Releases are built and published automatically via the `release` workflow.

## FAQ

### What is CopperGolem?

CopperGolem is an extendable, modular launcher for Minecraft Bedrock Edition. It brings version download, account sign-in, and game content management together into one clean, efficient desktop entry point.

### Do I need a genuine account?

CopperGolem natively supports logging into your Minecraft Bedrock account for the full online and content experience.

### Can I install maps, shaders, resources, and mods?

Yes. CopperGolem ships with a built-in **content center** module for browsing, downloading, and installing game content; its modular architecture also lets you extend more content sources on demand.

### Will other platforms be supported?

Pre-release installers are currently available for Windows x64 and Android arm64. There is no published Linux installer yet.

### Where is the safest place to download?

Always get builds from this repository's [Releases](https://github.com/copper-lamp/CopperGolemLauncher/releases) or official announcement channels, and avoid unknown distribution sources.

## Status & Roadmap

- **Available now** — core kernel services and a modular desktop shell; game version download and install, isolated instances and launching (including the LeviLamina loader), genuine account sign-in, a content center (CurseForge / LIP / addons), a unified download center (including loader install jobs), self-update, and external-module import/install/uninstall with restart-based loading.
- **In progress** — Android support, continued isolation and compatibility hardening for addon modules (Agent / MCP), and ongoing hardening of the download and install pipelines.
- **Planned** — modpack export and import, more content sources and mirror policies, and a feasibility study for Linux.

> [!TIP]
> **Testing focus:** when reporting, include your OS version, launcher version, reproduction steps, and relevant logs — it greatly speeds up diagnosis.

## Known Limitations

- The project is in early development; the interface and capabilities are actively changing and do not represent the final form. Pre-release builds may introduce incompatible changes.
- The desktop build supports Windows x64 Bedrock only; Android is still being adapted and ships only a closed-beta APK (debug-signed, requires allowing unknown sources, game launch path still has unverified branches); Linux has CI build artifacts but its launch path is not adapted yet; no macOS builds.
- External modules support local `.cglm` import and approved-source installation, followed by a restart. Install trusted code only. The independent Pack Workshop is not bundled; its publishing/scanning pipeline and tool licensing are not claimed complete by this launcher release.
- End-to-end install verification with real Windows Store accounts is limited, so diagnosing abnormal account states still relies on user logs.
- Compatibility may need to be re-verified after Minecraft or system updates.

To report a reproducible issue, please [create an Issue](https://github.com/copper-lamp/CopperGolemLauncher/issues).

## Contributing

We warmly welcome the community to help shape CopperGolem. For build and development environment instructions, see [CONTRIBUTING](.github/CONTRIBUTING.md), which covers branches, Pull Requests, and commit conventions.

Please read and follow the [Code of Conduct](.github/CODE_OF_CONDUCT.md). By participating, you agree to its terms. Report security issues privately via [SECURITY](.github/SECURITY.md) — please **do not** create a public Issue for security vulnerabilities.

## Code of Conduct

CopperGolem adopts the Contributor Covenant Code of Conduct. Please read [CODE_OF_CONDUCT.md](.github/CODE_OF_CONDUCT.md) before participating in Issues, Pull Requests, or discussions.

## Acknowledgements

Thanks to the Minecraft Bedrock player community and open-source ecosystem, as well as the open-source projects we draw inspiration from (such as LeviLauncher) and their communities — their engineering experience has been a great help to CopperGolem.

## License

Copyright (C) 2026 [copper-lamp](https://github.com/copper-lamp)

CopperGolem is distributed under the [GNU GPL v3.0](LICENSE). Derivative versions must remain GPL-3.0 and provide corresponding source code; third-party components retain their own licenses.
