# Oink on Linux (Wayland)

这是本仓库的 Linux/Wayland 移植说明。目标桌面是 KDE Plasma Wayland（本机）
与 COSMIC Wayland（Pop!_OS 24.04），打包为 AppImage。

## 已实现

| 模块 | Linux 实现 |
| --- | --- |
| 输入采集 | `evdev` 读取 `/dev/input/event*`；键盘/鼠标启动共享时 `EVIOCGRAB` 独占，事件经路由后按需转发 |
| 输入注入 | 优先使用 xdg-desktop-portal RemoteDesktop + libei/EIS 的合成器原生绝对指针（跨全部显示器）；未授权时回退 `uinput` 虚拟键盘/指针 |
| 显示器 | KDE：`kscreen-doctor -j`；COSMIC：`cosmic-randr list --kdl`；wlroots：`wlr-randr --json`；2 秒轮询变化 |
| 剪贴板 | `wlr-data-control`（KWin/COSMIC 均提供）：文本、HTML、RTF、PNG、`text/uri-list` 文件 |
| UI | Tauri 2 + WebKitGTK 4.1；单窗口，`api_call` 直接连本地 IPC 后台 |
| 单二进制 | UI 进程用 `--backend` 重新执行自身作为无界面服务，AppImage 不需要第二个可执行文件 |
| 组网/布局/路由 | 平台无关代码原样复用，双机已验证 `online_count: 2` |

## 安装

### 1. 系统依赖

AppImage 依赖系统 WebKitGTK 与托盘库（不随 AppImage 打包）：

- Debian/Ubuntu：`sudo apt install libwebkit2gtk-4.1-0 libayatana-appindicator3-1`
- KDE 额外需要 `kscreen`（提供 `kscreen-doctor`）；COSMIC 自带 `cosmic-randr`
- COSMIC 托盘图标显示在面板的 **Status Area** applet 中；如果面板没有该 applet，
  在面板设置里添加（或安装 `cosmic-applet-status-area`，Pop!_OS 默认已带）。

Oink 的托盘菜单有“显示 Oink / 退出 Oink”；收到超过直接粘贴上限的文件选择时，
还会临时出现“接收文件：N 个，大小”和“忽略这次文件”两项。关闭主窗口不会退出，
会留在托盘里继续共享；要彻底退出请用托盘菜单或应用内的退出按钮。

### 2. 输入权限（必需，一次性）

Wayland 不允许客户端截获全局输入。Oink 通过读取 `/dev/input` 并注入
`/dev/uinput` 实现共享，需要一条 udev 规则把权限授予当前登录用户：

```bash
sudo packaging/linux/install-input-permissions.sh
```

脚本安装 `/etc/udev/rules.d/71-oink-input.rules`，内容等价于：

```udev
SUBSYSTEM=="input", KERNEL=="event*", TAG+="uaccess"
KERNEL=="uinput", TAG+="uaccess", MODE="0660", GROUP="input"
```

也可以在 UI 的权限提示中点击授权：后台会通过 `pkexec` 弹出一次系统密码框，
安装同一条规则。安装后无需重新登录；重新插拔键盘/鼠标或重启 Oink 即可。

> 该规则会让当前登录用户的进程可以读取本机所有输入设备——这是软件 KVM
> 的固有要求。撤销：删除规则文件并执行 `sudo udevadm control --reload-rules`。

### 3. 远程控制授权（多显示器必需）

Oink 启动后台服务时就会申请一次“允许远程控制”对话框（xdg-desktop-portal
RemoteDesktop）。这一步无法推迟到第一次远控：Oink 在运行期间会独占输入设备并
重新注入，本地鼠标本身也要经过这条全局指针通道，否则在 COSMIC 上只能覆盖
一个输出。批准后 Oink 通过 libei/EIS 注入**合成器原生绝对指针**，坐标覆盖
全部输出，可跨显示器移动、拖拽。KWin 与 COSMIC 都实现了该接口；COSMIC 会
直接广告每个输出的全局区域（例如 0,0 1920×1080 与 1920,0 2560×1440）。

在支持“记住选择”的桌面上勾选记住，可避免每次启动重复弹窗；否则每次启动
Oink 都需要允许一次。拒绝或取消授权不会中断共享：指针注入回退到 `uinput`，
但此时只能覆盖**一个输出**（COSMIC 把 uinput 绝对指针映射到内置/主输出），
无法到达第二块屏幕。需要多屏时请重启 Oink 并在对话框中允许。

### 4. 运行

```bash
chmod +x Oink_*.AppImage
./Oink_*.AppImage
```

如果系统没有 FUSE：`./Oink_*.AppImage --appimage-extract-and-run`。

## 从源码构建（Docker）

```bash
build-support/docker/run-builder.sh          # 首次会构建镜像
docker exec oink-builder bash -c 'cd /src && \
  npm ci --engine-strict=false && \
  npm run -w apps/oink build'
docker exec oink-builder bash -c 'cd /src/apps/oink && \
  /src/node_modules/.bin/tauri build --bundles appimage'
```

产物在 `target/release/bundle/appimage/`（容器内为 `/cargo-target/release/...`）。

`tauri build` 会从 GitHub `release-assets` 下载 linuxdeploy/AppRun。如果该域名不可达，
改用离线组装脚本（官方 type-2 runtime 可经镜像下载）：

```bash
curl -L -o packaging/linux/runtime-x86_64 \
  https://ghfast.top/https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-x86_64

docker exec oink-builder bash -c 'cd /src && \
  packaging/linux/build-appimage.sh /cargo-target/release/oink \
  /src/dist/Oink_0.3.7_amd64.AppImage'
```

调试直接运行：

```bash
docker exec oink-builder bash -c 'cd /src && cargo build -p oink-ui --features custom-protocol'
# 在图形会话中执行 target/debug/oink
```

## 已知限制（Wayland 决定，非实现遗漏）

- **无法隐藏/锁定本机光标**：Wayland 没有客户端可用的全局光标隐藏或 warp API。
  远端控制期间本机光标会停在最后位置（仍可见）；返回本机时按记录的坐标恢复。
  macOS 的“隐藏并冻结光标”在 Wayland 上做不到。
- **uinput 回退只覆盖单输出**：若未批准远程控制授权（或桌面不提供
  ConnectToEIS），绝对指针会退回 uinput；COSMIC 只把它映射到一个输出，
  第二块屏幕不可达。批准 portal 对话框即可启用跨屏 EIS 注入。
- **触摸板手势不完整**：触摸板仅在“指针在其它设备”时被独占，此时提供单指移动、
  双指滚动与轻点；捏合/旋转/三指手势不会转发。本机使用时触摸板完全交给合成器，
  因此本机触摸板移动会让 Oink 的光标位置估计产生偏差。
- **音频共享**：`oink-audio` 仍只有 macOS/Windows 采集实现；Linux 上音频转发不可用。
- **跨设备拖放**：Wayland 不允许普通客户端监视其他应用的拖拽会话，也不允许在没有本窗口按下序列的情况下向其他应用注入拖拽，因此 macOS/Windows 的“拖到另一台机器”无法在 Wayland 上原样复刻。替代方式是复制文件后在对端粘贴：Oink 会先把文件内容传到本地
  `~/.cache/oink/clipboard-files/`，再以指向本地真实路径的 `text/uri-list`
  发布，所以文件管理器/文档编辑器粘贴到的是实际文件而不是源机器路径。
  复制的 PNG 文件还会同时以 `image/png` 提供，可直接粘进 Word/LibreOffice。
  **直接粘贴上限**默认 200 MB（设置 → 剪贴板 → 直接粘贴上限，可选 50 MB 到 8 GB）：
  不超过上限的文件选择会自动下载并可直接粘贴；超过上限时不会下载，只发一条桌面
  通知并在托盘菜单里出现“接收文件 / 忽略这次文件”，选择“接收文件”后才开始传输，
  选择“忽略”则丢弃这次选择。同一选择里的文本/图片不受影响，照常到达。单次选择最多
  预取 8 GiB；超过上限或传输失败时不会发布残缺的选择，日志里会给出
  `exceeds the size cap` / `could not be materialized` 警告。接收缓存会自动清理：
  保留最近 4 个选择、总量约 2 GiB、最多 32 个目录，10 分钟内的选择不清理，当前
  选择始终保留；旧版本遗留的缓存会在下次写入时被清掉。布局页右上角
  另有“刷新布局”按钮，可手动重新拉取组内当前排列。
- **托盘/菜单**：托盘提供图标与“显示 Oink / 退出 Oink”菜单（有等待接收的文件选择时
  另有“接收文件 / 忽略这次文件”），没有 macOS/Windows 的完整原生菜单；
  COSMIC 需要在面板添加 Status Area applet 才能看到托盘图标。
- **原生显示器写入**：布局同步只读；不会替用户修改 KWin/COSMIC 的显示器配置。
- **自动更新**：更新通道仍只面向 macOS/Windows。
- **登录自启动**：尚未写 XDG autostart 条目。

## 技术要点

- 输入后端在 `crates/oink-input/src/linux/`：`evdev` 采集、`uinput` 注入、
  `EVIOCGRAB` 策略（键盘/鼠标始终独占，触摸板仅在远端时独占）。
- 绝对指针优先走 `crates/oink-input/src/linux/eis.rs`：portal 会话在开始共享时
  建立，`ConnectToEIS` 拿到 fd 后与合成器握手；`ei_pointer_absolute` 的坐标就是
  合成器全局逻辑坐标，因此天然跨屏。EIS 就绪前与未授权时使用 uinput 回退。
- uinput 绝对指针用 `ABS_X/ABS_Y` 归一化到逻辑桌面，坐标映射与 QEMU
  `usb-tablet` 相同；但 COSMIC 会把它绑定到单个输出，这是回退路径的限制。
- 剪贴板后端在 `crates/oink-clipboard/src/linux/`，基于
  `wl-clipboard-rs` 的 `watch` + `copy_multi`，一次发布会提供全部可用 MIME。
- 显示后端在 `crates/oink-display/src/linux/`：各桌面工具输出统一成
  `DisplayInfo`，变化用轮询。
- 直接粘贴上限与接收缓存在 `crates/oink-clipboard/src/linux/clipboard_files.rs`：
  超过上限的发布返回 `DeferredFiles`，agent 记下等待状态并让同一选择的非文件部分
  照常发布；托盘“接收文件”复用已有的显式拉取路径，接收缓存按最近使用与总量预算清理。
- 内存与泄漏防护：主窗口隐藏 2 分钟后把页面切到 `about:blank` 释放 WebKit 内存，
  再次显示时恢复原地址；`xdg-open` 与后台子进程都有等待线程回收；显示器工具查询
  有 5 秒超时和 4 MiB 输出上限；`evdev` 抓取失败只告警一次；pkexec 写标准输入失败
  时仍会等待子进程退出。
- Linux UI 外壳在 `apps/oink/src-tauri/src/linux.rs`；macOS/Windows 的
  `app.rs`/`shell.rs` 未改动。
