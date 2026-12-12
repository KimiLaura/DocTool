# BetterWMF (Rust)

把 AutoCAD 复制出来的 EMF 变清晰：**加粗文字**、**加粗线条**、**白线/白字转黑**、**控制粘贴尺寸**，然后粘贴到 Word / WPS 里不再发虚、不再细如发丝。

这是 BetterWMF 的现代重写版：直接解析并改写 EMF 记录（MS-EMF），不经过 GDI+ 重新录制，所以不会把矢量文字变成位图。

## 功能

- **文字加粗**：改写 `EMR_EXTCREATEFONTINDIRECTW` 的 `lfWeight`。`text_weight` 是**字重下限**：已经更粗的字体保持不变，所以 400 等于"不加粗"。
- **线条加粗（按纸面毫米）**：最小/最大线宽按**最终粘贴尺寸**换算；会自动跟踪映射模式、窗口/视口范围和世界变换，换算到每支画笔实际使用的坐标系。
- **按颜色设线宽**：像 CTB 打印样式表一样，给每种颜色指定毫米线宽。
- **画笔修正**：1px cosmetic 画笔加宽时自动转成 geometric（否则播放时画笔创建失败）；`CreatePen` 虚线加宽时改写为 `ExtCreatePen`，**保留中心线、虚线线型**；空画笔不动。
- **颜色修正**：白线/白字/白色填充图案转黑；黑色背景色转白；可选**单色模式**（所有线条、文字转黑，相当于 monochrome.ctb）。
- **粘贴尺寸**：固定粘贴宽度（默认 160 mm），内容整体缩放，不会缩在角落或被裁掉。
- **自动裁空白**：AutoCAD 的 EMF 常常带着整张图框/纸张的 `rclFrame`，粘贴后四周一片白。现在会先渲染一次，找到真正的图形范围，裁掉四周空白，再按 160 mm 铺满（可在托盘菜单关闭）。
- **剪贴板守护进程**：复制后自动处理；托盘菜单可切换粗细、诊断、撤销（恢复**完整**原始剪贴板，可以再粘回 CAD）。
- **诊断工具**：`emfdump` 告诉你是 TrueType 文字还是 SHX 笔画、是不是位图 EMF、有没有 EMF+、用了什么坐标变换。

## 构建

需要 Rust 1.88+（Windows）。

```powershell
cargo build --release
```

产物：

| 程序 | 作用 |
| --- | --- |
| `target\release\betterwmf.exe` | 托盘守护进程（复制后自动处理） |
| `target\release\emfdump.exe` | 诊断 EMF（文件或剪贴板） |
| `target\release\emfopt.exe` | 命令行处理 EMF（文件或剪贴板） |

仓库里的 `.cargo/config.toml` 已开启 **静态 CRT**（`+crt-static`），所以这三个 exe 是**完全独立**的：不依赖 VC++ 运行库（`VCRUNTIME140.dll` / `MSVCP140.dll`），只依赖 Windows 自带的系统 DLL（kernel32、user32、gdi32、shell32 等）。复制到干净的 Windows 10/11 机器上即可直接运行。

## 安装与便携版

**不需要安装。** `betterwmf.exe` 是单个可执行文件，复制到任意文件夹双击就能进托盘；`emfdump.exe` / `emfopt.exe` 也是绿色程序。

默认设置和日志放在 `%APPDATA%\BetterWmf\`（换用户、换电脑时不会丢配置）。如果想要**完全便携**（配置和日志跟 exe 走，适合放 U 盘）：

- 在 `betterwmf.exe` 旁边新建一个空文件 `betterwmf.portable`，或
- 启动时加参数 `betterwmf.exe --portable`

之后 `config.json`、`betterwmf.log`、`last-dump.txt` 都会写到 exe 所在目录。

> 开机自启尚未内置：把 `betterwmf.exe`（需要便携模式就加 `--portable`）的快捷方式放进 `shell:startup` 即可。

## 先诊断：文字为什么细？

在 AutoCAD 里选中图形 `Ctrl+C`，然后：

```powershell
target\release\emfdump.exe --out report.txt
notepad report.txt
```

重点看：

```text
-- text --
mode: TrueType | stroke (SHX-like) | mixed | none   ... glyph-sized: N
  font #1  face=宋体  height=-35  weight=400  quality=0

-- mapping --
transform: none | uniform, 0.1000 device px per logical unit | mixed
```

- `mode: TrueType`：文字是真正的字体，**加字重最有效**。
- `mode: stroke`：文字是 SHX 笔画（大量字形大小的短折线），加粗画笔才有效（`--min-line-mm`）。
- `mode: mixed`：两种都有，先加字重再加线宽。
- `transform: mixed`：同一支画笔在不同缩放下使用，毫米线宽对它无效，改用 `--line-scale`。
- `-- raster --` 里 `max coverage` 很大（> 50%）：复制出来的是位图，**任何后处理都救不回来**（见“已知限制”）。不带位图的 `BitBlt` 只是颜色填充，单独计为 `pattern fills`，不算位图。

加 `--list` 可以列出每条记录；加 `--json` 输出机器可读结果。

> PowerShell 里中文可能显示成乱码（代码页问题）。用 `--out report.txt` 写到文件再打开即可。

## 处理当前剪贴板

```powershell
# 加粗文字 + 0.2mm 最小线宽，写回剪贴板
target\release\emfopt.exe --write-back --text-weight 700 --min-line-mm 0.2
```

然后到 Word / WPS 里 `Ctrl+V`。

常用参数：

```text
--text-weight 700          字重下限 100..1000（400 标准，600 半粗，700 粗体）
--text-scale 1.2           按倍数放大原字重（先放大，再套下限）
--text-quality cleartype   设置 lfQuality（default/draft/proof/antialiased/cleartype）
--text-face 宋体            强制替换字体
--line-scale 1.5           所有线宽乘 1.5（纸面效果）
--min-line-mm 0.2          纸面线宽至少 0.2 mm（推荐，解决细线）
--max-line-mm 0.5          纸面线宽上限
--color-line-mm FF0000=0.35   红色线 0.35 mm（可重复，颜色为 RRGGBB）
--monochrome               所有线条和文字转黑
--force-geometric          cosmetic 画笔即使不加宽也转成 geometric
--frame-width-mm 160       粘贴宽度 160 mm（等比缩放）
--trim-blank               裁剪四周空白后，再按 --frame-width-mm 缩放
--trim-margin-mm 1         裁剪时四周保留的空白（毫米，默认 1.0）
--strip-emf-plus           删除 EMF+ 注释，强制走普通 GDI 回退
--keep-native              写回剪贴板时保留 CAD 自己的格式（实验）
--preview out.png          渲染处理结果
--compare cmp.png          原图 | 结果 左右对比
--dump                     处理前先打印诊断
--quiet                    不打印 JSON 报告
```

从剪贴板读入时，必须指定 `--write-back`、`-o`、`--preview` 或 `--compare` 之一，否则什么都不会保存，程序会直接报错提示。

处理文件：

```powershell
target\release\emfopt.exe drawing.emf --text-weight 700 --min-line-mm 0.2 --compare cmp.png
# 生成 drawing.better.emf 和左右对比图
```

## 托盘守护进程

```powershell
target\release\betterwmf.exe
```

- 复制 EMF 后自动处理（默认只处理 CAD 复制的：AutoCAD、中望、浩辰、BricsCAD，可配置）。复制后会稍等约 0.1 秒再读剪贴板，剪贴板被占用时自动重试。
- 托盘右键菜单：
  - 暂停 / 启用自动处理
  - 处理当前剪贴板（默认 `Ctrl+Shift+B`，可在设置里改）
  - 诊断当前剪贴板（打开 `last-dump.txt`）
  - 撤销上一次处理（恢复完整原始剪贴板，可以再粘回 CAD）
  - 文字加粗：关闭 400 / 半粗 600 / 粗 700 / 特粗 800
  - 只处理 CAD 复制的内容
  - 自动裁掉空白边（默认开）
  - 保留 CAD 原生格式（实验）
  - 打开设置文件 / 重新加载设置 / 打开日志
- 手动处理、出错、快捷键冲突、设置文件有误时会弹出托盘通知。
- Explorer 重启后托盘图标会自动恢复。
- 日志：`%APPDATA%\BetterWmf\betterwmf.log`（本地时间，超过 1 MB 自动轮换为 `.log.1`）。便携模式下日志在 exe 旁边。

## 配置文件

路径：`%APPDATA%\BetterWmf\config.json`（首次保存时生成，缺的字段用默认值）。便携模式（见上）下是 exe 旁边的 `config.json`。

```json
{
  "enabled": true,
  "only_autocad": true,
  "source_processes": ["acad", "zwcad", "gcad", "bricscad"],
  "text_weight": 600,
  "text_scale": 1.0,
  "text_face": null,
  "line_scale": 1.0,
  "min_line_mm": 0.18,
  "max_line_mm": 0.0,
  "color_line_mm": { "#FF0000": 0.35, "#00FFFF": 0.13 },
  "white_to_black": true,
  "white_threshold": 250,
  "monochrome": false,
  "background_white": true,
  "strip_emf_plus": false,
  "frame_width_mm": 160.0,
  "trim_blank": true,
  "trim_margin_mm": 1.0,
  "keep_formats": "emf_only",
  "hotkey": "Ctrl+Shift+B",
  "notify": true,
  "notify_auto": false,
  "debounce_ms": 120
}
```

- `source_processes`：进程名前缀，`acad` 同时匹配 `acad.exe` 和 `acadlt.exe`。
- `trim_blank`：处理时先按 2048 px 渲染一遍，裁掉四周纯白区域，再把裁出来的图形按 `frame_width_mm` 缩放。这样粘贴后不会出现大片空白。位图 EMF 和整张都是白的图会跳过。
- `trim_margin_mm`：裁剪后四周保留的空白，默认 1 mm；想更紧凑可以设 0。
- `keep_formats`：`emf_only` 只留处理后的 EMF（Word 粘贴为图片）；`native` 额外保留 CAD 私有格式，方便粘回 CAD（实验，个别程序可能优先用这些格式）。
- `hotkey`：`Ctrl`/`Shift`/`Alt`/`Win` + `A-Z`、`0-9`、`F1-F24`。
- 设置文件写错（JSON 语法错误）时，程序用默认设置运行并提示，**不会覆盖你的文件**；修好后点“重新加载设置”。

## 推荐配置（文字粗细问题）

1. 先跑 `emfdump`，确认 `mode`。
2. **TrueType**：`text_weight = 700`，`frame_width_mm = 160`。
3. **Stroke / Mixed**：`text_weight = 700`，`min_line_mm = 0.22`；如果报告里 `transform: mixed`，再加 `line_scale = 1.4`。
4. 粘贴后仍偏细：把 `text_weight` 提到 800，或 `min_line_mm` 提到 0.3。
5. 线条太粗：设置 `max_line_mm = 0.35`。
6. 彩色线在白纸上看不清：`monochrome = true`，或用 `color_line_mm` 给每种颜色定线宽。

## 工作原理

1. 从剪贴板读取 `CF_ENHMETAFILE`，同时保存完整剪贴板快照（用于撤销）。
2. 解析 `ENHMETAHEADER` 和所有记录（`emf-core`）。
3. 粘贴尺寸：`rclFrame` 与 `szlMillimeters`/`szlMicrometers` **同比例缩放**，frame 覆盖的设备像素不变，内容整体缩放。
4. 回放映射状态（`SETMAPMODE`、窗口/视口范围、世界变换、`SAVEDC`/`RESTOREDC`），得到每支画笔绘图时“设备像素 / 逻辑单位”的比例，把纸面毫米换算成逻辑线宽。
5. 改写：
   - `EMR_EXTCREATEFONTINDIRECTW`：`lfWeight` / `lfQuality` / `lfFaceName`
   - `EMR_EXTCREATEPEN`：线宽、cosmetic → geometric、虚线用平头端点
   - `EMR_CREATEPEN`：需要加宽时改写为 `EMR_EXTCREATEPEN`（保留线型）
   - `EMR_SETTEXTCOLOR` / 画笔 / 阴影线画刷颜色：白 → 黑（或单色模式全部 → 黑）
   - `EMR_SETBKCOLOR`：黑 → 白
   - 调色板（`SETPALETTEENTRIES` / `CREATEPALETTE`）：白 → 黑
   - 可选删除 `EMR_GDICOMMENT` 中的 EMF+ 记录
6. 裁剪空白：用 GDI 把处理后的 EMF 渲染到 2048 px 宽的位图，扫描非白像素得到图形范围，把 `rclFrame` 收缩到该范围（加 `trim_margin_mm` 边距），再按目标宽度放大；几何画笔线宽按放大倍数反算，保证纸面毫米数不变。
7. 重新计算 `nBytes` / `nRecords`，写回 `CF_ENHMETAFILE`，并设置私有剪贴板格式标记和序列号，防止重复处理。

## 已知限制

- **位图 EMF**：如果 AutoCAD 复制的是光栅图（`EMR_STRETCHDIBITS` 覆盖大部分区域），后处理无法恢复清晰度。解决：AutoCAD 里关闭硬件加速、用 `WMFOUT` / 打印成 EMF。
- **SHX 笔画**：笔画是几何线，只能按线宽近似加粗。同一支画笔在不同缩放下使用时，毫米线宽会跳过（报告里有提示），只能用 `line_scale`。
- **系统默认画笔**：直接使用 stock pen（未创建画笔）的图元无法加粗，诊断报告会给出数量。
- **宋体类字体**：没有真粗体的字体，`lfWeight` 加粗靠系统模拟，效果有限。
- **只改写 `CF_ENHMETAFILE`**：如果粘贴后完全没变化，试“选择性粘贴 → 图片（增强型图元文件）”。
- **EMF+**：部分 Office 版本优先使用 EMF+ 记录。若改写 GDI 部分无效，开 `strip_emf_plus`。
- **自动裁空白**：靠 GDI 回放找图形范围。如果图形只有 EMF+ 记录（普通 GDI 回放是空的），裁空白会跳过，报告里会有“未裁剪空白”的提示；这种情况先开 `strip_emf_plus`。如果图形本身有深色背景（不是白纸），也不会裁。
- 默认 `keep_formats = emf_only` 会清空剪贴板其他格式（这样 Word 才会粘贴图片而不是嵌入 CAD 对象）；需要再粘回 CAD 时用托盘“撤销”。

## 开发

```powershell
cargo fmt --all
cargo clippy --all-targets
cargo test
cargo build
```

工作区结构：

```text
crates/
  emf-core/    纯 Rust EMF 解析、诊断、改写（可跨平台测试）
    src/header.rs       头部、粘贴尺寸缩放、px/mm
    src/reader.rs       记录读写
    src/records.rs      记录类型、画笔/画刷常量
    src/mapping.rs      坐标变换回放、每支画笔的缩放比例
    src/diagnostics.rs  诊断报告
    src/optimize.rs     改写
    tests/roundtrip.rs  单元测试 + 随机损坏输入测试
  betterwmf/   Windows 剪贴板、托盘、CLI、PNG 预览
    src/clipboard.rs    剪贴板读写、快照与恢复
    src/config.rs       配置、快捷键解析、日志
    src/daemon.rs       托盘守护进程
    src/render.rs       GDI 渲染预览/对比图
    src/bin/emfdump.rs
    src/bin/emfopt.rs
```

生成测试 EMF：

```powershell
powershell -ExecutionPolicy Bypass -File scripts\make-sample.ps1
target\debug\emfdump.exe samples\sample.emf
target\debug\emfopt.exe samples\sample.emf --frame-width-mm 160 --min-line-mm 0.3 --compare cmp.png
```

## 路线图

- [x] 按世界变换精确换算毫米 → 逻辑单位（SHX 线宽）
- [x] 按颜色设置线宽、单色模式
- [x] 撤销时恢复完整剪贴板
- [ ] 支持 `CF_METAFILEPICT`（WMF）同步改写
- [ ] 文字描边加粗（`STROKEANDFILLPATH`，不依赖字体是否有粗体）
- [ ] 批量处理 / 拖放文件
- [x] 便携模式（配置/日志跟随 exe）
- [ ] 安装包与开机自启
- [ ] 针对真实 AutoCAD EMF 的回归样本
