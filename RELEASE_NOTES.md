foobar2000 风格的音乐播放器。

**支持范围**：Linux（在 KDE 上使用）是主要平台。Windows 和 macOS 是实验性支持：只保证编译、自动化测试和打包通过，没有在真机上验收。安装包没有签名，Windows SmartScreen 和 macOS 首次打开时需要手动放行。

## 这个版本有什么

- **播放**：无缝衔接、输出设备选择与断开恢复、5 段均衡器、ReplayGain。
- **格式**：FLAC、MP3、WAV、OGG、M4A/AAC；安装 ffmpeg 后还支持 Opus、WavPack、APE、Musepack、AIFF。支持 CUE 分轨。
- **媒体库**：多目录、自动监视文件变化、排序、文件夹浏览、批量编辑标签、评分、自动播放列表、M3U。
- **Navidrome / OpenSubsonic**：边下边播、断点续传、整张专辑缓存、可设容量上限。
- **正在播放页**：频谱与同步歌词（同名 .lrc、内嵌标签或 Navidrome）。
- **播放记录**：ListenBrainz 和 Last.fm，断网时先存下，之后补发。
- 网络电台、WASM 插件、托盘、媒体键、全局热键。

已知限制见 README。

## 许可

本项目代码使用 WTFPL v2。第三方组件和字体按各自许可发布，清单见安装包内的 `THIRD_PARTY.md`。其中按 MPL-2.0 发布、未经修改的组件，源码可从以下地址取得：

- Symphonia 0.5：https://github.com/pdeljanov/Symphonia
- option-ext 0.2：https://crates.io/crates/option-ext/0.2.0
- dwrote 0.11（仅 Windows）：https://github.com/servo/dwrote-rs
