# JettyTerm 容器编译

根目录的 `docker-compose.yml` 提供四个编译服务。每个服务对应一个目标平台。

## 编译命令

下面的命令会在需要时先构建镜像，然后启动容器执行编译。可以直接单独执行。

建议一次只执行一条命令。四个服务同时运行会同时占用大量 CPU、内存和磁盘空间。

```bash
docker compose run --rm --build jettyterm-linux
docker compose run --rm --build jettyterm-linux-arm64
docker compose run --rm --build jettyterm-windows
docker compose run --rm --build jettyterm-windows-arm64
```

也可以先统一构建镜像，再执行编译。

```bash
docker compose build
docker compose run --rm jettyterm-linux
docker compose run --rm jettyterm-linux-arm64
docker compose run --rm jettyterm-windows
docker compose run --rm jettyterm-windows-arm64
```

## 目标和产物

| 服务 | 目标平台 | 产物目录 |
| --- | --- | --- |
| `jettyterm-linux` | Linux x86_64 | `target/container-linux/bin` |
| `jettyterm-linux-arm64` | Linux ARM64 | `target/container-linux-arm64/bin` |
| `jettyterm-windows` | Windows x86_64 | `target/container-windows/bin` |
| `jettyterm-windows-arm64` | Windows ARM64 | `target/container-windows-arm64/bin` |

Linux 服务使用 `linux/amd64` 和 `linux/arm64` 镜像。即使在 Apple Silicon 主机上，`jettyterm-linux` 也会生成 Linux x86_64 产物。

Windows 服务使用 Linux 交叉编译工具链。可以编译比较引擎、VNC 引擎等支持交叉编译的程序。Windows ARM64 使用 LLVM-MinGW 和 `aarch64-pc-windows-gnullvm` 目标。

Windows 桌面 GUI、比较 GUI 和编辑器 GUI 依赖 Windows SDK、微软 `fxc.exe` 以及 GPUI 的 Windows 图形工具链。Linux 容器无法提供这些工具，因此对应 GUI 目标会被明确提示并跳过。完整 Windows GUI 编译需要在 Windows 构建环境中执行。
