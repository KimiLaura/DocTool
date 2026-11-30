# DocTool

以**主文件（范本）**为准，复制**副文件**，并把两者所有不同之处用颜色标出来。
支持两两比对：`docx ↔ docx`、`xlsx ↔ xlsx`、`pdf ↔ pdf`。

```
主文件（范本） ──┐
                ├── 比对 ──> 副文件的副本（差异已着色）+ Markdown 差异报告
副文件 ─────────┘
```

## 特性

- **输出是副文件的副本**，原有版式、图片、样式、页眉页脚全部保留，不会丢内容。
- 差异处同时加 **底纹 + 字体颜色**（可只选一种），颜色可自定义。
- 颜色区分：
  - 两边都有但内容不同 → `--color`（默认红色）
  - 仅主文件有（副文件缺失）→ `--missing-color`（默认绿色）
  - 仅副文件有（副文件多出来）→ 也用 `--color` 标记
- 生成一份 **Markdown 差异报告**，逐条列出位置、主文件内容、副文件内容。
- 词元级对比：只标出真正变化的字/词（`--granularity block` 可改为整段标记）。

## 安装

需要 Rust（stable）与 MSVC 工具链：

```powershell
cargo build --release
# 可执行文件：target\release\doctool.exe
```

## 用法

```powershell
# 最简用法：输出 <副文件名>_marked.<扩展名>
doctool --master 范本.docx --secondary 待改.docx

# 指定输出与颜色
doctool --master 范本.pdf --secondary 待改.pdf -o 待改_已标记.pdf --color red --missing-color green

# 只改字体颜色（不加底纹）
doctool --master a.xlsx --secondary b.xlsx --style font

# 整段标记，而不是逐词标记
doctool --master a.docx --secondary b.docx --granularity block

# 不插入“仅主文件有”的提示、不生成报告
doctool --master a.docx --secondary b.docx --no-insert-missing --no-report
```

### 参数

| 参数 | 说明 |
|---|---|
| `--master <路径>` | 主文件（范本），必填 |
| `--secondary <路径>` | 副文件（输出它的副本），必填 |
| `-o, --output <路径>` | 输出路径，默认 `<副文件名>_marked.<扩展名>` |
| `--color <颜色>` | 差异颜色：`red` `green` `blue` `yellow` `orange` `purple` `magenta` `cyan` `gray`，默认 `red` |
| `--missing-color <颜色>` | “仅主文件有”提示颜色，默认 `green` |
| `--style <方式>` | `highlight`（底纹）/ `font`（字体色）/ `both`（默认） |
| `--granularity <粒度>` | `token`（默认，逐词）/ `block`（整段） |
| `--no-insert-missing` | 不插入“仅主文件有”的提示 |
| `--no-report` | 不生成 Markdown 报告 |
| `--report <路径>` | 指定报告路径，默认 `<输出名>.report.md` |

## 各格式的处理方式

### Word（.docx）

- 按段落（`w:p`）对齐，段内做词元级比对。
- 把段落里的 `w:t` 拆成若干 run，只给发生变化的 run 加
  `<w:highlight>` / `<w:color>`。
- 只在**副文件副本**上改 `word/document.xml`，其他部件原样复制；
  属性前缀（`w:val`、`xml:space` 等）原样保留。
- 仅主文件有的段落会在对应位置插入一段绿色斜体的
  `【仅主文件有】…` 提示（可用 `--no-insert-missing` 关闭）。
- 文本框等嵌套段落不参与着色，但其中的文字仍参与比对。

### Excel（.xlsx）

- 按工作表名配对，逐个单元格比较值和公式结果。
- 变化的单元格加**字体颜色 + 浅色底纹**。
- 仅主文件有的单元格会加批注 `【仅主文件有】原值`。
- 仅副文件有的单元格直接标色；仅某一边有的工作表会写进报告。

### PDF

- 解析内容流，估算每段文字的位置与大小，按行对齐比对。
- 差异处叠加 PDF 原生 `Highlight` 注释，可在阅读器里直接删除；
  副文件多出的整页加方框注释。
- 仅主文件有的行会在页面右上角加一个便签（Text 注释），
  汇总本页缺失内容。
- 说明：PDF 没有段落/字符级别的可靠坐标，高亮位置是根据字体大小和
  文本推进量估算的，个别复杂排版（竖排、旋转文字、多栏、扫描件）
  可能出现高亮偏移或无法提取文字；扫描版 PDF 需要先做 OCR。

## 退出码

- `0`：成功
- 非 `0`：参数错误、文件无法读取、格式不支持等

## 开发

```powershell
cargo test          # 单元测试 + 三种格式的端到端测试
```

代码结构：

| 文件 | 职责 |
|---|---|
| `src/main.rs` | 命令行入口（clap） |
| `src/lib.rs` | 格式识别与分发 |
| `src/diff.rs` | 块对齐、词元级 diff |
| `src/color.rs` | 颜色与样式 |
| `src/report.rs` | Markdown 报告 |
| `src/docx.rs` | Word 处理 |
| `src/xlsx.rs` | Excel 处理 |
| `src/pdf.rs` | PDF 处理 |
| `src/xml.rs` | 保留前缀的极简 XML 树 |
