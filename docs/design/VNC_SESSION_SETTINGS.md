# SESS-111 · VNC 会话设置

适用于新建和编辑 VNC 会话。参照 SSH 和 RDP 表单，主机与端口并排，SSH 隧道和打开方式使用同一输入列。SSH 隧道选项显示「不使用（直连）」或已保存的 SSH 会话名。

- 打开方式采用无搜索下拉框，可选跟随全局设置、JettyTerm 标签页或系统应用。支持鼠标、方向键、回车和 Esc。保留保存的客户端偏好。
- 保留通过已有 SSH 会话建立隧道的选项，并明确说明隧道会使用系统查看器。连接密码在连接时输入，配置页不保存密码。
- 内置 VNC 连接后的工具栏提供画质下拉框，包含自动调节、流畅优先和高清优先。紧凑工具栏用省略号按钮打开画质菜单，最窄布局从「更多」菜单进入。档位即时生效，并在当前标签重连后保留。
- 目前三档均保留协商的像素格式和无损画面。自动调节以约 60 FPS 为节奏上限，并依据帧响应时间补足间隔；流畅优先以约 30 FPS 为上限并优先 Hextile；高清优先不增加帧间等待并优先 ZRLE。服务器响应时间超过目标帧间隔时不再额外等待。
- TLS 使用独立的安全行。只有能在内置标签页打开时才提供「要求 TLS」。PROD、已知记录、证书以及读取失败时的现有保护规则不变。危险操作的警告保持可见。忘记 TLS 记录仍需对同一目标两次确认，PROD 不提供此操作。
- 简体中文和美式英语覆盖可见字段、客户端状态、TLS 提示与确认、处理结果和校验错误。校验失败时聚焦对应控件。

## 验收

- 在 480×300 和 1280×800 窗口切换两种语言，检查对齐、下拉框、滚动及草稿保留。
- 检查直连、SSH 隧道、系统客户端以及内置客户端的 TLS 条件显示。切换客户端或隧道后保留已有 TLS 偏好。
- 检查键盘和鼠标操作、校验提示和配置保存。真实 VNC 主机及各平台系统查看器另做人工验收。

## 验证记录（2026-12-18）

macOS arm64 的 GPUI 测试覆盖两种窗口尺寸与语言、表单对齐和草稿保留、客户端选择、隧道提示及端口错误定位。TLS 回归测试覆盖记录锁定、原有选项保留、取消忘记确认，以及更换目标后清除确认。桌面测试 723 项通过、33 项跳过。未对真实 VNC 主机或系统查看器进行人工连接验收。

## 验证记录（2026-12-19）

GPUI 交互测试通过鼠标按下和释放选择画质，确认菜单按下时保持打开，释放后更新界面并向 helper 发送所选档位。VNC 引擎测试覆盖三档编码优先级和帧率节奏；loopback RFB 集成测试逐档验证实时连接中发送的 `SetEncodings`。桌面测试 753 项通过、34 项跳过；RFB 测试 60 项通过；VNC 测试 60 项通过；VNC 引擎测试 56 项通过。`cargo xtask bundle-macos --fast` 成功，`codesign --verify --deep --strict` 通过。构建时 `rust-objcopy` 因工具链缺少 `libLLVM.dylib` 未剥离调试信息，不影响产物。未在真实远端主机上人工比较三档画面和操作延迟。

## 内置 VNC 的文本剪贴板

先点击远端画面开始控制。连接支持 Apple 剪贴板的 Mac 时，`⌘C` 将远端应用复制的文字取回本机，`⌘V` 将本机文字发到远端并粘贴。从 macOS 连接 TigerVNC 或 x11vnc 等服务器时，`⌘C` 和 `⌘V` 会同步文本，并向远端应用发送 `Ctrl+C` 和 `Ctrl+V`。协商 UTF-8 后，客户端会先响应服务器的剪贴板请求，再发送 `Ctrl+V`。使用 Latin-1 的会话仅支持该字符集内的文本。macOS 也可用 `⌘⇧V` 发送本地文本到远端剪贴板，`⌘⇧C` 把已收到的远端文本复制到本机。Linux 用 `Ctrl+Shift+V` 和 `Ctrl+Shift+C`。用远端应用自己的粘贴命令插入已发送的文本。浮动工具栏也提供这两个操作。

JettyTerm 会向服务器声明 RFB Extended Clipboard 支持，按对方公布的能力使用 UTF-8，保留标准 RFB Latin-1 文本兼容。发送上限为 64 KiB，接收上限为 1 MiB。远端剪贴板更新先留在当前 VNC 会话内，用户复制后才写入本机系统剪贴板。

Apple 内置「屏幕共享」公布相应能力时，JettyTerm 使用 Apple 的剪贴板消息发送 UTF-8 文本，并在用户按下复制快捷键或点击工具栏时主动读取远端文本。此路径最多解析 4 MiB 的压缩剪贴板和 4 MiB 的解压内容，仍只复制 1 MiB 以内的文本。

## 内置 VNC 的 SSH 文件面板

在已连接的内置 VNC 标签页点击顶部「文件」，默认通过 SSH 端口 22 直接连接当前 VNC 会话的同一主机。侧栏的「从凭据选择」打开可按名称搜索的悬浮下拉框，列出本地密码凭据，凭据须包含 SSH 用户名，并允许用于当前主机。SFTP 就绪后，已保存的 VNC 会话记录所选凭据的 ID，密码仍留在凭据库中。下次打开文件侧栏时优先尝试此凭据，要求用户在场的凭据需再次手动选择。没有已记住的凭据时，可尝试 VNC 登录成功时使用的用户名和密码。缺少凭据或登录失败时，可重新选择凭据，也可输入 SSH 用户名和密码并点击「连接」。

遇到未知的 SSH 主机密钥时，面板显示指纹，须由用户核对并批准后才继续。批准仅对当次 SSH 连接有效。已知主机的密钥发生变化时，直接拒绝连接。

SFTP 连接后，可在 VNC 侧栏浏览目录、上传和下载文件。SFTP 独立于下文用于文件拖放和剪贴板的配套助手。

「选择已保存的 SSH 会话」是备用入口。如果所选会话尚未打开，点击「打开 SSH 标签页」完成登录，再回到 VNC。使用此入口时需保持 SSH 标签页打开，侧栏会显示实际的 SSH 目标和环境。绑定只用于当前 VNC 标签页，可随时更换或解除。SSH 会话删除或连接配置改变后，需重新选择。

验收覆盖 Linux TigerVNC 1.12.0 与 macOS VNC helper 之间的中文、emoji 和多行文本双向传输，macOS GPUI 快捷键和 VNC 面板绑定，以及 OpenSSH SFTP 列表、上传、下载。Apple 剪贴板的 UTF-8 收发已通过回环测试。Apple 内置「屏幕共享」与 Linux 客户端的图形界面操作仍需实机复测。

## macOS 文件传输配套助手

本机和远端均需使用支持此功能的 macOS 版 JettyTerm。内置 VNC 负责画面和键盘，文件经 SSH 传输。助手在远端登录用户的图形会话中运行，SSH 使用同一个远端账户。SSH 账户需要已配置公钥认证，且本机已验证并信任该主机的 SSH 主机密钥。

1. 在远端 Mac 安装 `/Applications/JettyTerm.app`。登录桌面后，在该账户的终端运行以下命令并保持运行。

   ```sh
   /Applications/JettyTerm.app/Contents/MacOS/JettyTerm --vnc-file-helper listen
   ```

2. 在本机 JettyTerm 配置目录创建 `vnc-file-companions.json`。macOS 默认配置目录为 `~/Library/Application Support/JettyTerm`。用 VNC 会话中的主机和端口填写键，用同一台 Mac 的 SSH 目标填写值。SSH 目标也可使用 `~/.ssh/config` 中的别名。IPv6 的 VNC 键使用 `[地址]:端口`。例如：

   ```json
   {
     "mac.example.test:5900": "user@mac.example.test"
   }
   ```

3. 重新连接内置 VNC。确认远端处于可控制状态。拖入本机文件或用工具栏的「发送文件」选择文件，文件会进入远端「下载」目录。要选择粘贴位置，先在本机 Finder 复制文件，再在 VNC 中打开目标 Finder 目录，按 `⌃⌥V` 或 `⌘⌥V`。
4. 从远端复制时，在 VNC 中的 Finder 选中文件，按 `⌃⌥C` 或 `⌘⌥C`。全局提示确认接收后，在本机 Finder 按 `⌘V`。状态、进度和错误跟随界面语言。一次传输最多支持 200 个可读取、名称受支持的普通文件，合计不超过 2 GiB。文件夹和符号链接暂不支持。

配套助手只在当前账户的私有 Unix 套接字上监听。远端退出登录或终止助手后，需要重新运行命令。Finder 的重名确认仍由 Finder 处理，拖入到「下载」目录时会为重名文件添加编号。

### 文件互传验收

- 在两台 Mac 之间拖入多个文件，核对远端「下载」目录的文件名和内容。用相同名称重复发送，核对原文件和编号副本。
- 用带 Option 的文件快捷键在远端 Finder 复制并粘贴到本机，以及从本机 Finder 复制并粘贴到选定的远端目录。在远端备忘录按普通 `⌘C` 或 `⌘V`，确认由备忘录处理。切换应用语言后核对全局提示。
- 用大文件检查传输进度。断开 VNC 或停止助手，检查失败提示和已存在文件。粘贴传输中切换标签页，确认后台不会向已失去焦点的远端桌面发送粘贴键。

## Debian 13 XFCE/Thunar 文件复制

本机使用 macOS 版 JettyTerm，远端使用 Debian 13 的 XFCE X11 桌面和 Thunar。Linux 助手使用 Thunar 的文件剪贴板格式。文件通过原有 SSH 文件流传输，VNC 发送 Thunar 的复制和粘贴按键。文件快捷键和 SSH 文件面板可同时使用。

1. 在 Debian 安装依赖。Python 3 运行助手，PyGObject 和 GTK 3 绑定读写 X11 剪贴板，`xprop` 检查前台窗口。

   ```sh
   sudo apt install python3 python3-gi gir1.2-gtk-3.0 x11-utils
   ```

2. 将 Fast App 的 `Contents/Resources/jettyterm-vnc-file-helper` 复制到 Debian。可以用已有的「SSH 文件」面板上传到图形会话用户的家目录。由该用户在 XFCE 桌面终端执行以下命令，并保持终端运行。

   ```sh
   install -Dm755 ~/jettyterm-vnc-file-helper ~/.local/bin/jettyterm-vnc-file-helper
   ~/.local/bin/jettyterm-vnc-file-helper listen
   ```

3. 在 Mac 的 `~/Library/Application Support/JettyTerm/vnc-file-companions.json` 中添加这台 VNC 主机的映射。保留已有条目。`ssh` 可填 `用户名@主机` 或本机 `~/.ssh/config` 中的别名。该 SSH 身份须与 Debian 图形会话用户一致，并已配置公钥认证及已验证的 SSH 主机密钥。

   ```json
   {
     "10.211.55.22:5900": { "ssh": "debian-vnc", "desktop": "linux" }
   }
   ```

4. 重连 VNC 并点击桌面开始控制。Mac 到 Debian 时，在本机 Finder 复制文件，在远端 Thunar 打开目标目录，按 `⌘⌥V`。Debian 到 Mac 时，在前台 Thunar 选中文件，按 `⌘⌥C`，收到文件复制提示后在本机 Finder 按 `⌘V`。也可以用 `⌃⌥C` 和 `⌃⌥V`。用中英文文件名和二进制内容分别核对两边结果。

单批最多 200 个普通文件，合计最多 2 GiB。Linux 助手监听当前账户私有 Unix 套接字。拖放和「发送文件」将文件保存到远端 `~/Downloads`。剪贴板粘贴的源文件暂存在远端 `~/.jettyterm-vnc/paste-*`，确认文件已粘贴且本次剪贴板内容不再使用后，可以清理这些临时目录。Wayland 和其他 Linux 文件管理器待验证。

Debian 13 arm64 容器使用 Thunar 4.20.2 和 Xvfb，在两个方向核对了带中文的文件名和二进制内容。测试环境使用 Debian trixie 仓库的 Python 3.13.5（PSF）、PyGObject 3.50.0（LGPL-2.1+）、GTK 3.24.49（LGPL-2.1+）和 x11-utils 7.7+7（xprop 为 X.Org 许可）。这些依赖由远端系统提供，Fast App 随附助手脚本。Mac Finder 与实际 Debian 虚拟机之间的 VNC 实机验收待完成。
