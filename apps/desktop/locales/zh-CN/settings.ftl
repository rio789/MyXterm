## Settings page

# Keep the %query%, %error%, %count%, %origin% and %reason% markers for runtime values.

settings-title = 设置
settings-description = 设置保存在此电脑上。
settings-search-placeholder = 搜索设置
settings-search-empty = 没有与“%query%”匹配的设置。
settings-language-change-error = 无法更改界面语言：%error%
settings-language-reload-error = 无法重新加载语言覆盖文件：%error%
settings-log-folder-placeholder = 日志文件夹的完整路径
settings-recent-count = 已保存 %count% 项
settings-environment-none = 暂无自定义标签
settings-environment-one = 1 个标签
settings-environment-count = %count% 个标签
settings-marker-reconnect = 对新会话生效
settings-marker-restart = 需要重启
settings-policy-lock = 由 %origin% 锁定：%reason%
settings-action-reset = 重置
settings-action-clear = 清除

settings-section-appearance = 外观
settings-section-terminal = 终端
settings-section-logging = 日志
settings-section-files = 文件
settings-section-hosts = 主机
settings-section-workspaces = 工作区
settings-section-remote-desktop = 远程桌面
settings-section-security = 安全
settings-section-updates = 更新

settings-language-english = English
settings-language-simplified-chinese = 简体中文

## 会话编辑器
session-title-new = 新建会话
session-title-edit = 编辑会话 · $name
session-type-ssh = SSH
session-type-ssh-description = SSH 终端与文件传输。
session-type-mosh = Mosh
session-type-mosh-description = 支持网络切换和休眠恢复的 SSH（两端都需要安装 mosh）。
session-type-telnet = Telnet
session-type-telnet-description = 用于旧式设备的明文终端连接，未加密。
session-type-serial = 串口
session-type-serial-description = 此电脑上的串口控制台（USB 或内置串口）。
session-type-rdp = RDP
session-type-rdp-description = 远程桌面（Windows、xrdp、GNOME），可在 JettyTerm 标签页或系统 RDP 客户端中打开，由下方“打开方式”设置。
session-type-vnc = VNC
session-type-vnc-description = 在系统 VNC 查看器中打开远程屏幕。
session-type-local = 本地
session-type-local-description = 此电脑上的 Shell。
session-key-binding-hint = 内置 SSH 引擎仅使用此凭据。「高级 SSH」中的私钥文件将被忽略。
session-tab-advanced = 高级 SSH
session-tab-network = 网络
session-tab-serial = 串口
session-label-remote-host = 远程主机
session-label-sign-in-with = 登录方式
session-label-username = 用户名
session-label-password = 密码
session-label-port = 端口
session-label-session-name = 会话名称
session-label-tags = 标签
session-label-private-key = 私钥
session-label-remote-command = 远程命令
session-label-keepalive = 保活间隔（秒）
session-hint-keepalive = 空闲时发送探测包
session-signin-ssh-keys = SSH 密钥 / 代理
session-signin-type-password = 输入密码
session-signin-none-type-it = 不使用凭据（连接时输入）
session-signin-add-credential-hint = 在 Shell > 凭据中添加命名登录信息。密钥保存在系统凭据库中。
session-tag-search = 搜索或创建标签
session-tag-select = 请选择标签（可选）
session-tag-create = 创建
session-tag-hint = 选择标签会替换当前标签。颜色可在设置中修改。
session-option-compression = 压缩
session-option-x11 = X11 转发
session-option-agent = SSH 代理转发
session-hint-agent = 连接期间，远程主机可以使用你的密钥
session-option-trusted-x11 = 信任 X11
session-hint-trusted-x11 = 远程 X 程序将可完全访问你的显示器，包括其他窗口、按键和屏幕内容
session-option-engine = 使用 JettyTerm 内置 SSH 引擎（替代系统 ssh）
session-engine-hint-builtin = 在标签页中登录，密码凭据与文件传输共用此连接。
session-engine-hint-windows = 关闭后将在终端中使用系统 ssh。Windows OpenSSH 无法共用连接，因此文件传输需要重新登录。
session-engine-hint-system = 关闭后使用系统 ssh，并按此会话的设置连接，密码需在终端中输入。
session-mosh-description = Mosh 先通过 ssh 登录（密钥、代理或在标签页中输入密码），再切换到 UDP 60000–61000。主机需要安装 mosh-server，暂不支持跳板机。
session-x11-hint = 默认的非信任模式会限制远程 X 程序可查看的内容，并需要 xauth；部分程序只能在信任模式下运行。此电脑还需安装本地 X 服务器，例如 macOS 上的 XQuartz，或 Windows 上的 VcXsrv、X410。
session-placeholder-host = 请输入 IP 地址或主机名
session-ssh-username-required = 请输入用户名
session-placeholder-username = 请输入用户名（可选）
session-placeholder-password = 请输入登录密码
session-placeholder-key-pass = 请输入私钥密码（未设置可留空）
session-placeholder-port = 22
session-placeholder-name = 请输入会话名称（可选）
session-placeholder-key = 请选择或拖入私钥文件，也可输入路径
session-placeholder-remote-command = 请输入远程命令或拖入 Shell 脚本
session-placeholder-keepalive = 留空关闭
session-required = 必填
session-close = 关闭
session-cancel = 取消
session-choose = 选择…
session-save = 保存
session-save-connect = 保存并连接
session-confirm-save = 确认保存
session-confirm-connect = 确认并连接
session-key-save = 保存
session-key-connect = 连接
session-key-next = 下一个
settings-choice-system = 系统默认
settings-choice-dark = 深色
settings-choice-light = 浅色
settings-choice-high-contrast = 高对比度
settings-choice-off = 关闭
settings-choice-on = 开启
settings-choice-right-click = 单击右键
settings-choice-middle-click = 单击中键
settings-choice-both = 两者皆可
settings-choice-left = 左侧
settings-choice-right = 右侧
settings-choice-built-in = 内置客户端
settings-choice-system-app = 系统应用
settings-choice-vnc-built-in = 内置标签页（实验性）
settings-choice-vnc-unavailable = 此版本未包含内置客户端
settings-choice-plain = 纯文本
settings-choice-raw = 原始数据
settings-choice-local-time = 本地时间
settings-choice-new-file = 新建文件
settings-choice-append = 追加
settings-choice-never = 从不
settings-install-installed = 安装版
settings-install-portable = 便携版
settings-install-read-only = 便携版（只读）
settings-portable-passwords = 密码仅保存在此电脑的系统钥匙串中，便携目录中不会保存密码。未来可通过加密保管库文件携带密码。
settings-updates-undecided = 尚未选择
settings-updates-launch-and-daily = 启动时及每天
settings-updates-daily = 每天
settings-updates-weekly = 每周
settings-updates-manual = 仅手动检查
settings-updates-open = 打开更新页面
updates-consent-message = 是否每天检查更新？JettyTerm 将从 github.com 获取一个小型签名文件。不含标识信息、版本号或系统详细信息。与任何下载一样，GitHub 会看到你的 IP 地址。
updates-consent-enable = 开启
updates-consent-keep-off = 保持关闭
updates-consent-details = 详情
updates-consent-dismiss = 暂不处理（以后会再询问一次）

settings-row-theme-label = 主题
settings-row-theme-help = 跟随系统，或始终使用深色、浅色或高对比度主题。

settings-row-language-label = 语言
settings-row-language-help = 选择界面语言，切换后立即生效。

settings-row-command-bar-pinned-label = 固定命令栏
settings-row-command-bar-pinned-help = 取消固定后不占用界面空间，点击标签栏中的 ☰ 可显示命令栏。

settings-row-command-bar-labels-label = 显示命令栏按钮文字
settings-row-command-bar-labels-help = 在图标旁显示文字，窗口较窄时自动隐藏。

settings-row-ui-font-label = 界面字体
settings-row-ui-font-help = 使用此电脑的系统字体。

settings-row-terminal-font-label = 终端字体
settings-row-terminal-font-help = 内置 JetBrains Mono 字体，禁用连字。使用 ⌘+ / ⌘− 缩放（Windows 和 Linux 上使用 Ctrl+Shift）。

settings-row-log-sessions-label = 记录会话日志
settings-row-log-sessions-help = 将每个新终端窗格接收的内容写入文件。可随时通过“窗格”菜单启动或停止日志记录。

settings-row-log-folder-label = 日志文件夹
settings-row-log-folder-help = 输入完整路径，或使用 ~/ 表示主目录。留空时使用 JettyTerm 数据文件夹。

settings-row-log-template-label = 日志文件名
settings-row-log-template-help = 可用变量：{"{folder} {session} {host} {user} {port} {date} {time} {year} {month} {day} {pid}"}。用 / 表示子文件夹。系统不支持的字符会替换为 _，文件名以 .log 或 .txt 结尾。可在各个已保存会话的“日志”标签页中覆盖此设置。

settings-row-log-format-label = 日志格式
settings-row-log-format-help = 纯文本保留显示的文字，去除颜色和控制码。原始数据保留收到的每个字节，可用 cat 回放。

settings-row-log-timestamps-label = 为每行添加时间戳
settings-row-log-timestamps-help = 使用含毫秒的 ISO 8601 格式，可选本地时间或 UTC。仅适用于纯文本日志。

settings-row-log-if-exists-label = 日志文件已存在时
settings-row-log-if-exists-help = 新建文件会在名称后加编号，例如 name-1.log。追加会继续写入你自己的日志文件，每次连接都添加一行开头信息，追加的日志不会按大小分割。

settings-row-log-header-label = 日志开头和结尾
settings-row-log-header-help = 新建或追加纯文本日志时，在开头写入会话、主机和开始时间，在结尾写入结束时间。默认启用，追加时始终启用。远程主机也可输出类似的行，因此日志只能用于记录，不能作为证据。

settings-row-log-rotate-label = 达到指定大小后新建文件
settings-row-log-rotate-help = 日志轮换会在超过指定大小后的第一个行尾分割文件，保持每行完整。

settings-row-log-lock-input-label = 日志写入失败时锁定输入
settings-row-log-lock-input-help = 磁盘已满或文件夹被删除等原因导致日志无法写入时，重试或停止日志记录后才能继续向会话发送输入。

settings-row-highlight-output-label = 高亮终端输出
settings-row-highlight-output-help = 用不同颜色标记错误、警告和状态变化（例如链路断开或恢复），并淡化时间戳。仅处理服务器未着色的文本，在全屏应用中关闭，且不影响复制的文本和日志。

settings-row-highlight-rich-label = 增强着色
settings-row-highlight-rich-help = 像 MobaXterm 一样为 IP 地址、MAC 地址、接口名称、网址以及 ok、running 等词着色。网络输出中的每一行可能显示多种颜色。

settings-row-copy-on-select-label = 选中即复制
settings-row-copy-on-select-help = 与 PuTTY 类似，用鼠标选中终端文本后松开按键，即可将文本复制到剪贴板并覆盖原内容。关闭后可用 ⌘C 复制（Windows 和 Linux 上使用 Ctrl+Shift+C）。

settings-row-mouse-paste-label = 用鼠标粘贴
settings-row-mouse-paste-help = 与 PuTTY 类似，单击鼠标右键或中键即可将剪贴板内容粘贴到终端，可分别启用。多行文本或包含隐藏字符的文本仍需按 Enter 确认。PROD 会话请用 ⌘V 粘贴（Windows 和 Linux 上使用 Ctrl+Shift+V）。

settings-row-option-as-meta-label = 将 Option 用作 Meta 键
settings-row-option-as-meta-help = Option 加按键会向远程程序发送 ESC 和该按键，例如 Option+B 发送 ESC b，在 shell 中向前移动一个单词。启用后会替代键盘布局生成的字符（如 ∫）。可仅启用一侧，保留另一侧用于输入 @ 或 € 等字符。默认关闭。

settings-row-option-as-meta-label-alt = 将 Alt 用作 Meta 键
settings-row-option-as-meta-help-alt = Alt 加按键会发送 ESC 和该按键，替代输入系统生成的字符。例如 Alt+B 发送 ESC b，在 shell 中向前移动一个单词。默认关闭。

settings-row-files-auto-open-label = 自动打开文件面板
settings-row-files-auto-open-help = SSH 服务器提供 SFTP 时，文件面板会自动连接并打开。

settings-row-environment-labels-label = 环境标签
settings-row-environment-labels-help = 管理会话标签，包括 PROD、DEV 和 TEST。生产标签会启用全部 PROD 防护。请在下方编辑。
tags-prod-help-title = 生产环境防护
tags-prod-help-paste = 粘贴多行内容或含隐藏字符的内容时需要确认，并禁用鼠标粘贴。
tags-prod-help-reconnect = 重连需要再次确认，“全部重连”会跳过生产会话。
tags-prod-help-files = 涉及生产会话的文件变更需要确认。
tags-prod-help-limits = 不会拦截手动输入的终端命令。关闭活动会话时会提示远端任务可能停止。

settings-row-recent-label = 最近访问的主机
settings-row-recent-help = 在“主机”顶部显示最近打开的会话。仅在此电脑上保存会话 ID。

settings-row-lock-arrangement-label = 锁定会话树
settings-row-lock-arrangement-help = 禁止在“会话”侧栏拖动、剪切粘贴、重命名和删除。适用于共享控制台。

settings-row-rdp-client-label = RDP 客户端
settings-row-rdp-client-help = 内置客户端在 JettyTerm 标签页中打开 RDP 会话，支持身份栏和窗格内登录，无需其他应用。系统应用使用此电脑上的 RDP 应用，例如 Windows App、远程桌面连接、Remmina 或 FreeRDP。所选客户端不可用时会切换并提示。会话自身的“打开方式”优先。使用 SSH 隧道的会话始终在系统应用中打开。内置客户端暂不支持驱动器重定向和音频。

settings-row-vnc-client-label = VNC 客户端
settings-row-vnc-client-help = 默认使用此电脑上的 VNC 应用，例如屏幕共享、TigerVNC 或 Remmina。安装 JettyTerm VNC 引擎后，可在带身份栏的 JettyTerm 标签页中打开。内置客户端暂不支持剪贴板、文件传输或 SSH 隧道。使用 SSH 隧道的会话始终在系统应用中打开，其他会话也可通过“打开方式”指定系统应用。

settings-row-rdp-clipboard-label = RDP 标签页剪贴板
settings-row-rdp-clipboard-help = 可在此电脑与远程会话之间复制和粘贴文本。只有你正在操作该标签页且远程会话请求文本时，才会发送本地文本。只有刚操作过标签页时，远程复制的文本才会进入本地剪贴板，否则会显示“复制远程文本”。PROD 主机仅在你执行粘贴时接收文本，多行文本需要再次粘贴确认。在 macOS 上，⌘C、⌘X 和 ⌘V 会转为 Ctrl 组合键。非 PROD 主机支持文件传输：远程复制文件后会显示“保存 N 个远程文件…”，选择目录后才下载，且不会覆盖文件。可通过“发送文件…”，将文件拖到远程桌面，或粘贴在 Finder 或文件资源管理器中复制的文件。离开该标签页时，本地文件会从远程剪贴板移除。暂不支持文件夹。

settings-row-restore-last-session-label = 启动时恢复上次会话
settings-row-restore-last-session-help = 重新打开上次的标签页，各标签页等待手动连接。打开的标签页（包括未保存的主机和文件夹）记录在 last-session.toml 中，关闭此设置会删除该文件。

settings-row-connect-restored-label = 自动连接恢复的标签页
settings-row-connect-restored-help = 自动连接恢复和批量打开的标签页，每次最多 4 个。PROD 会话、带启动命令的会话和未保存的主机仍需手动连接。

settings-row-open-many-cold-label = 打开文件夹和选中项时暂不连接
settings-row-open-many-cold-help = “全部打开”和“打开选中项”会添加标签页，各标签页等待手动连接。关闭后每次自动连接最多 4 个，PROD 会话始终等待手动连接。

settings-row-data-location-label = JettyTerm 数据存放位置
settings-row-data-location-help = 存放设置、已保存的会话、隧道、日志和已知主机记录。密码单独保存在系统钥匙串中。
settings-open-data-directory = 打开目录

settings-row-saved-passwords-label = 已保存的密码
settings-row-saved-passwords-help = 密码仅保存在此电脑的系统钥匙串中，JettyTerm 不会将密码写入自己的文件。

settings-row-updates-label = 检查更新
settings-row-updates-help = 默认关闭，由你决定是否启用。仅从 github.com 获取一个小型签名文件，不发送标识符。可在“更新”页面管理设置、预览版、跳过的版本及版本回退。

credentials-ssh-key = SSH 私钥
credentials-key-optional = 留空则在连接时输入
credentials-key-single = 请选择一个私钥文件。
credentials-key-invalid = 无法读取该密钥。请选择支持的 SSH 私钥文件，最大 64 KiB。
credentials-key-bad-fingerprint = 请输入 ssh-add -l 中完整的 SHA256 指纹。
credentials-key-missing-pass = 请先输入需要记住的私钥口令。
credentials-key-bad-pass = 私钥口令错误或私钥无效。
credentials-key-saved = 已保存 SSH 凭据“%label%”。
credentials-key-fingerprint = Agent 指纹
credentials-key-agent = 请启用密码管理器的 SSH Agent，并粘贴 ssh-add -l 中的 SHA256 指纹。仅保存引用。
credentials-key-drop = 拖入 SSH 私钥文件，或点击选择文件
credentials-key-locked = 已加密
credentials-key-open = 未加密
credentials-key-remember = 在系统机密存储中单独记住私钥口令

settings-row-toast-seconds-label = 消息自动关闭时间
settings-row-toast-seconds-help = 设置新消息在屏幕上停留多久。
settings-toast-timeout-manual = 手动关闭
settings-toast-timeout-seconds = %seconds% 秒
toast-level-info = 信息
toast-level-success = 成功
toast-level-warning = 警告
toast-level-error = 错误
toast-close = 关闭消息
settings-row-show-more-session-types-label = 显示更多会话类型
settings-row-show-more-session-types-help = 在新建会话中显示本地、Mosh、Telnet 和串口。隐藏后仍可使用已保存的会话。
session-label-key-pass = 私钥密码
session-store-key = 存入凭据库
session-key-pending = 请先将私钥存入凭据库，或清空私钥密码。
session-drop-one = 一次只能拖入一个文件。
session-bad-path = 请选择有效的私钥文件。
session-bad-script = 请拖入 UTF-8 Shell 脚本，文件和转换后的命令均不能超过 1024 字节。
session-key-required = 请选择加密的私钥文件并输入私钥密码。
session-store-failed = 无法保存私钥，请检查私钥、密码和凭据库。
session-login-search = 搜索凭据
session-login-empty = 未找到匹配的登录方式
session-login-default = 默认
session-login-saved = 已保存的凭据
session-login-missing = 此凭据已不存在，请选择其他登录方式。
session-login-rdp = 在 RDP 标签页中，验证服务器证书后，应用会在网络级别身份验证（NLA）时发送凭据中的密码。系统客户端会单独询问密码。
session-login-plain = 不会自动发送密码。只有在凭据中允许明文发送并列出目标主机时，标签页才会显示“发送已保存的密码”，每次点击仅发送一次。串口请填写 serial: 加端口名，例如 serial:ttyUSB0 或 serial:COM3。生产环境（PROD）禁止发送。
session-login-builtin = 内置 SSH 使用所选凭据中的用户名。仅在目标主机提示输入密码时自动发送一次。跳板机使用各自会话的凭据。未选择凭据时，可在登录时选择“记住此密码”。
session-login-openssh = 系统 OpenSSH 使用所选凭据中的用户名。使用 OpenSSH 8.4 或更高版本且主机密钥已记录在 known_hosts 中时，应用会在该主机的 SSH 密码提示出现时自动发送一次已保存的密码。你也可以在提示卡片中选择“记住此密码”。跳板机和键盘交互式认证仍在终端中询问，回答不会保存。
session-login-windows = Windows 系统 OpenSSH 使用所选凭据中的用户名。密码需要在终端中输入。如需使用已保存的密码，请在“高级 SSH”中启用内置 SSH 引擎。
session-login-windows-action = 在 Windows 上使用已保存的密码，请在“高级 SSH”中启用内置 SSH 引擎。
session-auth-password = 密码
session-password-connect-only = 请使用“保存并连接”一次性发送此密码。密码不会保存。
session-password-required = 请输入本次连接使用的密码。
session-auth-password-hint = 输入本次连接的密码
session-auth-key = 密钥
session-auth-key-hint = 使用私钥或 SSH 代理
session-auth-credential = 凭据库
session-auth-credential-hint = 使用已保存的密码或密钥
session-auth-choose-credential = 请选择凭据
session-authentication = 认证方式
