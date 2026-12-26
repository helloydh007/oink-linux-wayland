<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/banner-dark.png">
    <img alt="Oink — Oink Is Not only a KVM" src=".github/assets/banner-light.png" width="860">
  </picture>
</p>

# Oink for Linux / Wayland (unofficial port)

> **Modification notice:** This repository is an **unofficial, modified Linux/Wayland port** of [Oink](https://github.com/oinkvm/oink). It is **not** the original Oink, and it is **not affiliated with or endorsed by** the original project. The original copyright, attribution and license notices are retained. See [LICENSE](LICENSE) and [LICENSE-ADDITIONAL-TERMS.md](LICENSE-ADDITIONAL-TERMS.md).
>
> **Development disclosure:** This port was built with **ZCode** (AI coding agent) using the **DeepSeek V4.1-Flash** model, with hands-on verification on the systems listed below. It is an AI-assisted modification; review the code before relying on it in production.

**English** | [简体中文](#简体中文)

---

## English

### What this is

Oink is a peer-to-peer software KVM: one set of keyboard, mouse, clipboard and (on the original platforms) audio can be shared between computers. The upstream project targets macOS and Windows. This repository is a **Linux/Wayland port** that keeps the peer-to-peer protocol, pairing, layout and routing model, and adds native Linux backends.

### Supported features on Linux

| Area | Linux implementation | Status |
| --- | --- | --- |
| Input capture | `evdev` on `/dev/input/event*`, `EVIOCGRAB`, hotplug rescans, keyboard/media keys, relative mice, basic touchpad | ✅ Tested |
| Input injection | `uinput` virtual keyboard and absolute pointer; compositor-native **libei/EIS** absolute pointer via `xdg-desktop-portal` RemoteDesktop | ✅ Tested |
| Multi-monitor pointer | EIS `ei_pointer_absolute` in compositor **global logical coordinates**; COSMIC advertises per-output regions (e.g. `0,0 1920×1080` + `1920,0 2560×1440`) | ✅ Tested on KDE and COSMIC |
| Display enumeration | KDE `kscreen-doctor -j`, COSMIC `cosmic-randr list --kdl`, wlroots `wlr-randr --json`; 2 s polling; manual **Refresh layout** button | ✅ Tested |
| Clipboard | Wayland `wlr-data-control` via `wl-clipboard-rs`: text, HTML, RTF, PNG, `text/uri-list` | ✅ Tested |
| File clipboard | Remote files are downloaded to `~/.cache/oink/clipboard-files/` and published as **local** `text/uri-list` paths; copied PNG files are also offered as `image/png`; selections up to the **direct paste limit** (default 200 MB, Settings → Clipboard, 50 MB–8 GB) arrive automatically, larger ones wait for **Receive files** in the tray; hard cap 8 GiB (verified with a 556 MiB archive); the cache keeps the newest 4 selections within ~2 GiB / 32 folders | ✅ Tested both directions |
| Pairing | Six-digit code flow, stale-revision refresh/retry after cancel or reconnect, live pairing events | ✅ Implemented |
| System tray | StatusNotifierItem via libayatana-appindicator; menu **Show Oink / Quit Oink** (plus **Receive files / Ignore this selection** while a held file selection is waiting); desktop notification when a selection is held or ready; closing the window keeps sharing in the tray | ✅ Tested KDE and COSMIC |
| Group / layout / routing | Upstream peer-to-peer group logic reused; live layout and device-card events fixed for the Linux shell | ✅ Tested |
| Packaging | Single-binary AppImage (UI + `--backend` service) | ✅ Tested |

**Not available on Linux yet**

- Native cross-device **drag and drop**: Wayland does not let a normal client observe another app's drag session or inject one into another app. Use **Ctrl+C / Ctrl+V** instead; files and images are transferred by the clipboard. A clipboard-assisted compromise (copy on the source, then drag with the button held across the screen edge to drop on the other machine) is under consideration; it would still rely on the clipboard transfer described above.
- Audio sharing (`oink-audio` still has only macOS/Windows capture).
- XDG autostart, native application menus, update channel, full touchpad gestures, global cursor hiding/warping.

### Tested systems

| System | Desktop | Display layout | What was tested |
| --- | --- | --- | --- |
| Debian GNU/Linux 13 (trixie), x86_64 | KDE Plasma 6, Wayland | 2160×1440 single output | UI, backend, KDE display backend, clipboard, EIS pointer, tray, AppImage |
| Pop!_OS 24.04 LTS, x86_64 | COSMIC Epoch 1, Wayland | `HDMI-A-3` 1920×1080 + `HDMI-A-4` 2560×1440 | UI, backend, COSMIC display backend, clipboard, **multi-monitor EIS pointer**, tray, AppImage, file/PNG transfer |

Two nodes were paired on the same LAN. The following paths were exercised end to end: keyboard/mouse sharing, multi-monitor pointer movement (COSMIC), layout propagation, device-card updates, text clipboard, file clipboard (`text/uri-list` localized on the receiver), and PNG image clipboard.

Not tested: GNOME, ARM64, mixed-DPI multi-monitor, X11 sessions, audio, native drag and drop.

### Install (AppImage)

Download the latest AppImage from [Releases](https://github.com/helloydh007/oink-linux-wayland/releases).

System dependencies (not bundled):

```bash
# Debian / Ubuntu
sudo apt install libwebkit2gtk-4.1-0 libayatana-appindicator3-1
# KDE Plasma also needs kscreen (kscreen-doctor); COSMIC ships cosmic-randr
```

Input permissions (one-time): Oink reads `/dev/input` and injects through `/dev/uinput`.

```bash
sudo packaging/linux/install-input-permissions.sh
```

This installs `/etc/udev/rules.d/71-oink-input.rules` (systemd-logind `uaccess`). The UI can also install it through a `pkexec` prompt.

Remote-control consent: when the backend starts, approve the **Remote Desktop / remote control** portal dialog. Approval enables libei/EIS multi-monitor pointer control. Denial keeps the `uinput` fallback, which COSMIC maps to a single output. On desktops that offer “remember”, check it to avoid a prompt on every launch.

Run:

```bash
chmod +x oink-linux-wayland-*.AppImage
./oink-linux-wayland-*.AppImage
# Without FUSE:
./oink-linux-wayland-*.AppImage --appimage-extract-and-run
```

### Build

The build is reproducible in Docker (see [LINUX.md](LINUX.md) for details):

```bash
build-support/docker/run-builder.sh
docker exec oink-builder bash -c 'cd /src && npm ci --engine-strict=false && npm run -w apps/oink build'
docker exec oink-builder bash -c 'cd /src && cargo build --release -p oink-ui --features custom-protocol'
docker exec oink-builder bash -c 'cd /src && packaging/linux/build-appimage.sh /cargo-target/release/oink /src/dist/Oink_0.3.7_amd64.AppImage'
```

### Development tools

- **ZCode** — the AI coding agent used to explore, modify, build, deploy and test this port.
- **DeepSeek V4.1-Flash** — the model used by ZCode for code generation and analysis.
- Upstream Oink — the original application and architecture: <https://github.com/oinkvm/oink>.

### License and attribution

This modified work is distributed under **GPL-3.0-only** with the upstream [additional terms](LICENSE-ADDITIONAL-TERMS.md). The original project name **Oink** is retained in the legal notices; this repository is prominently marked as a changed, unofficial version and is not presented as the original Oink. No endorsement by the original author is implied.

---

## 简体中文

### 这是什么

Oink 是一个点对点软件 KVM：一套键盘、鼠标、剪贴板（在原始平台上还有音频）可以在多台电脑之间共享。上游项目只支持 macOS 和 Windows；本仓库是对它的 **Linux/Wayland 移植**，保留点对点协议、配对、布局与路由模型，并补齐 Linux 原生后端。

### Linux 上已支持的特性

| 模块 | Linux 实现 | 状态 |
| --- | --- | --- |
| 输入采集 | `evdev` 读取 `/dev/input/event*`，`EVIOCGRAB`，热插拔重扫，键盘/媒体键、相对鼠标、基础触摸板 | ✅ 已验证 |
| 输入注入 | `uinput` 虚拟键盘与绝对指针；通过 `xdg-desktop-portal` RemoteDesktop 获取 **libei/EIS** 合成器原生绝对指针 | ✅ 已验证 |
| 多显示器指针 | EIS `ei_pointer_absolute` 使用合成器**全局逻辑坐标**；COSMIC 会广告每个输出的区域（如 `0,0 1920×1080` + `1920,0 2560×1440`） | ✅ KDE/COSMIC 已验证 |
| 显示器枚举 | KDE `kscreen-doctor -j`、COSMIC `cosmic-randr list --kdl`、wlroots `wlr-randr --json`；2 秒轮询；排列页有**刷新布局**按钮 | ✅ 已验证 |
| 剪贴板 | Wayland `wlr-data-control`（`wl-clipboard-rs`）：文本、HTML、RTF、PNG、`text/uri-list` | ✅ 已验证 |
| 文件剪贴板 | 远端文件会下载到 `~/.cache/oink/clipboard-files/`，再以**本地真实路径**的 `text/uri-list` 发布；复制的 PNG 还会额外提供 `image/png`；不超过**直接粘贴上限**（默认 200 MB，设置 → 剪贴板，50 MB–8 GB）的文件选择会自动到达，超过的等待托盘菜单的**接收文件**；硬上限 8 GiB（已用 556 MiB 压缩包验证）；缓存保留最近 4 个选择，总量约 2 GiB、最多 32 个目录 | ✅ 双向已验证 |
| 配对 | 六位码流程；取消配对/重连后遇到 `StateChanged`/`StaleRevision` 自动刷新并用最新 revision 重试；配对事件实时推送 | ✅ 已实现 |
| 系统托盘 | 通过 libayatana-appindicator 注册 StatusNotifierItem；菜单“显示 Oink / 退出 Oink”（有等待接收的文件选择时另有“接收文件 / 忽略这次文件”）；选择被暂存或就绪时发桌面通知；关闭主窗口留在托盘继续共享 | ✅ KDE/COSMIC 已验证 |
| 组网/布局/路由 | 复用上游点对点组逻辑；修复 Linux 外壳的实时布局与设备卡事件推送 | ✅ 已验证 |
| 打包 | 单二进制 AppImage（UI + `--backend` 服务进程） | ✅ 已验证 |

**Linux 上暂不可用**

- **原生跨设备拖放**：Wayland 不允许普通客户端监视其他应用的拖拽会话，也不允许向其他应用注入拖拽。请用 **Ctrl+C / Ctrl+V**；文件与图片会通过剪贴板传输。另有一个基于剪贴板的折中方案在考虑中（源机上先复制，再按住拖过屏幕边缘到另一台机器松开），底层仍依赖上面的剪贴板传输。
- 音频共享（`oink-audio` 仍只有 macOS/Windows 采集实现）。
- XDG 开机自启动、原生应用菜单、更新通道、完整触摸板手势、全局光标隐藏/锁定。

### 测试过的系统

| 系统 | 桌面 | 显示器布局 | 测试内容 |
| --- | --- | --- | --- |
| Debian GNU/Linux 13 (trixie)，x86_64 | KDE Plasma 6，Wayland | 单屏 2160×1440 | UI、后台、KDE 显示后端、剪贴板、EIS 指针、托盘、AppImage |
| Pop!_OS 24.04 LTS，x86_64 | COSMIC Epoch 1，Wayland | `HDMI-A-3` 1920×1080 + `HDMI-A-4` 2560×1440 | UI、后台、COSMIC 显示后端、剪贴板、**多屏 EIS 指针**、托盘、AppImage、文件/PNG 传输 |

两台机器在同一局域网完成配对。端到端验证过的路径：键鼠共享、多显示器指针移动（COSMIC）、布局同步、设备卡实时刷新、文本剪贴板、文件剪贴板（接收端本地化 `text/uri-list`）、PNG 图片剪贴板。

未测试：GNOME、ARM64、混合 DPI 多屏、X11 会话、音频、原生拖放。

### 安装（AppImage）

从 [Releases](https://github.com/helloydh007/oink-linux-wayland/releases) 下载最新 AppImage。

系统依赖（不随 AppImage 打包）：

```bash
# Debian / Ubuntu
sudo apt install libwebkit2gtk-4.1-0 libayatana-appindicator3-1
# KDE Plasma 需要 kscreen（提供 kscreen-doctor）；COSMIC 自带 cosmic-randr
```

输入权限（一次性）：Oink 需要读取 `/dev/input` 并通过 `/dev/uinput` 注入。

```bash
sudo packaging/linux/install-input-permissions.sh
```

脚本安装 `/etc/udev/rules.d/71-oink-input.rules`（使用 systemd-logind 的 `uaccess`）。UI 里也可以通过 `pkexec` 弹窗安装。

远程控制授权：后台启动时会弹出 **Remote Desktop / 允许远程控制** 的 portal 对话框。批准后启用 libei/EIS 多屏指针；拒绝则回退 `uinput`，COSMIC 会把它绑定到单个输出。桌面提供“记住选择”时请勾选，避免每次启动重复弹窗。

运行：

```bash
chmod +x oink-linux-wayland-*.AppImage
./oink-linux-wayland-*.AppImage
# 没有 FUSE：
./oink-linux-wayland-*.AppImage --appimage-extract-and-run
```

### 从源码构建

Docker 构建步骤（细节见 [LINUX.md](LINUX.md)）：

```bash
build-support/docker/run-builder.sh
docker exec oink-builder bash -c 'cd /src && npm ci --engine-strict=false && npm run -w apps/oink build'
docker exec oink-builder bash -c 'cd /src && cargo build --release -p oink-ui --features custom-protocol'
docker exec oink-builder bash -c 'cd /src && packaging/linux/build-appimage.sh /cargo-target/release/oink /src/dist/Oink_0.3.7_amd64.AppImage'
```

### 开发工具

- **ZCode** —— 用于探索代码、修改、构建、部署与测试本次移植的 AI 编程代理。
- **DeepSeek V4.1-Flash** —— ZCode 使用的模型，参与代码生成与分析。
- 上游 Oink —— 原始应用与架构：<https://github.com/oinkvm/oink>。

### 许可与署名

本修改版本按 **GPL-3.0-only** 及上游[附加条款](LICENSE-ADDITIONAL-TERMS.md)发布。法律声明中保留原始项目名 **Oink**；本仓库已显著标注为“修改过、非官方版本”，不会冒充原始 Oink，也不暗示原作者背书。

---

### Upstream / 上游

- Original project / 原始项目: <https://github.com/oinkvm/oink>
- Original READMEs / 上游 README: [original English README](https://github.com/oinkvm/oink/blob/main/README.md), [简体中文](README.zh-CN.md), [日本語](README.ja.md), [한국어](README.ko.md)
- Linux port notes / Linux 移植说明: [LINUX.md](LINUX.md)
