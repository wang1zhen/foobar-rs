# 随包字体与许可

两款字体都用 `include_bytes!` 编进二进制，均为未修改字形的 Regular，许可为 SIL Open Font License 1.1。

| 文件 | 用途 | 版本与来源 | 许可文本 |
| --- | --- | --- | --- |
| `NotoSans-Regular.ttf` | 西文、数字、西文标点 | 2.015，[notofonts/latin-greek-cyrillic](https://github.com/notofonts/latin-greek-cyrillic) | `OFL-NotoSans.txt` |
| `NotoSansCJKsc-Regular.otf` | Noto Sans 没有的字：中文、假名、韩文、符号 | 2.004，[notofonts/noto-cjk](https://github.com/notofonts/noto-cjk)；从 `NotoSansCJK-Regular.ttc` 取出 `Noto Sans CJK SC` | `OFL-NotoSansCJK.txt` |

## 说明

- 主字体是 `Noto Sans`，`Noto Sans CJK SC` 作为显式回退（见 `crates/fb-ui/src/gpui_view/theme.rs`）。
- 汉字统一用简体中文字形，日文曲名里的汉字也是如此。
- 中文引号、省略号在 Noto Sans 里也有，因此显示为西文宽度。
- **Windows/macOS**：GPUI 在这两个平台只从系统已安装的字体里找回退字体，用不到随包的 CJK 字体；
  没有安装 Noto Sans CJK SC 时，中文由系统字体（如微软雅黑、苹方）显示。
- emoji 没有随包字体，使用系统字体。
