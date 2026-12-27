# JettyTerm container builds

The root `docker-compose.yml` provides two reproducible build services.

```bash
docker compose build
docker compose run --rm jettyterm-linux
docker compose run --rm jettyterm-linux-arm64
docker compose run --rm jettyterm-windows
docker compose run --rm jettyterm-windows-arm64
```

Both services use `linux/amd64`, so the Linux service produces x86_64 Linux
artifacts even on an Apple Silicon host. Outputs are written to
`target/container-linux/bin` and `target/container-windows/bin`.
ARM64 Linux outputs are written to `target/container-linux-arm64/bin`.
ARM64 Windows outputs are written to `target/container-windows-arm64/bin`.

The services build the JettyTerm desktop program, comparison app and engines,
editor engine, VNC engine and RDP engine where the target toolchain supports
them. The Windows service cross-builds the non-GUI targets with MinGW. The
Windows desktop GUI still requires Microsoft's native `fxc.exe` graphics tool
and a Windows build environment, so that target is attempted and reported as
skipped when `fxc.exe` is unavailable.
