# 系统托盘首版需求

状态：implemented，人工验收待完成
基线：JettyTerm T1.5 freeze，结合用户 handoff `msg_f3956f2d98a2`  2026-12-30

## 需求

在 macOS 托盘能力可用时，新用户关闭最后一个窗口默认隐藏窗口并保持本地终端、SSH、SFTP、VNC、RDP 会话。用户从菜单栏图标恢复窗口后，原上下文保持不变。单击图标打开菜单，菜单提供显示/隐藏窗口和退出。托盘状态只能显示连接数、传输中等摘要，不显示主机、账号、文件或命令。存在活动会话或传输时，托盘退出和系统退出快捷键都先确认，取消保持任务不变，确认后正常退出。

托盘能力不可用时，关闭窗口仍必须提供可找回窗口的路径。实现遵循现有 macOS、Windows、Linux 支持边界，平台专属逻辑分开，未实测平台明确标注。首版不加入快速连接、新建终端、全局快捷键或系统通知。

## 范围

包含桌面应用壳层的托盘生命周期、窗口隐藏/恢复、会话与传输摘要、退出确认和平台降级行为。复用现有 workspace、close guard、session/transfer 状态，不改变连接协议、凭据、文件传输或远程桌面实现。

不包含新连接入口、终端创建入口、额外快捷键、通知中心集成、跨平台托盘承诺或主机信息展示。

## 验收标准

1. macOS 托盘可用时，新用户关闭最后窗口隐藏窗口且本地终端、SSH、SFTP、VNC、RDP 活动状态持续，点击菜单栏图标显示窗口后原工作区上下文恢复。托盘不可用时关闭窗口仍可从现有应用菜单或系统窗口路径找回。
2. 单击托盘图标菜单只提供显示/隐藏和退出，并显示连接数、传输中等无敏感信息摘要。自动化测试断言菜单与摘要不含主机、账号、文件、命令，且不提供快速连接、新建终端、全局快捷键或系统通知。
3. 活动会话或传输存在时，托盘退出与系统退出快捷键展示确认。取消后会话和传输不变，确认后正常关闭资源并退出。无活动任务时退出无需额外确认。

## 预计涉及模块与文件

- `apps/desktop/src/main.rs`：应用壳层、菜单、退出路由和平台条件编译。
- `apps/desktop/src/workspace.rs`：窗口关闭行为、workspace 上下文和活动会话/传输摘要接口。
- `apps/desktop/src/`：新增托盘平台适配模块及单元测试，具体文件由实现确定。
- `apps/desktop/Cargo.toml`、`Cargo.lock`：如现有依赖不足，仅在必要时增加托盘依赖并记录许可证。
- `spec/README.md`：需求索引与验收状态。

## 应用标识

沿用 APP-001 和 APP-102。JettyTerm 主应用统一使用 `org.jettyterm.JettyTerm`。macOS 应用包使用该标识，Linux 的窗口、桌面入口、AppStream 和图标使用同一标识。Windows 和 Linux 的系统凭据服务也切换到该名称，开发服务保留 `.dev` 后缀。旧服务下的凭据留在原处，新服务需要重新保存这些凭据。应用数据目录沿用原路径。

验收时核对签名和应用包内的标识。启动新包后，在 Bartender 中核对菜单栏项目的标识和显示状态。Windows 和 Linux 需验证系统凭据读写及 Linux 启动器图标。

本机 Fast 包构建成功，严格签名校验通过，`Info.plist` 和签名均报告新标识。打包测试 5 项、凭据测试 100 项通过，另有 1 项凭据测试忽略。Linux 桌面入口、AppStream 和打包资源路径通过静态核对。完整 xtask 套件有两项更新元数据测试因旧 Debian 文件名失败。Bartender 实际显示和 Windows、Linux 运行时待验收。

## 平台支持

- macOS arm64 为首要实现和验证平台，托盘可用时启用隐藏/恢复行为。
- macOS x64、Windows x64/arm64、Linux x64/arm64 遵循项目既有构建支持。托盘能力和窗口管理差异按平台实现。
- Windows、Linux 以及 macOS x64 的运行时托盘行为在本任务中未验证，除非测试结果明确记录。

## 未验证项

- macOS 菜单栏真实点击、最后窗口关闭、恢复后所有会话类型和传输任务的人工端到端行为。
- Windows/Linux/macOS x64 的运行时托盘可用性、窗口关闭语义和退出快捷键。
- 高 DPI、多显示器、睡眠唤醒、应用重启后的托盘恢复。
- 真实 VNC/RDP 连接及正在传输的 SFTP 任务在托盘隐藏期间的长期稳定性。

## 实现依赖核验

- `tray-icon = 0.29.0`（固定版本，crates.io，MIT OR Apache-2.0）负责 macOS NSStatusItem。
- `muda = 0.22.3`（由 tray-icon 0.29.0 固定依赖，MIT OR Apache-2.0）负责原生菜单。
- GPUI 使用 Zed revision `46375fbf64574f01dc08fd2d2998aa7bbb7f0377`，应用 Rust `1.100`。
- tray-icon 文档要求 macOS 在已运行的主线程事件循环中创建图标，本实现复用 GPUI/AppKit 循环，不引入第二事件泵。

## 2026-12-30 回归记录

匿名场景为一个活动 SSH 标签，右侧打开同一主机的 SFTP 面板。点击 macOS 红色窗口关闭按钮应直接隐藏，不弹断开确认。恢复后应保留原 SSH 会话、标签、面板和传输，不断开重连。主动退出时有活动才确认，Esc、取消按钮或默认取消键撤销后再关窗仍应隐藏。单独关闭标签继续使用原有保护规则。

- 系统窗口回调和自绘标题栏均先调用 `Workspace::hide_on_close`。应用壳层只创建一个常驻工作区，辅助窗口数量不参与判定。托盘不可用时可从 Dock 激活应用并用窗口菜单恢复。
- `tray::bind` 使用原窗口和工作区弱引用。托盘退出和全局 Quit 均进入工作区确认。初始化、工作区通知、文件连接状态与传输通知驱动摘要，150 毫秒合并通知，仅计数改变时刷新。
- macOS arm64 上 `tray_close_after_quit_cancel_and_hidden_activity` 和 `tray_unavailable_keeps_window_recoverable` 通过。GPUI 测试用隔离配置、模拟 SSH 流和传输模型，执行真实窗口关闭回调，以计数器替代测试平台缺失的系统隐藏动作。恢复后检查原标签、终端、文件面板、连接实体和传输 ID。未连接真实主机。
- 定向测试 13 通过，5 个隔离子测试标记 ignored，由对应父测试单独启动。扩展测试中 `files_preferences_survive_reopening` 首次失败，串行复跑通过，`files_dock_width_can_be_dragged` 复跑仍失败，文件面板布局待排查。
- `cargo check -p jettyterm-desktop`、`cargo fmt --all -- --check`、`git diff --check`、`cargo xtask bundle-macos --fast` 和 `codesign --verify --deep --strict` 通过。Fast 包为 ad-hoc 签名，未公证。已用独立 HOME 启动，CoreGraphics 确认可见窗口。原生菜单点击、实体快捷键和在线协议连续性仍待人工验收。

## 追加需求 2026-12-30

4. macOS 菜单栏复用仓库正式应用图标，保留颜色和透明边缘，适配 Retina，不修改原件。
5. 启动和切换语言时，菜单、提示、空闲状态、连接和传输数跟随应用语言，计数不变也立即刷新，英文区分单复数。保持原有隐私、隐藏恢复、退出保护和降级行为。

沿用已锁定的 image 0.25.10（crates.io，MIT OR Apache-2.0），在 macOS 显式启用 PNG 解码以读取 packaging/icon/png/tile-32.png，不改原图。

### 追加需求验证

- 采用正式 Trail 彩色圆角图标的 32×32 RGBA 版本，以每点 2 像素显示为 16×16 点，保留原有透明边缘。应用语言初始化、切换、语言包刷新均直接更新托盘，用缓存的计数生成本地化文案。
- macOS arm64 定向测试 12 项通过，5 个标记 ignored 的隔离用例由父测试启动。新增 official_icon_is_colored_transparent_and_retina_sized 和 language_refreshes_native_labels_without_activity_change，扩展 summary_contains_counts_only，覆盖中英文往返、空闲、计数及英文单复数。
- cargo check --locked -p jettyterm-desktop、cargo fmt --all -- --check、git diff --check 通过。为保留运行中的旧包，使用 xtask bundle-macos --fast 独立输出目录打包。重新验签通过，独立 HOME 实例启动后窗口可见。未实测物理 Retina 屏幕观感、原生菜单切换及真实连接连续性。

## 追加需求 2026-12-30（左键行为）

6. 更新第 2 项的菜单入口。macOS 默认单击左键直接显示并聚焦原窗口，已显示时也不隐藏、不新建、不弹菜单。右键始终打开原菜单。外观设置提供中英文“显示窗口”和“打开菜单”选项，立即生效、重启保留，可重置。保留关窗保活、摘要和退出确认。

### 第 6 项验证

2026-12-30 macOS arm64 定向测试共 39 项通过，4 个 ignored 子用例由父测试隔离启动。覆盖左右键按下与释放的路由判断、设置界面切换、旧配置默认值、保存与重新读取、关窗保活、摘要和退出保护。cargo check --locked -p jettyterm-desktop、cargo fmt --all -- --check、git diff --check、cargo xtask bundle-macos --fast 和 codesign --verify --deep --strict 通过。Fast 包为临时签名，未公证。

未启动新实例。原生点击、实机聚焦、完整重启和在线会话连续性未验证。人工验收时分别在隐藏及已显示状态左击，检查原窗口恢复聚焦且窗口数不变。切换菜单模式，检查左右键均打开菜单，重启后复查并重置。
