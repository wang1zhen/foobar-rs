# 性能目标与测量

面向 10,000 首 / 约 500–800 张专辑的本地库，目标平台为 Linux；Windows/macOS 只在 CI 编译，未实测。
下表的“目标”是发布门槛，“现状”是代码审阅结论。`fb-library` 已带可复跑的后端计时 example（见“本机实测”和“测量方法”），但 UI 帧时间、启动和内存仍无内置计时，标“未测”的项需要在发布前补测。

## 目标

| 场景 | 指标 | 目标 | 现状 |
| --- | --- | --- | --- |
| 冷扫描 10k 首（SSD、标签完整） | 墙钟时间 | ≤ 90 s | 未测；单线程逐目录扫描 + 逐文件 lofty 解析 |
| 重扫未变化目录 | 墙钟时间 | ≤ 90 s | 未测；大小与修改时间未变的文件不再解析标签 |
| `Library::snapshot()` 10k 首 | 单次耗时 | ≤ 100 ms | 合成素材后端实测约 4.7–5.1 ms；真实标签/封面库未测 |
| 启动到可交互（约 500 张封面） | 墙钟时间 | ≤ 1.5 s | 未测；封面在后台线程解码，不挡首帧 |
| 滚动 10k 曲目列表 | 帧时间 p95 | ≤ 16.7 ms（60 Hz） | 未测；列表已虚拟化，静态模型按版本缓存，动态字段与 `playback_view` 查找仍逐帧 |
| 搜索输入（10k 首） | 每次按键 p95 | ≤ 16 ms | 未测；每次过滤对全库做小写化 + `contains` |
| 封面解码卡顿 | 单次主线程停顿 | ≤ 50 ms | 未测；已移出主线程 |
| EQ 参数生效（本地文件） | 可听间隙 | ≤ 150 ms | 未测；停旧源 → 重开文件 → seek |
| 远程缓存命中后起播 | 点击到出声 | ≤ 100 ms | 未测；缓存命中路径只做文件存在性检查 |
| 远程首次播放 | — | 受网络限制 | 缓冲到预缓冲量即起播，边下边播；`moov` 在末尾的 MP4 仍需整首下载 |
| 常驻内存（10k 库 + 500 封面） | RSS | ≤ 400 MB | 按现实现大概率不达标：封面缓存无数量上限，512² RGBA 约 1 MiB/张，500 张约 500 MiB（524 MB），需 LRU/缩略图（优化项 3）。未测 |

这些数字是门槛，不是承诺；改动后用同一套素材复测并更新本表。

## 本机实测（2026-11-21）

M6 性能验收，只覆盖 `fb-library` 后端；环境与素材：

- Linux 7.3.4-1-cachyos (x86_64)，AMD Ryzen 5 9600X（6 核 12 线程），16 GiB 内存。
- rustc/cargo 1.99.0，`--release`（`target/release/examples/bench`）。
- 合成素材：10,000 个 46 字节 WAV（44 字节 header + 2 个 8 kHz / 8-bit / 单声道样本，data chunk
  2 字节，满足 RIFF 偶数对齐），分 10 个 `dir-NNNN/` 子目录，文件名 `song-00001.wav`…
  `song-10000.wav`；无标签、无封面。
- 页缓存未清，属于热缓存；每项单次计时，tmpfs 行为 4 次运行的范围。
- 命令：`cargo run --release -p fb-library --example bench -- 10000`（默认 `N = 10000`）。
  默认落在 `/tmp`（本机为 tmpfs）；把 `TMPDIR` 指向磁盘可看真实文件系统开销。

| 场景 | tmpfs（`/tmp`） | ZFS（`target/`） | 当前目标 | 结论 |
| --- | --- | --- | --- | --- |
| 生成 10k 文件 | 18.5–24.4 ms | 94.7 ms | — | — |
| `scan_dir_with_options` | 20.2–21.2 ms（10,000 曲目，0 错误） | 45.7 ms | 冷扫描 ≤ 90 s | 本素材远低于目标* |
| `Library::open` | 0.58–0.76 ms | 27.4 ms | — | — |
| `replace_folder_with_covers` | 13.9–14.6 ms | 38.6 ms | — | — |
| `snapshot()` | 4.72–4.94 ms（10,000 曲目，1 专辑，0 播放列表） | 5.64 ms | ≤ 100 ms | 达成* |
| `search("song-05001")` | 0.78–0.83 ms（1 条结果） | 1.35 ms | 每键 p95 ≤ 16 ms（UI，未测） | 后端单次 search < 16 ms；UI 每键 p95 未测 |

\* 合成 WAV 极小且无标签/封面，扫描几乎只测到目录遍历和 `lofty` 最小解析；10000 首共用一个
“Unknown Album”分组，所以 albums = 1。真实 10k 库（大文件、FLAC/MP3 标签、目录封面、冷缓存）
的扫描与入库会明显更慢，不能把上表当成真实素材的验收结果。启动、滚动帧时间、搜索输入 p95、
封面解码停顿、RSS、EQ/远程缓存本机均未测，见“目标”表的“未测”项与“优化项”。

后端在这套素材上没有出现瓶颈：扫描/入库为几十毫秒、snapshot 约 5 ms、SQL 搜索约 1 ms，
均低于当前门槛。因此本机没有新增待优化项；已知风险仍是客户端搜索、封面缓存占用，以及真实标签解析与冷缓存下的扫描耗时。

## 测量方法

1. **统一构建与素材**：`cargo build --release -p fb-app`；用独立的 `FOOBAR_RS_DATA_DIR` 和
   `FOOBAR_RS_CONFIG_DIR`，避免旧库/旧缓存污染。素材建议 10,000 个真实编码文件、500+ 专辑、
   每首带 title/artist/album/track/duration 标签；把素材放在本地 SSD，并记录是否清过页缓存
   （`sync; echo 3 | sudo tee /proc/sys/vm/drop_caches` 为可选冷缓存步骤）。
2. **扫描/启动**：纯后端扫描/入库/snapshot/SQL 搜索用 `cargo run --release -p fb-library --example
   bench -- 10000` 复测，输出已分别计时生成、`scan_dir_with_options`、`Library::open`、
   `replace_folder_with_covers`、`snapshot` 和 `search`。UI 端到端扫描耗时仍只能从点击“扫描全部”
   到状态栏出现结果用秒表/录屏计时；`hyperfine --warmup 1 './target/release/fb-app'` 只能量进程
   启动开销，GUI 首帧/可交互时间需日志或录屏。
3. **帧时间**：滚动/输入时用 `perf record -g -p $(pgrep -x fb-app)` 或 `samply record` 采 10 s，
   看主线程热点是否落在 `rebuild_static_model`、`playback_view`、搜索过滤或 SQLite；条件允许时临时打点，确认 p95 而不是平均值。
4. **数据库**：对 `library.sqlite` 执行 `sqlite3 library.sqlite '.timer on'` 加 `EXPLAIN QUERY PLAN`
   复核搜索/快照 SQL；当前搜索是 `LIKE '%q%'`，无法用索引（见下）。
5. **内存**：`/usr/bin/time -v ./target/release/fb-app` 或 `heaptrack` 看峰值 RSS；封面缓存是
   `HashMap<String, Arc<CoverImage>>`，按数量 × 1 MiB 估算。
6. **体积**：`cargo bloat --release -p fb-app`；随包字体约 17 MB，属于已知常量。

## 现状与瓶颈

### 主线程上的工作

- **节奏**：窗口壳每 200 ms 轮询一次后台事件并把模型推给界面；静态部分（曲目/专辑/播放列表/封面）
  只在 snapshot 或封面变化时重建。`playback_view` 仍线性查找当前曲目。
- **同步 SQLite 调用**：播放列表操作、评分、标签编辑和 `reload_snapshot` 在 GUI 线程执行。库在 10k
  规模通常低于一帧，但机械盘、WAL 检查点或标签写回会直接卡界面。
- **封面**：`refresh_covers` 在 `fb-covers` 线程读库、解码并缩到 512 px，分批送回；缓存只增不删，
  500 张约占 500 MiB。
- **搜索**：客户端过滤，对全库 title/artist/album 做 `to_lowercase()` 再 `contains`。
- **虚拟化**：专辑网格和曲目列表使用 GPUI `uniform_list`，只构建可见行。

### 剩余优化项（先实测再做）

1. 封面缓存加 LRU 或存 256 px 缩略图，这是内存目标的主要风险。
2. 模型重建时预先生成小写搜索字段。
3. 播放列表写操作和标签编辑移到后台线程。
4. 扫描按 2–4 线程并行解析标签。
5. EQ 为中性设置时跳过 `EqSource`。
6. 远程缓存断点续传与硬配额。

### EQ 重建间隙

`fb-audio` 的 worker 收到 `SetEq` 后：`player.stop()` → `clear()` → `open_file()` 重新打开当前文件 →
`append(EqSource::new(..))` → `try_seek(原位置)`。间隙来自重新打开 + 解码 + seek；本地文件通常
几十毫秒，网络盘/大文件更久。UI 已经做了“拖动时只记脏、指针松开才发送”，所以拖滑块期间不会
连续重建。注意：**远程/电台流不会重建**（无法在流上重开并 seek），参数只影响之后打开的本地文件；
中性设置目前也会包一层 `EqSource`，没有旁路。

### 远程缓存

- 位置：`<data>/cache/remote/<server>/<track-hash>.<ext>`，缓存键与服务器、曲目 ID 绑定。
- 策略：下载期间即可播放 `.part`；完成后改名进入缓存，并按文件 mtime 从旧到新淘汰，上限
  `REMOTE_CACHE_LIMIT = 2 GiB`。这是软上限：正在写入的 `.part` 被跳过；启动时清理一小时以上的
  残留 `.part`。
- 下载、封面请求与浏览/搜索并发执行；切歌会取消不再需要的下载。

## 复测记录模板

发布前把结果记在这里（或链接到 CI artifact）：

| 日期 | 构建 | 素材（曲目/专辑） | 冷扫描 | snapshot | 搜索 p95 | 滚动 p95 | 启动 | RSS |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 待测 | | | | | | | | |
