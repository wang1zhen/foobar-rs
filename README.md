# foobar-rs

![CI](https://github.com/wang1zhen/foobar-rs/actions/workflows/ci.yml/badge.svg)
![Release](https://github.com/wang1zhen/foobar-rs/actions/workflows/release.yml/badge.svg)

foobar2000 风格的跨平台音乐播放器，Rust + GPUI。M0–M6 与 GPUI 迁移已在代码层面完成，egui 已移除；真实声卡、Windows/macOS 桌面、读屏和真实服务器仍需人工验收，见下文清单。

## 定位

- 独立实现，**不兼容、也不计划兼容原版 foobar2000 插件/组件**；WASM 是唯一的第三方扩展机制。
- 工作流和视图结构参考 foobar2000，视觉参考 Material Design 3；不使用原版图标、名称或界面素材。
- 目标平台：Linux、Windows、macOS。本地只在 Linux 上构建和运行过；X11 窗口用 Xvfb 截图验证，Wayland 只验证过启动。

## 已落地

- `fb-core`：领域模型、可编辑布局树（split/remove/validate）、播放队列 / RepeatMode / PlaybackState / 快照、标题格式化子集。
- `fb-library`：SQLite v5（WAL）、多目录增量扫描（未变化的文件不重新解析标签）、递归/glob 排除、lofty 标签/时长、文件名回退、搜索、播放列表、自动播放列表（查询语法）、CUE 分轨（自动识别 UTF-8/Shift-JIS/GBK/Big5 编码）、真实封面缓存、评分、标签写回（同目录 `.bak` + 恢复）、M3U 导入导出、ReplayGain 标签；重扫/删除目录保留仍存在的播放列表条目。
- `fb-audio`：专用线程 `AudioHandle`（命令/事件 + `PlaybackToken`）。每首曲目在自己的读取线程解码，下一首提前打开，**逐样本无缝衔接**；自带重采样；可选输出设备，拔掉后回退或等待恢复；5 段均衡器实时生效；每曲 ReplayGain；FLAC/MP3/WAV/OGG/M4A/AAC 内建解码，Opus/WavPack/APE/Musepack/AIFF 通过系统 `ffmpeg`；正在下载的文件、HTTP(S) 流、PLS/M3U 解析、电台断线退避重连。
- `fb-ui`：裸 GPUI 界面，数据驱动的 `UiModel` / `UiAction`；4 个布局预设 + 面板尺寸拖动、深/浅/高对比配色、多目录媒体库、点列标题排序、按文件夹浏览、多选（Ctrl/Shift 点击、Ctrl+A）后批量加入播放列表或编辑标签、列配置、快捷键、真实封面、评分、标签编辑、自动列表、M3U、网络电台、Navidrome、ReplayGain/均衡器、插件声明式面板、虚拟化列表、随包 Noto Sans / Noto Sans CJK SC。**不提供任意纵向/横向分裂编辑**。
- `fb-app`：窗口壳与宿主。扫描、媒体库读写、封面解码、音频、远程、插件、转换都在后台线程；监视音乐目录并自动更新媒体库；系统媒体键（souvlaki）、托盘（Linux 用 ksni，Windows/macOS 用 tray-icon）、可选全局热键、可选系统钥匙串；随机/循环等偏好写入 `settings.json`（原子保存并保留 `.bak`，不含凭据）。
- `fb-remote`：Navidrome/OpenSubsonic 客户端（API Key/legacy 认证、扩展探测、浏览与搜索、封面、now-playing/submission scrobble、后台 worker）；边下边播，下载与浏览并发，可取消；拒绝 XML/JSON 错误文档。**断点续传未实现**。
- `fb-ext-api` / `fb-ext-host`：WASM 插件 manifest（命令/面板/导入器/远程源/权限/API 版本/可选 SHA-256 integrity）；wasmtime 50 宿主、`host.read_file`（仅导入期间、仅所选文件所在目录、10 MiB）、`host.http_get`（域名 allowlist、1 MiB、禁重定向）；fuel、内存、30 秒墙钟等限制；`examples/plugins/hello` 与 `template-rust`；SDK 见 `docs/plugin-sdk.md`。**自定义 UI、签名/信任链、DSP 未实现**。

## 开发

需要 Rust 1.97+（stable）和 Cargo。

```sh
cargo fmt --all --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --workspace
```

Linux 构建需要 ALSA 等系统依赖，例如 Debian/Ubuntu：

```sh
sudo apt-get install pkg-config libasound2-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-dev libfontconfig1-dev
```

### 运行界面

```sh
cargo run -p fb-app
```

首次启动后在设置里填写音乐文件夹并点“扫描”。默认使用系统 config/data 目录；测试可用环境变量隔离：

```sh
FOOBAR_RS_CONFIG_DIR=/tmp/foobar-rs-config \
FOOBAR_RS_DATA_DIR=/tmp/foobar-rs-data \
cargo run -p fb-app
```

### 桌面图标 / 应用菜单

```sh
cargo build -p fb-app
./scripts/install-desktop.sh
```

脚本把 `assets/icons/io.github.wang1zhen.foobar-rs.svg` 和 `assets/linux/io.github.wang1zhen.foobar-rs.desktop` 安装到 `${XDG_DATA_HOME:-$HOME/.local/share}`，之后从应用菜单启动。它先找 `target/release/fb-app`，再找 `target/debug/fb-app`，并把 `.desktop` 的 `Exec` 改写为该二进制的绝对路径（不依赖 `PATH`）；两者都不存在时会提示先运行 `cargo build -p fb-app` 并退出。因此移动或删除 `target` 后菜单会失效，需要重新构建并再次运行脚本。Wayland 任务栏图标要求 `.desktop` 的 `StartupWMClass` 与应用 `app_id` 一致（都是 `io.github.wang1zhen.foobar-rs`）；如果图标仍不显示，通常是桌面环境缓存未刷新（注销重登）或合成器没有按 `app_id` 匹配窗口，而不是二进制缺图标。

### 系统托盘 / 媒体键 / 热键

- 托盘菜单包含播放/暂停、下一首、上一首、停止、显示窗口、退出。Linux 用 ksni（StatusNotifierItem），激活图标显示窗口；Windows 左键显示窗口、右键打开菜单；macOS 点击打开菜单。
- Linux 桌面只以 KDE 为验收环境；GNOME 不在验证范围内（托盘通常需要 AppIndicator 扩展）。
- 媒体键通过 MPRIS（Linux）、SMTC（Windows）、Now Playing（macOS）支持 Play/Pause/Next/Previous/Stop。
- 全局热键默认关闭，在“设置 → 快捷键”里打开；组合为 Ctrl+Alt 加界面快捷键的主键（默认 Ctrl+Alt+Space/←/→）。支持 X11、Windows、macOS；Wayland 没有通用 API，会提示改用媒体键。
- 托盘图标名与安装的主题图标一致；未安装时使用程序自带的位图。

### 音频 worker

```sh
cargo run -p fb-audio --example devices   # 列出输出设备
cargo run -p fb-audio --example worker_spike -- /path/to/music.flac
```

### Navidrome 探针

```sh
NAVIDROME_URL=https://music.example.com \
NAVIDROME_API_KEY='<key>' \
NAVIDROME_SEARCH='<query>' \
NAVIDROME_PROBE_STREAM=1 \
cargo run -p fb-remote --bin navidrome-probe
```

legacy 认证用 `NAVIDROME_USER` + `NAVIDROME_PASS` 替代 `NAVIDROME_API_KEY`；凭据只从环境变量读取。

## 发布 / 安装包

版本取自 workspace `0.1.0`，打包脚本可用 `VERSION` 覆盖。产物写入 `dist/`（已在 `.gitignore`）。签名、
公证、secrets 与未签名包的首次启动说明见 [docs/release-signing.md](docs/release-signing.md)。

Linux（tar.gz + deb + 可选 AppImage）：

```sh
VERSION=0.1.0 packaging/linux/package.sh    # dist/*.tar.gz、dist/foobar-rs_0.1.0_amd64.deb、dist/SHA256SUMS
VERSION=0.1.0 packaging/linux/appimage.sh   # 可选；无 appimagetool 时打印跳过
cd dist && sha256sum -c SHA256SUMS

sudo apt install ./foobar-rs_0.1.0_amd64.deb        # deb 安装（写 /usr/bin、.desktop、图标、文档）
chmod +x foobar-rs-0.1.0-linux-x86_64.AppImage && ./foobar-rs-0.1.0-linux-x86_64.AppImage
tar xzf foobar-rs-0.1.0-linux-x86_64.tar.gz && prefix=$HOME/.local ./foobar-rs-0.1.0-linux-x86_64/install.sh
```

deb 用 `ar`/`tar` 手工组装，不依赖 `dpkg-deb`；`Depends` 是人工清单，已在 Debian sid 容器中验证。tar.gz 里的
`install.sh` 默认装到 `~/.local`（`prefix=/usr/local` 可改目标），桌面数据库/图标缓存命令不存在时跳过；
卸载需手动删除对应文件（deb 用 `sudo apt remove foobar-rs`）。AppImage 无需安装，不支持系统集成。各包均带
256×256 PNG 图标与 AppStream 元数据（`usr/share/metainfo/io.github.wang1zhen.foobar-rs.appdata.xml`），供软件中心和桌面环境识别。

macOS（zip + dmg，可选签名/公证）：

```sh
VERSION=0.1.0 packaging/macos/package.sh
# dist/foobar-rs-0.1.0-macos-<arch>.zip 和 .dmg；设置 APPLE_SIGNING_IDENTITY / APPLE_* 后自动签名、公证
```

Windows（zip + 可选 MSI，可选签名）：

```powershell
$env:VERSION='0.1.0'; packaging/windows/package.ps1
# 安装 WiX v4（dotnet tool install --global wix --version 4.0.5）后额外产出
# dist\foobar-rs-0.1.0-windows-x86_64.msi（per-machine）
# WiX v6+ 需交互接受 OSMF EULA，脚本会跳过 MSI 并提示；v4 构建失败会报错
# 设置 WINDOWS_CERT_PFX/WINDOWS_CERT_PASSWORD 且有 signtool 时签名 exe/msi
```

未签名/未公证的包：Windows SmartScreen 需“更多信息 → 仍要运行”；macOS 需右键“打开”或在“隐私与安全性”
里放行。CI：推送 `v*` 标签（或手动 `workflow_dispatch`）触发 `.github/workflows/release.yml`，三平台各自
构建并上传 tar.gz/deb/AppImage/SHA256SUMS、zip/MSI、zip/dmg；签名 secrets 缺失时自动跳过签名。Windows
的 WiX 固定 `--version 4.0.5`（v6+ 的 OSMF EULA 会让 `wix build` 报 WIX7015）：装不上 WiX 只少 MSI，
装上 v4 后 MSI 构建失败则 job 失败。

标签构建会额外创建 **draft** GitHub Release，打包产物自动作为 release asset 上传；`workflow_dispatch`
选 `v*` tag ref 时与 tag push 一样创建 draft，dispatch 到普通分支才只汇总 artifact、不创建 release。
draft 需要人工检查产物（当前无签名 secrets，包未签名/未公证），必要时
本地签名后再在 GitHub 上 publish（该 job 用 `-R "$GITHUB_REPOSITORY"` 指定仓库，不依赖 checkout）。
`workflow_dispatch` 下三平台打包、tag 触发的 draft Release 创建都已在远端实跑通过；
最近一次 tag `v0.1.1` 生成了 draft release，含三平台全部产物与 `SHA256SUMS`（未签名/未公证）；`SHA256SUMS`
在 artifact 汇总后重算，覆盖三平台全部产物而非只覆盖 Linux 包。`v0.1.0` 是开发早期的历史 tag（指向
`5dec495`，无对应 release），不要当作已发布版本；当前发布候选是 `v0.1.1` 的 draft。

deb 已在 Debian sid 容器中安装、启动并卸载；本机构建的包绑定本机 glibc 版本，面向其他发行版请用 CI 产物。
未验证：AppImage、MSI 已在 CI 实际构建，但未在
对应系统上安装/运行；macOS 签名/公证未实机。Linux 包名固定 `x86_64`（deb 架构按构建机映射
amd64/arm64）；自动更新未做。

## 已知限制 / 待办

- **大曲库只用合成素材测过**：2 万首、2,000 张封面在虚拟显示器里的启动、扫描和内存见 [docs/performance.md](docs/performance.md)；没有测过真实曲库和帧时间。
- **目录监视**：依赖系统文件通知，网络共享（NFS/SMB）上别的机器做的改动通常收不到，需要手动扫描。整个目录突然变空时（例如移动硬盘被卸载），自动扫描不会清空曲目，手动扫描才会。
- **排序**：文字列按字符编码排序，中文不按拼音。
- **音量设置每次动作写盘**：UI 当前主要在松手时发动作；若后续改为连续事件，需要加防抖。
- **无音频设备时**已避免进入“正在播放”，但真实设备断开、蓝牙切换、切歌/seek/暂停恢复尚未端到端验证。
- **Navidrome**：不支持断点续传；`moov` 在末尾的 MP4/M4A 仍要等整首下载完。早前在本地 Navidrome 0.64.2 上验证过 legacy 认证、浏览、搜索、下载和 scrobble；边下边播、封面、取消只用模拟服务器验证过。API Key、TLS、多页/大文件仍未在真实服务器上验证。
- **远程缓存**：按服务器和曲目 ID 哈希隔离，2 GiB 为下载完成后的尽力淘汰，不是硬上限；启动时清理一小时以上的残留 `.part`。
- **HTTP 明文**：连接 HTTP 服务器会提示风险，但不会阻止连接。
- **远程凭据**：默认只在本会话使用；打开“记住凭据”后存入系统钥匙串并在启动时自动连接，断开连接即删除。Linux 需要 Secret Service（KWallet/GNOME Keyring），条目标签由 GPUI 固定为 `zed-github-account`，并非 Zed 创建。
- **WASM**：自定义 UI、签名/信任链、插件市场未实现；远程源只按域名 allowlist，不防 DNS rebinding/私网 IP。墙钟时限在宿主调用时检查，纯计算由 fuel 限制。
- **DSP/可视化**：仅有可行性文档，未接入实时音频；当前 EQ 是内建 5 段，不是 WASM DSP。
- **ffmpeg**：转换器和 Opus/WavPack/APE/Musepack/AIFF 播放都调用系统 ffmpeg（可用 `FOOBAR_RS_FFMPEG` 指定），需本机安装。
- **CUE**：支持独立的 `.cue` 文件，不读 FLAC 内嵌的 CUESHEET；分轨曲目不能编辑标签。
- **无缝播放**：随机 + 全部循环时，一轮结束到下一轮开头不预读；未缓存的远程曲目也不能预读。
- **标签编辑**：同目录首次写前生成 `.bak`，之后编辑保留最早备份；文件写成功但 DB 更新失败时可能不一致，需重扫/恢复。
- **网络电台**：支持直连流和 PLS/M3U 列表，断线自动重连最多 5 次；不支持 HLS/DASH 与 seek。真实 SHOUTcast/ICY、AAC/MP3 长流未实机验证。
- **ReplayGain**：有峰值标签时会限制增益以防削波。目录封面单独更换后，要等该专辑曲目变化才会刷新。
- **系统媒体键**：Linux 已完成 MPRIS 服务注册与元数据同步；真实媒体键、Windows SMTC、macOS Now Playing 未实机验证；第二个实例同名 MPRIS 未隔离。
- **布局/列/快捷键**：已提供 4 个预设与尺寸拖动；列宽拖拽、设置项点击、真实鼠标拖动只做了 headless 测试，真实交互未逐项验收。
- **多目录媒体库**：支持每目录递归/globs 排除；重叠或嵌套根目录有测试覆盖。目录选择器的真实 KDE 门户交互未验证。
- Windows/macOS 实机、Orca/NVDA/VoiceOver、高 DPI 未验证；中文 IME 只在 X11 Fcitx/Rime 上试过一次。CI 只覆盖三平台编译与 headless 测试，不运行真实窗口。
- 随包字体约 17 MB（其中 Noto Sans CJK SC 16.4 MB）编入二进制；Windows/macOS 上的中文目前由系统字体显示，见 [assets/fonts/README.md](assets/fonts/README.md)；发布包体积敏感时需要子集化或运行时加载。
- **M6 发布缺口**：三平台 Release workflow 已用 `workflow_dispatch` 实跑并通过（tar.gz/deb/AppImage、zip/MSI、zip/dmg 均产出），tag 触发的 draft Release 已实跑（`v0.1.1` draft 含全部产物）；Windows/macOS 未实机；deb 只在 Debian sid 容器中实装过。`cargo deny check` 本机与 CI 均通过。10k 真实素材压测与 NVDA/VoiceOver/Orca、中文 IME、高 DPI 仍未实测。

## 手动验收清单

自动化测试不能替代真实桌面/声卡/服务器验收。建议按下面顺序走一遍：

0. **桌面图标**：`cargo build -p fb-app` 后运行 `./scripts/install-desktop.sh`，从应用菜单启动；Wayland 任务栏图标依赖 `.desktop` 与 app_id `io.github.wang1zhen.foobar-rs` 匹配。
1. **本地库**：运行 `cargo run -p fb-app`，在设置里用“添加目录”配置多个音乐目录；分别设置递归/排除规则，点“扫描全部”；确认专辑/曲目、搜索、播放/暂停、切歌、seek、音量、播放列表、重启持久化。
2. **封面/评分/M3U/自动列表**：确认专辑网格显示真实封面；点星级评分并重启保留；导出/导入 M3U；新建自动列表并验证 rating/artist/format 查询与动态计数。
3. **Navidrome**：在“远程源”填 URL + API Key 或用户名/密码；确认专辑分页、搜索、封面、点曲目后边下边播、下载中 seek、切歌、服务端 scrobble 记录；打开“记住凭据”重启后自动连接，断开后钥匙串条目被删除。
4. **布局/定制**：设置里切换经典/紧凑/专注/极简；进入布局编辑拖动导航/检查器/播放栏边缘；切换明暗；改列可见性/顺序/自定义格式/快捷键；重启确认偏好保留。
5. **ReplayGain/EQ**：播放带 ReplayGain 标签的曲目，切换设置开关听音量变化；播放中调整 5 段 EQ，确认立即生效且没有断音。
6. **媒体键 / 托盘 / 热键**：播放时按系统 Play/Pause/Next/Previous；可用 `busctl --user list | grep foobar-rs` 检查 Linux MPRIS 服务。托盘应出现图标且菜单各项有效。打开全局热键，在别的窗口按 Ctrl+Alt+Space。
7. **插件**：
   ```sh
   FOOBAR_RS_DATA_DIR=/tmp/foobar-rs-data ./scripts/install-hello-plugin.sh
   FOOBAR_RS_DATA_DIR=/tmp/foobar-rs-data FOOBAR_RS_CONFIG_DIR=/tmp/foobar-rs-config cargo run -p fb-app
   ```
   脚本从仓库根定位源文件并复制到 `$FOOBAR_RS_DATA_DIR/plugins/hello`；不改环境变量时安装到 `~/.local/share/foobar-rs/plugins`。
   插件 SDK（manifest/命令/面板 ABI、API 版本与资源限制）见 [docs/plugin-sdk.md](docs/plugin-sdk.md)；Rust SDK 模板在 [examples/plugins/template-rust](examples/plugins/template-rust)，DSP/可视化评估见 [docs/dsp-wasm.md](docs/dsp-wasm.md)。
   在“来源 → 插件”点“重新加载插件”，运行 Hello/World 命令，结果会显示在“插件”标题行；可切换启用/禁用，禁用后命令不执行。带 `importers` 的插件会出现“导入…”按钮，选择文件后插件返回 JSON 路径，匹配媒体库曲目并生成播放列表；带 `sources` 的插件可“浏览”远程源并播放返回的 HTTP 曲目。SDK/ABI 见 `docs/plugin-sdk.md`，Rust 模板在 `examples/plugins/template-rust`。
8. **异常路径**：无音频设备、播放中拔掉设备/切换蓝牙、断网、错误密码、坏插件、删除媒体文件后重扫、电台断线重连。

## 发布 / 质量

- [docs/performance.md](docs/performance.md)：10k 库的扫描/搜索/帧时间目标与测量方法、本机后端实测（`cargo run --release -p fb-library --example bench -- 10000`）、主线程现状与优化项。
- [docs/accessibility.md](docs/accessibility.md)：键盘/焦点/读屏/高对比/高 DPI/中文 IME 验收清单与已知缺口。
- [THIRD_PARTY.md](THIRD_PARTY.md)：第三方依赖、随包字体与特殊许可义务。
- [LICENSE](LICENSE)：WTFPL v2（第三方组件与字体仍按各自许可）；[deny.toml](deny.toml)：cargo-deny 许可与重复版本策略。
