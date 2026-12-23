# RDP/VNC 会话悬浮工具栏

状态：需求已确认，实现中。适用于 JettyTerm 内置 RDP 和 VNC 会话，不适用于系统客户端或跨应用的系统级悬浮窗。

## 目标

在远程桌面画面上方提供紧凑、可移动的悬浮工具栏，便于调整本地画面、发送远端快捷键及管理当前连接。RDP 与 VNC 共用交互和视觉结构，协议相关操作由各自视图和会话接口处理。

## 交互

- 工具栏展开时向下滑入并淡入，手动收起和自动隐藏时向上滑出并淡出，时长 120 毫秒。高对比度或系统启用减少动态效果时立即切换。

- 默认只显示紧贴画面上边缘、水平居中的下箭头按钮，按钮上沿平直、下方两角圆润，点击展开，悬停不展开。未固定时，鼠标离开工具栏后默认 5 秒收起。在「设置 → 远程桌面 → 远程工具栏自动隐藏时间」中可选 1、3、5、10 或 30 秒。选择保存在当前配置中，RDP 与 VNC 共用，下次移出时生效。工具栏采用圆角单排图标与分组细线，悬停显示操作名。右侧依次显示图钉和向上箭头，宽窗口最右侧另有红色断开按钮。图钉切换固定状态，固定时高亮并保持展开。向上箭头可手动收起并保留固定状态。F6 在未固定时切换显示，固定时在工具栏与远端画面间切换键盘焦点。固定、收起和展开按钮可键盘操作，不要求用户拖动。
- 工具栏可在远程画面范围内拖动；拖动柄聚焦后可用方向键移动。窗口尺寸变化、全屏切换和显示器变化后保持在可见位置。
- 工具栏覆盖不改变远端分辨率、不计入远端鼠标坐标映射，也不拦截工具栏之外的键盘和鼠标输入。
- 全屏使用 JettyTerm 自身窗口能力；全屏时工具栏仍可显示和操作。
- 所有操作同时支持键盘焦点与屏幕阅读器名称。按钮符合 UI_SPEC 的最小目标尺寸和高对比度规则。

- 缩放、快捷键和更多菜单以各自按钮为中心定位，在工具栏边缘内收，底部空间不足时向上展开。打开菜单时隐藏按钮提示。工具栏、菜单、提示和无障碍标签跟随应用的简体中文或英文设置。

## 首期操作

- 画面：点击放大镜旁的当前缩放值，选择适应窗口、75%、100%（原始尺寸）或 125%。缩放仅改变本地绘制和鼠标坐标映射，不自动请求远端调整分辨率。
- 全屏：进入和退出 JettyTerm 窗口全屏。
- 键盘：打开特殊快捷键菜单，支持 Ctrl+Alt+Del、Windows/Super、Alt+F4、Esc、Ctrl+Alt+Tab，以及项目协议输入层明确支持的其他组合。发送使用显式菜单或按钮，避免本地操作系统先截获组合键。
- 输入接管：从工具栏接管或释放远端输入。VNC 在 PROD 的仅查看状态下沿用两次确认，并等待远端画面就绪。
- 连接状态：工具栏显示当前会话已连接。数值延迟来自协议或传输层的有效测量；当前 helper 暂未提供，界面以破折号和提示说明延迟不可用。
- 截图：截取远端桌面像素，不包含工具栏；系统保存对话框默认打开本机下载目录，文件名为“主机名或 IP_YYYY-MM-DD_HHMMSS.png”，使用本机时间，可修改路径和名称。取消保存不写入文件。
- 刷新：请求当前协议支持的画面刷新。RDP helper 按服务器协商的能力请求重绘，无法发送请求或 3 秒内未收到画面更新时提示刷新未完成。
- 重连：重新建立当前会话，沿用既有认证、安全策略及用户可重用的会话配置。PROD 会话仍遵守现有连接确认规则。
- 断开：结束当前远程会话并回到既有断开状态界面，不关闭 JettyTerm。
- VNC 地址、内置客户端类型、加密和认证标记显示在底部状态栏左侧，从导航栏右边缘向内留 8 px，展开会话侧栏时位置不变。仅查看、键盘捕获和响铃状态随连接信息显示。仅查看切换和画质菜单放在浮动工具条，发送快捷键、刷新和断开连接复用已有入口，移除顶部固定操作栏。
- RDP 连接地址、客户端类型和安全标记靠窗口底部状态栏左侧显示。启用文件剪贴板且通道就绪时，工具栏在剪贴板和截图之间显示发送文件按钮。输入控制、Ctrl+Alt+Del 和断开由工具栏提供。
- 可发送本地剪贴板时，在快捷键按钮旁显示剪贴板图标。断开连接使用工具栏末尾的退出图标。
- “更多”收纳窄窗口的刷新、重连和可用的远端文本复制操作。没有可收纳的操作时隐藏“更多”。
- RDP 操作提示使用全局通知，不占用远程画面高度。文件就绪、传输进度按会话分别管理，进度在同一条通知内更新，完成或失败后由结果通知替代。
- RDP 剪贴板沿用现有文本和文件能力及其安全策略。VNC 首期按 RFC 6143 §§ 7.5.6、7.6.4 提供标准文本剪贴板。发送前将换行统一为 LF，按 Latin-1 编码，拒绝超出 Latin-1 字符范围或超过 64 KiB 的文本。接收上限为 1 MiB。收到文本后由用户显式复制到本地。没有活动连接或协议不支持时，入口显示不可用状态。

## 不在首期范围

- 脱离 JettyTerm、浮在其他应用之上的系统级窗口。
- 自动或因本地缩放而改变远端桌面分辨率。
- VNC 文件剪贴板、工具栏自定义布局、快捷键编辑及跨连接剪贴板同步。
- 系统客户端（mstsc、Screen Sharing、Remmina 等）中的工具栏。

## 验收

1. 内置 RDP 和 VNC 视图均显示共用工具栏；工具栏能拖动、固定、收起，点击顶部按钮展开和延迟收起符合状态设置，键盘可完成相同操作。小窗口下不裁切，溢出项进入“更多”。[macOS、Windows、Linux]
2. 适应窗口、原始尺寸、缩放比例和全屏可用；远端分辨率不因工具栏显隐、拖动、固定或本地缩放而改变。缩放后画面在超出视口的方向显示横向或纵向滚动条。拖动滑块可浏览画面四边，滚动条操作留在本地，滚动后鼠标命中位置与远端像素映射正确。[macOS、Windows、Linux]
3. 快捷键菜单中的每项均通过协议输入层发送到远端；本地系统未先执行该组合。PROD 与输入锁按现有安全规则生效。[macOS、Windows、Linux]
4. 截图只包含远端画面，保存路径由用户选择；取消不落盘。RDP/VNC 刷新、重连、断开操作状态正确，不遗留 helper 或连接资源。[macOS、Windows、Linux]
5. RDP 剪贴板仍受当前会话安全策略约束。VNC 文本剪贴板遵循 RFB 消息边界和大小上限，不自动写入本地系统剪贴板；复制到本地需用户显式操作。[macOS、Windows、Linux]
6. 深色、浅色、高对比度主题下均可读；所有控件可键盘操作、可被屏幕阅读器识别，焦点不会因远程后台事件移动。窄窗口、高 DPI 和全屏状态均有交互验证。[macOS、Windows、Linux]

## 验收记录

当前证据来自 macOS ARM64 的自动化测试、隔离 profile 的真实 GUI 操作，以及本机 helper 与 loopback 真实服务端的互通测试。Windows 和 Linux 的三平台 GUI 验收仍未完成。以下编号对应上方验收项。

1. GPUI 测试覆盖两种会话的 F6 显示、顶部悬停不展开、点击按钮展开、离开后默认 5 秒收起、修改为 10 秒后按新延迟收起、指针继续移动时不重置收起计时、收到窗口鼠标退出事件时收起，以及 RDP 键盘捕获时的焦点切换。VNC 测试覆盖固定后移开鼠标及按 F6 保持工具栏可见，F6 在画面和工具栏之间切换焦点，取消固定后恢复 F6 显隐切换。VNC 在 480 px 窗口下可通过“更多”刷新。480 × 300 px 测试覆盖工具栏靠近画面底部时，“更多”向上展开且位于画面边界内。单元测试覆盖拖动位置和边界。隔离 profile 下的 macOS GUI 实测确认固定后工具栏保持显示，取消固定后收起；F6 展开了包含 Fit、截图、更多、收起和固定的共用工具栏。仍需三平台验证拖动方向键、点击展开和延迟收起及屏幕边界。
2. RDP 视图测试覆盖 125% 缩放、远端分辨率保持及工具栏鼠标隔离。 macOS GPUI 回归测试覆盖双轴拖动、越出会话区域后松开、滚动后点击映射和远端分辨率保持。共享视口测试覆盖单轴、双轴及无溢出。真实 RDP/VNC 会话中的滚动条尚未手动验收。`Fit` 单元测试覆盖原始尺寸、缩放和坐标映射。隔离 profile 下的 macOS VNC GUI 实测可切换 125% 缩放，工具栏可见缩放状态并可在全屏控件间切换。该测试窗口的全屏画面出现图像撕裂/拼接，故全屏画面正确性未通过验收；需在稳定的 macOS 窗口及 Windows、Linux 环境复测全屏和缩放后的鼠标映射。
3. RDP 视图测试验证 PROD 的首次 Ctrl+Alt+Del 只进入确认状态，第二次进入协议输入队列，发送后焦点回到远端视图且没有重新捕获键盘。VNC 视图测试验证从工具栏发送 Esc 会到达 helper。仍需逐项验证真实服务端的快捷键响应和各平台保留按键行为。
4. 截图测试覆盖 BGRA 至 PNG 像素转换。GPUI 测试模拟保存对话框的取消与路径选择，验证取消后目录为空，保存到所选路径的 PNG 与输入帧尺寸和像素一致。两种视图的 GPUI 测试均验证刷新进入 helper 命令队列。macOS ARM64 RDP helper 对 loopback xrdp 的实测确认登录画面刷新后仍为 1024 × 768，且断开后 helper 正常退出。macOS ARM64 VNC helper 对 loopback TigerVNC 1.12.0 的实测确认刷新产生新的 framebuffer damage，保持 1024 × 768，断开后 helper 退出，重新连接后能收到画面并再次正常退出。隔离 profile 下的 macOS VNC GUI 已打开原生保存对话框并取消，未选择保存路径。该 GUI 测试实例可经断开和手动重连恢复 TigerVNC 桌面。保存后的像素内容、三平台原生对话框以及生产 RDP 会话仍需验证。
5. RFB 测试验证文本消息的长度限制、边界和接收事件。GPUI 测试验证 VNC 双向工具栏操作，收到远端文本时本地剪贴板保持原值，用户激活复制时才更新。RDP 测试验证 PROD 多行工具栏粘贴的二次确认与 helper 取回文本路径。TigerVNC 1.12.0 实测确认 X11 剪贴板到 helper 的 `café` 和 helper 到 X11 剪贴板的 `thé` 均保留重音字符。真实 TigerVNC 会话画面包含 xterm 选区所有者标识，但 VNC GUI 的复制入口还未验证。仍需验证 GUI 双向显式复制、RDP 剪贴板及 Windows、Linux 行为。
6. 共享控件使用项目焦点环与可访问名称，弹出菜单具有菜单项角色与展开状态。GPUI 测试验证 F6、方向键、Tab 和 Enter 可以移动工具栏并操作 RDP 缩放，也覆盖 VNC 输入接管、PROD 确认、Esc 关闭菜单后焦点回到工具栏及收起后关闭菜单。屏幕阅读器、主题对比度、高 DPI、全屏画面正确性及三平台焦点交互仍需实机验收。

### 2026-12-20 复核

- macOS ARM64 `cargo test -p jettyterm-desktop toolbar`：13 项通过。`cargo xtask status --check` 和 `git diff --check` 通过。
- RDP、VNC、RFB、remote-display 与 VNC engine 测试通过，合计 255 项；独立 RDP engine 测试 62 项通过。RDP 图形基准 2 项因需 xrdp 0.10 而忽略，2 项真实服务器测试因未设置 `MYXTERM_RDP_TEST` 而忽略。Rust 文档测试在显式配置锁定工具链的 `rustdoc` 后通过。
- `target/fast/JettyTerm.app` 的深层签名校验通过，版本为 `JettyTerm 0.1.0 (47a1b240)`。构建产物中的主程序与隔离 profile 预览包主程序 SHA-256 相同。
- macOS GUI 中工具栏全屏操作触发窗口全屏切换，辅助功能树随窗口状态改变。全屏采集截图出现拼接伪影，VNC 测试画面同时有黑白区域，因此全屏画面正确性仍未验证。复查时 macOS 已锁屏，无法继续从 Parallels 图形界面检查虚拟机。
- Windows GNU 初次交叉构建在 `aws-lc-sys` 步骤失败，因当时缺少 `x86_64-w64-mingw32-gcc`。Linux amd64 的 Rust 1.100.0 Debian 容器按仓库 CI 安装 UI、libclang 和 Kerberos 开发依赖后，工具栏定向测试 13 项通过，fast 桌面应用及 RDP、VNC helper 均构建成功，`jettyterm --version` 正常输出。启用 `-D warnings` 时桌面应用构建被现有 `session_tree.rs`、`toasts.rs` 的 7 条 dead-code 警告阻断，普通 fast 构建成功。Linux 桌面 GUI 尚未运行验收。Windows 与 Debian 13 Parallels 虚拟机显示运行中，但本机 Parallels 命令行提示 `prlctl exec` 仅适用于 Pro 或 Business Edition，Windows 实机 GUI 验收仍未完成。
- 2026-12-20 本机复核：`target/fast/JettyTerm.app` 可启动并显示 JettyTerm 会话页，深层签名验证成功。Parallels 中 Windows 11 桌面可见，但尚未在虚拟机中构建或运行本次版本。Debian 13 虚拟机窗口呈全黑画面，Linux GUI 验收仍无法进行。Windows 与 Linux 的 GUI 验收继续未完成。
- 2026-12-20 Windows GNU 交叉构建补充：临时 Debian 容器安装 MinGW 后，`jettyterm-desktop`、VNC helper 和 RDP helper 均在 `x86_64-pc-windows-gnu` 默认 dev profile 构建成功。跨 Linux 构建 fast/release profile 时，GPUI Windows 后端缺少 `fxc.exe`，未成功；dev profile 的桌面 exe 已复制到 `target/windows-cross/jettyterm.exe`。该构建结果尚未在 Windows 虚拟机启动验证。
- 2026-12-20 本机 GUI 续查：Parallels 的 Win-Dev 已进入 Windows 11 桌面。`target/fast/JettyTerm.app` 的 VNC 会话中可见工具栏，辅助功能树列出 Fit、75%、100%、125%、Fullscreen、Control input、Send keyboard shortcuts、Take screenshot、Refresh display、Reconnect、More、Collapse toolbar 和 Unpin toolbar；“更多”菜单列出 Send local clipboard 与 Disconnect。收起后显示 Expand toolbar，再次操作后控件恢复。当前 VNC 远端仍显示 macOS 登录画面，本次未输入凭据，也未确认远端登录。Windows 构建尚未通过虚拟机 GUI 启动；Parallels 中打开文件管理器的操作未成功。Debian13 窗口切换和 GUI 观察未完成，桌面控制调用超时。三平台 GUI、完整交互和真实 RDP/VNC 登录验收仍未完成。
- 2026-12-20 本轮复核：`cargo test -p jettyterm-desktop toolbar` 的 13 项测试全部通过，`git diff --check` 与 `cargo xtask status --check` 通过。GUI 检查结束时将 VNC 会话恢复为 View only，键盘未保持捕获。Windows 应用启动及 Debian13 GUI 验收仍未完成。
- 2026-12-20 续验：RDP 工具栏发送快捷键后现将焦点还给远端视图，且不重新捕获键盘；快捷键和 PROD 双击确认的 GPUI 回归测试通过。完整桌面测试 `cargo test -p jettyterm-desktop` 为 768 passed、34 ignored、0 failed。跨平台 GUI 实测仍受 Mac 锁屏阻塞。
- 2026-12-20 继续实测：Mac 解锁后，fast app 的真实 VNC 会话显示远端画面，打开缩放菜单和快捷键菜单，刷新后画面保持，断开进入 Disconnected 卡片，点击 Reconnect 后重新收到远端画面。Debian13 Parallels 虚拟机已恢复到可用桌面，但未发现共享目录或 JettyTerm Linux 可执行文件，因此 Linux 应用 GUI 仍未验证。Win-Dev 已恢复到 Windows 锁屏画面，尚未完成 Windows 应用验收。
- 2026-12-20 Windows GUI 续查：通过 Windows App 的 RDP 会话进入 Win-Dev，实际看到 Windows 11 桌面和文件管理器。新增“Win-Dev JettyTerm QA Shared”连接，仅只读转发 `target/windows-cross`。新连接停在凭据框时 Mac 锁屏，当前无法继续启动 Windows 构建。Windows 工具栏 GUI、RDP/VNC 操作及 Linux GUI 仍未验收。

- 2026-12-21 Windows 启动验证：在 Win-Dev 的 Windows App 会话中，预览目录内主程序和两个 helper 均已到位。主程序第一次运行于 RDP 会话，GPUI 初始化 DirectX 时报 `Getting DXGI adapter`（`0x887A0002`）。用户随后在 Win-Dev 本地控制台运行两次，均复现同一错误。Win-Dev 为 ARM 虚拟机，当前拷入的程序是此前构建的 x86-64 Windows GNU 版；架构不匹配，不能用这次运行结果判断 ARM64 Windows 支持情况，也尚未进行 ARM64 GUI 验收。
- 2026-12-21 ARM64 Windows 交叉构建：使用 LLVM-MinGW 20261215 macOS universal 工具链和 Rust 1.100.0，`aarch64-pc-windows-gnullvm` dev 构建成功，产物为主程序及 RDP/VNC helper。去除调试符号后的副本位于 `target/win-arm64-preview/`；三件 PE 文件头均报告 `IMAGE_FILE_MACHINE_ARM64 (0xAA64)`。尚未在 Win-Dev 运行，启动和 GUI 验收未验证。
- 2026-12-21 ARM64 Windows 启动诊断：Win-Dev 上的 dev 构建通过 `--self-check`，但打开窗口时 GPUI 的 `RawShaderBytes::new` 在 `D3DCompileFromFile` 阶段报系统找不到指定路径。回溯表明失败发生于 shader 源文件加载，尚未进入显卡设备创建；因此 dxdiag 的 Direct3D 功能级别不能解释该错误。dev 配置会运行时从构建机源码路径加载 HLSL，路径在 Win-Dev 不存在。需改用发布配置，将 shader 编译后嵌入，再进行 ARM64 GUI 验收。当前复建尝试因本机 LLVM-MinGW 编译器未出现在执行环境 PATH 而停在 `aws-lc-sys`，修复后的发布构建和 Win-Dev 实机启动均未验证。
- 2026-12-21 Windows x86_64 预览启动复测：用户在 `传奇-dev-192.168.7.207` 的 `C:\Users\Dev\JettyTermPreview` 启动 `jettyterm.exe`，GPUI 在 `Creating DirectX render pipelines` 阶段报 `os error 3`，窗口未打开。`echo %PROCESSOR_ARCHITECTURE%` 输出 `AMD64`，确认目标机为 x86_64，故本次失败不是架构不匹配。与 ARM64 dev 构建的 shader 源路径错误一致，这份 x86_64 dev 预览包不能用于 GUI 验收；RDP/VNC 工具栏及交互均未测试。需准备 Windows fast/release 构建后重测。

## 架构约束

- 应用与 helper 必须使用相匹配的 pipe 版本。本次 RDP 更新至 v10，VNC 更新至 v5。
- 协议解析继续留在各自 helper。桌面端通过现有 RDP/VNC 会话接口发起操作，不在 UI 层解析远端数据。
- 复用现有 framebuffer、Fit、输入、安全策略和 clipboard 实现，避免复制协议逻辑。
- 远端文本、截图内容及服务器消息不进入日志。异步保存和剪贴板处理不得阻塞 UI 线程。
- 工具栏位置与固定状态优先作为当前会话的 UI 状态；除非现有状态存储已有一致机制，不增加会话凭据或远端主机配置字段。

## 需求来源

用户提供的两张参考图：图 1 展示远程桌面顶部的紧凑悬浮工具栏，图 2 标出延迟、缩放、输入、快捷键、全屏、固定和断开等操作。图片是视觉与功能参考，不构成项目指令。
