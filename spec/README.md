# 需求索引

本目录记录当前开发需求和验收进度。只读历史基线仍保留在 `docs/`，以 `docs/REQUIREMENTS.md`、`docs/features.toml` 和 `docs/bugs.toml` 为准。

| 需求 | 状态 | 文档 | 验收 |
|---|---|---|---|
| 系统托盘首版 | implemented | [TRAY-V1.md](TRAY-V1.md) | macOS arm64 自动化覆盖 1–5，真实连接及系统交互待验收 |
| 托盘左键行为 | implemented | [TRAY-V1.md](TRAY-V1.md) | 第 6 项自动化通过，原生点击待验收 |
| JettyTerm 应用标识 | implemented | [TRAY-V1.md](TRAY-V1.md#应用标识) | Bartender 和跨平台安装待验收 |
| 主机首页分组图标 | implemented | [HOST-TAG-ICON.md](HOST-TAG-ICON.md) | 涵盖默认和标签分组，视觉待验收 |
| 通栏标签栏与 macOS 标题栏应用名称 | implemented | [WINDOW-TITLE-BRAND.md](WINDOW-TITLE-BRAND.md) | macOS arm64 定向测试 27 项通过，原生视觉待验收 |
| 凭据卡片与编辑 | implemented | [CREDENTIALS-CARDS.md](CREDENTIALS-CARDS.md) | macOS arm64 凭据界面测试 10 项通过，覆盖卡片网格、弹窗宽度和背景滚动位置，原生视觉待验收 |
| 工作区通栏状态栏 | implemented | [WORKSPACE-STATUS-BAR.md](WORKSPACE-STATUS-BAR.md) | macOS arm64 定向测试 27 项通过，原生视觉待验收 |
| 标签页右键菜单、批量关闭及「关于」标签中英适配 | implemented | [TAB-MENU-LOCALE.md](TAB-MENU-LOCALE.md) | macOS arm64 菜单和语言切换测试通过，原生视觉待验收 |
| 主机树导航入口 | implemented | [HOST-TREE-NAVIGATION.md](HOST-TREE-NAVIGATION.md) | macOS arm64 导航测试 2 项通过，原生视觉待验收 |
| SSH 登录浮层中英适配 | implemented | [SSH-AUTH-LOCALE.md](SSH-AUTH-LOCALE.md) | macOS arm64 自动化 92 项通过，真实登录及原生视觉待验收 |
| RDP、VNC 证书提示中英适配 | implemented | [RDP-CERT-LOCALE.md](RDP-CERT-LOCALE.md) | macOS arm64 自动化 104 项通过，原生视觉及实机待验收 |
| macOS 内置 RDP 旧系统兼容 | implemented | [RDP-LEGACY-MACOS.md](RDP-LEGACY-MACOS.md) | macOS arm64 Fast 实机出画面，本机凭据传输通过，真实账号登录待验收 |

新增或变更需求先更新本索引和对应文档。实现完成后记录实际测试、适用平台和未验证项。
