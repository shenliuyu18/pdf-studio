# PDF Studio

[![CI](https://github.com/shenliuyu18/pdf-studio/actions/workflows/ci.yml/badge.svg)](https://github.com/shenliuyu18/pdf-studio/actions/workflows/ci.yml)
[![Changelog](https://img.shields.io/badge/keep--a--changelog-1.1.0-orange.svg)](CHANGELOG.md)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
![Platform](https://img.shields.io/badge/platform-Windows-blue)
![Tauri](https://img.shields.io/badge/Tauri-2-24c8db)
![Rust](https://img.shields.io/badge/Rust-pdf--core-orange)

一个**轻量、高效、跨平台**的专业级 PDF 预览与编辑桌面应用。

- **外壳**：Tauri v2（系统 WebView，安装包仅几 MB，启动快）
- **批注与审阅**：支持高亮/下划线/删除线/波浪线/便签/中文自由文本/图形/箭头/云线/墨迹/图章等标准 `/Annot` 批注即时写入，页面点选移动/外观编辑/回复线程/审阅状态，XFDF 导入导出、批注汇总 PDF、PDFium 真压平；左侧真实多级书签大纲树支持增删改与跳转
- **内容真编辑与不可逆脱敏**：「原位改字」物理删除原文字对象后重写中文文本（非白块遮盖）；「对象编辑」支持图像/矢量对象拖拽移动、替换、缩放、旋转、改色、删除与原图提取；高级衬底/平铺水印、`{page}`/`{total}`/`{date}`/`{filename}` 宏页眉页脚、Bates 补零连续编号；「脱敏预览 → 应用脱敏」（预览/框选/关键词）删除文字流 + 擦除图像像素 + 元数据与附件清理
- **全类型表单与设计器**：支持文本/密码/多行、复选框、单选组、下拉框、多选列表、按钮与签名域的创建、画布拖拽交互填写（Tab 顺序、必填校验、重置）与可视化设计器（拖拽移动/手柄缩放/属性编辑/删除/Tab 顺序），全部支持中文外观流且不破坏已有 `/DR` 字体；支持 FDF/XFDF 与 CSV 表单数据导入导出
- **核心引擎**：Rust + `lopdf`（解析/页面重写/批注/加密/水印/元数据/大纲/表单）
- **渲染**：pdf.js（浏览器级成熟渲染，纯前端、无原生渲染依赖）
- **前端**：原生 JS + Vite（无重型框架）
- **界面**：直接对齐本机安装的 Microsoft Office（Fluent 2 彩色外观，实测 `#185abd` 标题栏与 `#e7e9ee` 选项卡栏）——无边框一体标题栏（48px 蓝底白图标、自绘最小化/最大化/关闭三键、拖拽与双击最大化、未保存关闭确认）+ 可自定义快速访问工具栏（QAT）+ 居中 `Alt+Q` 搜索 + 文本式「文件」选项卡与深蓝滑动下划线 + 浮起圆角白色 Ribbon 卡片（左右留边 7px）+ 选项卡行右侧「批注 / 导出 ▾」+ 组右下角对话框启动器 `↘` + 功能区显示选项（完整/仅选项卡/悬停自动隐藏，peek 浮动预览带「固定功能区」按钮）+ 批注「批注格式」上下文选项卡与色板 + 本机样式浅灰侧栏「文件」后台（开始：问候与新建磁贴、最近/已固定列表；新建/打开/信息/保存/另存为/打印/导出/关闭；底部帐户/选项）+ 右键自定义状态栏（页码「第 X 页，共 Y 页」点击跳页、纯 `−`/`+` 缩放）+ 彩色/白色/深灰/黑色/跟随系统主题 + 本机 Word 样式 ScreenTips 悬停提示卡 + 深灰方块 KeyTips + Fluent 对话框与右键菜单 + Fluent 2 动效系统（支持减少动态效果与选项开关）+ 经典/简化功能区切换 + 打开/打印/缩放/裁剪等分裂按钮下拉 + 专业工具多字段表单弹窗与画布拖拽框选 + Office InfoBar 提示条+ 本机 Office 大图标双色 Fluent 配色与 3 行小按钮竖排栈 + 折叠 `^` 位于 Ribbon 右下角 + 窄窗口自适应组折叠（无横向滚动条）
- **PDFium 原生渲染**：内置 PDFium(BSD, Chrome 同源) 渲染页面像素（高保真/复杂矢量/CJK/加密），pdf.js 负责交互/批注/搜索；「视图 → PDFium」可切换
- **PDFium 全文检索/文本抽取**：用 PDFium 精确抽取文本并按页检索（对 CID/CJK 更可靠），搜索框显示命中页并跳转
- **多线程渲染池**：最多 4 个渲染线程并行渲染页面与缩略图，`(doc_id,内容哈希)` 缓存已加载文档，显著提速
- **缩略图磁盘缓存**：按 `(内容哈希,页,尺寸)` 缓存到 `%LOCALAPPDATA%\PDFStudio\thumbcache`，跨会话复用
- **页级懒加载（虚拟化）**：大文档(>30 页)仅渲染可视区域附近页面，滚动到再渲染，可**视页批量并行**并**滚动预热**，首屏更快
- **缓存 LRU 清理**：缩略图缓存超过 500 个时按最旧清理（保留约 75%）
- **PDFium 文本层**：可一键「复制本页文本」（PDFium 精确抽取，CID/CJK 可靠）
- **体积**：前端主包约 443 KB（gzip 约 130 KB），Rust 后端为原生二进制

> 设计取舍：Rust 作为「文档状态的唯一真相源」负责**结构解析/重写、加密、压缩、元数据、大纲、表单**等重活；前端通过 Tauri 命令桥接，用 PDFium 提供高保真像素渲染与 CJK 文本抽取/检索，用 pdf.js 提供交互式查看、文本层、批注定位与加密密码弹窗——既轻量，又兼顾渲染保真度与持续扩展性。

---

- 专业级编辑内核扩展（M1–M6）：工作字节结构撤销/密码工作流、内嵌中文 CID 子集字体与精确文本几何/搜索、全类型标准批注与审阅/XFDF/真书签、PDFium 真内容原位改字与像素级真脱敏、7 类 AcroForm 表单与可视化设计器、OCG 图层/嵌入附件面板与页面组织器（多页拖拽重排/页面框/双页拆分/多文件自动书签合并）、文档并排/像素叠加/文本 LCS 对比与差异报告导出、长度/周长/面积/角度工程测量与比例校准、内置自包含离线 Tesseract OCR（约 4.1MB 纯静态运行时+fast 模型，全文后台任务可取消并写入隐形中文文本层）、高级图像降采样 JPEG 重压缩与大小对比、PDF/A-2b sRGB ICC 规则转换与印前预检报告（规则自检非 ISO 商业认证）、纯 Rust 导出 DOCX/XLSX/PPTX（经本机 Office 原生打开验证）、多格式与图片/TXT/HTML/网页 URL 离线转 PDF（Office COM 隔离实例+纯 Rust 回退、Edge 隔离配置无头打印）、OFD 双向互转与直接打开，PAdES B-B CNG 增量数字签名与验签（RSA 证书，经 OpenSSL 交叉验签）及签名保存保护、QuickJS 隔离沙箱与文档脚本默认阻止、22 步动作向导与可暂停容错批处理。

## ✨ 功能总览

### 预览
- 打开 PDF（原生对话框 / 命令行 `pdf-studio file.pdf`）
- 连续滚动、缩略图侧栏、缩放（放大/缩小/适宽）、翻页、状态栏信息
- 加密 PDF 打开时**弹出密码输入**：支持密码解锁为完整可编辑工作副本、「保护 → 移除密码」一键去密码；取消解锁时仍可用 pdf.js 预览兜底

### 页面编辑（Rust 核心）
- 旋转、删除、上移/下移重排
- 追加合并、**按位置插入**另一个 PDF 的页面
- 按范围提取为新 PDF、**按范围多文件拆分**

### 批注（双模式，Rust 保存）
- 高亮 / 矩形 / 自由画笔 / 文字，颜色·粗细·透明度可调，撤销/重做/清空
- 保存模式二选一：
  - **标准注释（默认）**：写入标准 `/Annots` + 外观流，在其它阅读器里**仍可再编辑**
  - **烧录（固化）**：把批注作为矢量内容写入页面内容流，任何阅读器可见、不可再编辑

### 专业工具（Rust 核心）
- **加密与权限**：AES-256(R6) 加密，设置打开密码 / 所有者密码，细粒度权限（打印/修改/复制/批注/填表/组装）
- **水印**：对角线半透明文字水印（可设透明度/字号/灰阶）
- **裁剪**：按边距裁剪页面（CropBox）
- **优化压缩**：重压缩流 + 清理未引用对象
- **插入页**：把另一 PDF 的页面插入到指定位置
- **专业功能区完整矩阵**：含独立「表单」主选项卡（7 类表单域一键放置、非切换式进入设计器、域属性/删除/Tab 顺序、XFDF/CSV 数据导入导出、必填检查与域清单）、批注管理与交换（XFDF 导入导出、批注汇总、压平、会话批注转存）、替换页面与五种页面框设置、书签管理、周长/角度独立测量入口与图层/附件面板直达
- **Windows 文件关联与单实例**：NSIS 安装自动注册到 HKCU「打开方式」与默认应用候选列表（不抢占当前系统默认 PDF 程序），卸载自动清理；便携运行也可在「文件 → 选项 → Windows 双击打开与文件关联」一键添加或移除。单实例运行，双击第二个 PDF 直接投递到已运行窗口（当前有未保存修改先弹确认）
- **拆分**：按范围拆成多个文件
- **涂黑 / 内容级脱敏**：从内容流**删除**区域内的文字（不可再检索/复制）并叠加不透明黑框
- **表单填充（含外观）**：按字段名填充 AcroForm 文本字段，并生成可见外观流
- **表单设计器**：在页面新增 **文本域 / 复选框域**（Widget + AcroForm + 外观流）
- **测量工具**：画线测量长度，显示 pt 与 mm
- **图层 (OCG)**：新建可选内容图层，可开关的图层文字（在支持的阅读器中可切换显隐）
- **批量处理**：对多个 PDF 批量执行 优化/水印/旋转/加密，批量输出到指定目录
- **元数据**：同时写入 Info 字典与 **XMP 元数据包**
- **书签大纲**：批量写入书签（标题@页码）
- **表单填充**：按字段名填充 AcroForm 文本字段
- **OCR 识别**：识别当前页文字，生成**不可见可搜索文字层**（依赖本机 Tesseract-OCR；自动探测 `chi_sim` 中文语言包，优先用 `chi_sim+eng` 中英文混识，缺失时回退 `eng`）
- **图片印章**：把 PNG/JPG 图片盖章到页面
- **PDF 附件**：把任意文件作为 `/EmbeddedFiles` 嵌入 PDF
- **PDF 包(Portfolio)**：添加 `/Collection` 字典，配合附件形成文件包
- **页眉页脚**：为所有页面添加页眉/页脚与页码
- **内容编辑**：编辑文字（覆盖原区域并写入新文字）、插入文字、白块遮盖（内容级写入页面）
- **真正的文本编辑**：解析页面文本对象（字体/字号/坐标），**选中原文原地改写**
- **CID/嵌入字体编辑 + 重排**：通过 `/ToUnicode` 反向映射解码并重新编码 CID 文本；改动长度后**同段落启发式平移**（同基线后续文本右移）
- **段落级重排**：按列宽对改写后的行**自动换行重排**（Helvetica 重新排版，溢出流到下方新行）
- **图片内容编辑**：识别页面图片对象，选中后**替换图片**或**平移图片**（原地修改 XObject / CTM）
- **矢量/表格编辑**：识别线条/矩形路径（表格即多条线/矩形），支持**删除 / 改色 / 平移**
- **PDF/A 自检**：检查 XMP/OutputIntent/pdfaid/加密等合规项并给出结论
- **可见签名**：在页面写入签名文字（配合「数字签署」生成 .sig 完整性签名）
- **文档对比**：与另一 PDF 逐页做文本差异比对（相似度 + 增删行）
- **打印**：高分辨率渲染后调用系统打印
- **插入空白页 / 导出文本**：页面组织与文本导出
- **PDF/A 预处理**：写入 `pdfaid:part=2, conformance=B` 标识 + sRGB OutputIntent（**非认证**）
- **数字签署 / 验签**：RSA-2048 / SHA-256 **分离式签名**（`.sig`，自包含公钥，离线校验篡改与来源）

---

## 🏗 架构

```
Tauri 窗口 (WebView)
 ├─ 前端 (原生 JS + pdf.js + Vite)
 │    · pdf.js 渲染页面/缩略图；加密文件弹密码
 │    · Canvas 叠加层绘制批注(PDF 点坐标)
 │    · 工具栏 + 专业工具栏 → invoke(command)
 └─ Rust 命令层 (src-tauri/src/main.rs)
      · 以「PDF 字节」为唯一文档状态；每次编辑: 加载→引擎处理→回写字节
         └─ pdf-core (纯 Rust 库, crates/pdf-core)
              ├─ ops.rs      旋转/删除/重排/抽取/合并
              ├─ annotate.rs 批注 → 标准 /Annots(含外观流) 或 烧录内容流
              ├─ encrypt.rs  AES-256 加密与权限
              ├─ pro.rs      水印/裁剪/优化/插入/拆分/涂黑/XMP/大纲/表单
              └─ lib.rs      info / 文本提取 / 元数据 / 序列化
```

### 目录结构
```
pdf-studio/
├─ crates/pdf-core/          # ★ Rust 核心引擎（纯库，可独立测试）
│  ├─ src/{lib,ops,annotate,encrypt,pro,sign,textedit,imgedit,shapedit}.rs
│  ├─ tests/e2e.rs           # 端到端测试
│  └─ examples/{make_sample,enc_dbg}.rs
├─ src-tauri/                # Tauri 外壳（src/main.rs 命令层）
├─ src/{main.js,style.css}   # 前端
├─ index.html / vite.config.js / package.json
├─ scripts/verify_enc.mjs    # 用 pdf.js 独立校验加密文件
├─ samples/sample.pdf        # 示例文档
└─ dist/                     # 前端构建产物（内嵌进二进制）
```

---

## 🚀 快速开始

### 环境
- Windows 10/11、Node.js 20+（与 CI / CONTRIBUTING 一致）、npm、Rust stable（`rustup`）；平台 WebView（Win10/11 自带 WebView2）
- OCR 为可选能力：需另装 Tesseract-OCR 并加入 `PATH`（应用安装包不捆绑 Tesseract）

### 开发 / 打包
```powershell
npm install
npm run tauri:dev        # 开发热更新
npm run tauri:build      # 打包安装包(NSIS: setup.exe)
```

### 直接用已构建程序
```powershell
.\target\debug\pdf-studio.exe .\samples\sample.pdf
```

### 测试与校验
```powershell
cargo test -p pdf-core --all-targets    # pdf-core：45 单元 + 1 端到端
cargo test -p pdf-studio --bins         # Tauri 侧单元测试（OCR 语言包探测/回退顺序等）
npm run build                           # 前端构建
node scripts/check-changelog.mjs        # CHANGELOG 结构校验
cargo run  -p pdf-core --example make_sample   # 重新生成示例
# 加密文件独立校验（pdf.js 权威验证）：
node scripts/verify_enc.mjs 某加密文件.pdf user     # → ok:true
node scripts/verify_enc.mjs 某加密文件.pdf wrongpw   # → PasswordException
```

---

## 🔌 前后端命令桥接（Tauri `invoke`）

| 命令 | 说明 |
|------|------|
| `open_document {path}` | 打开 PDF，返回 `{doc_id, info, base64}` |
| `rotate_pages / delete_pages / reorder_pages` | 页面旋转/删除/重排，返回新文档 base64 |
| `merge_document {docId, otherPath}` | 追加合并 |
| `insert_document {docId, otherPath, position}` | 按位置插入 |
| `extract_pages_to {docId, keep, savePath}` | 导出指定页 |
| `split_to {docId, ranges, dir, prefix}` | 按范围拆分多文件 |
| `watermark {docId, text, opacity, fontSize, gray}` | 水印 |
| `crop_pages {docId, pages, left, bottom, right, top}` | 裁剪 |
| `optimize {docId}` | 压缩优化 |
| `redact {docId, page, rects}` | 视觉涂黑遮盖 |
| `redact_content {docId, page, rects}` | 内容级脱敏（删除文字+黑框） |
| `set_metadata_xmp {docId, title, author, subject, keywords}` | 元数据+XMP |
| `add_outline {docId, items:[[title,page],...]}` | 书签 |
| `fill_form {docId, values}` | 表单填充 |
| `ocr_page {docId, page, pngBase64, imgW, imgH}` | OCR 当前页 → 可搜索文字层 |
| `add_image_stamp {docId, page, imageBase64, x, y, w, h}` | 图片印章 |
| `prep_pdfa {docId, title}` | PDF/A 预处理（非认证） |
| `sign_document {docId, sigPath, signer}` | 生成 .sig 数字签名 |
| `verify_document {docId, sigPath}` | 校验数字签名 |
| `read_file_base64 {path}` | 读取本地文件为 base64（图片印章等） |
| `get_text {docId}` | 逐页文本提取 |
| `save_document_ex {docId, opts}` | 保存；`opts = {path, annots, flatten, encrypt?, meta?}` |
| `startup_file` | 命令行传入的 PDF 路径 |

> 上表为常用命令节选；完整命令（含 PDFium 像素渲染/全文检索、文本/图片/矢量原位编辑、图层、表单域创建、批量处理等）以 `src-tauri/src/main.rs` 中的 `tauri::generate_handler!` 为准。

批注对象（PDF 点坐标，原点左下，y 向上）：
`{ page, kind:"highlight|rect|ellipse|line|ink|text", color:[r,g,b], opacity, line_width, rect?:[x,y,w,h], line?:[x1,y1,x2,y2], points?:[[x,y]..], text?, pos?:[x,y], font_size? }`

---

## ✅ 验证情况

- `cargo test -p pdf-core --all-targets`：**45 个单元测试 + 1 个端到端测试全部通过**（覆盖信息/文本/旋转/删除/重排/抽取/合并/水印/裁剪/优化/插入/拆分/内容级脱敏/表单外观/XMP/大纲/加密/标准批注外观流/图片印章/OCR文字层/PDF-A/签名与篡改检测）。
- `cargo test -p pdf-studio --bins`：Tauri 侧单元测试（OCR 语言包目录选择与回退顺序）通过。
- 前端 `vite build` 成功。
- **实际启动应用并用示例 PDF 截图核对**：三行工具栏、缩略图、正文渲染、专业工具栏、页码与状态栏均正常，无报错。
- **加密文件用 pdf.js 独立验证**：正确密码可解密出正文，错误/无密码均被拒（AES-256 真实有效）。
- **Git 门禁**：`main` 分支保护强制要求 4 项检查全绿后方可合并（`Rust core tests`、`Frontend build`、`Tauri check (Windows)`、`Validate changelog`），变更日志检查为 fail-closed。

## 📌 已知限制（诚实边界）

1. **加密文档保存后的密码策略**：加密 PDF 已支持「输入密码 → PDFium 解密导出无密码工作字节」进入完整编辑链路（M1 已打通）。注意解锁后若直接「保存」覆盖原位置会写出无密码文件（界面 InfoBar 已明确提示）；需保留或重设密码请使用「保护 → 加密保存」。
2. **数字签名非 PAdES**：采用「自包含 RSA-2048/SHA-256 分离式签名」（`.sig`，内嵌公钥，离线校验完整性与签名密钥），**不嵌入 PDF 内部 `/Sig` 字段，也不是 X.509/PAdES 证书链签名**，因此 Acrobat 不会显示“受信签名”标识。如需内嵌证书签名，需接入 PKCS#12 + CMS `/Sig`+ByteRange 方案。
3. **OCR 外部依赖**：依赖本机安装 Tesseract-OCR 并加入 `PATH`，安装包不捆绑 OCR 程序与语言包。中文识别要求本机 `tessdata` 中同时存在 `chi_sim.traineddata` 和 `eng.traineddata`；探测顺序为：`%LOCALAPPDATA%\PDFStudio\tessdata` → `TESSDATA_PREFIX`（含其下 `tessdata` 子目录）→ `PATH` 中 Tesseract 可执行文件同级及上级 tessdata 目录 → 常见系统安装目录 → Tesseract 默认搜索路径。全部不可用则回退 `eng`。
4. **PDF/A 非严格合规**：目前只做「预处理」（写 `pdfaid` 标识 + sRGB OutputIntent）与结构自检，**未做字体全量嵌入/ICC 色彩空间等严格认证**，不要把预处理后文件当作已通过 PDF/A 认证的归档件。
5. **中文与 Unicode 文本写入已支持（M2 已解决）**：水印、页眉页脚、新增/覆盖文字、图层文字、文本批注与 OCR 文字层已统一使用内嵌 SIL OFL Noto Sans SC 的按用字二次子集 CID 字体（FontFile2 + ToUnicode），中文不再变 `?` 且可正常复制/检索；支持选择宋体/微软雅黑等系统字体（自动尊重 `fsType` 嵌入限制）与生僻字系统字体回退。`pdf_core::extract_text` 亦已支持 ToUnicode 解码中文。原文真原位内容流改写（非白块遮盖）仍按路线图在 M4 升级。
6. **专业工具坐标输入方式已升级**：涂黑、裁剪、图片印章、插入文字、可见签名与表单域创建已支持画布拖拽框选/单击点选，其余工具使用多字段表单弹窗（可实时校验并在弹窗内一键切换画布框选）；批量书签与表单填充仍保留按行文本格式输入以便快速批量录入
7. **压缩与表单复杂度**：`optimize` 仅做流重压缩（FlateDecode）与未引用对象清理，**不做图片降分辨率/重采样**；表单支持文本域填充（含外观流）与基础文本域/复选框创建，复杂控件（单选组联动、下拉列表等）的创建与外观重绘尚未覆盖。

## 🗺 路线图

早期 v0.3 / v0.4 / v1.0 中的图片印章、文档对比、OCR、批量处理、内容级脱敏、表单域创建、页级虚拟化等**均已在当前版本落地**，不再作为未来里程碑重复列出。

- **近期候选（v0.2.x）**：
  - 专业级 PDF 编辑器能力矩阵对齐（设计规格见 `docs/superpowers/specs/2026-12-29-pro-pdf-editor-design.md`）：已完成 M1 密码解锁与权威编辑状态地基，持续推进中文 CID 排版、批注审阅、真脱敏、全表单、比较、自包含 OCR、离线 Office/OFD 互转、PAdES 数字签名、PDF JS 沙箱与动作向导；
  - 新增文字流的中文字体嵌入（替代 Helvetica 非 ASCII 替换为 `?`）；
  - 图片重采样压缩、`build.yml` 构建产物手动验证与首个 Release 发布。
- **中长期（视需求与决策调整）**：
  - 如需 Acrobat 受信签名：实现内嵌 PKCS#12 + CMS `/Sig`+ByteRange（PAdES）签名；
  - 严格 PDF/A 合规（字体/ICC 嵌入）与插件扩展机制。

## 📜 许可
MIT
