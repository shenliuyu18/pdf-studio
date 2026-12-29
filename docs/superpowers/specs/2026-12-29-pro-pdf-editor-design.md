# PDF Studio 专业级 PDF 编辑器对齐设计规格（方案一）

> 状态：已于 2026-12-29 获用户批准（路线图选项 C 范围 + 方案一架构 + 连续执行不逐批请示）。
> 对标基准：本机安装的 Foxit PDF Editor 2026.1.2.36547（`C:\Program Files\Foxit Software\Foxit PDF Editor\FoxitPDFEditor.exe`，其中文功能名与分组可从同目录 `Lang/zh-CN/*lang_zh-CN.xml`（UTF-8）提取，必要时 DPI 感知抓屏核对）；交互习惯兼顾 Adobe Acrobat 用户。界面外壳继续对齐本机 Microsoft Office 16.0.17932（Fluent 2 Colorful）。

## 1. 目标与硬约束

- 在功能上对齐专业桌面 PDF 编辑器核心全矩阵 + OFD 查看与互转 + PDF JavaScript 引擎 + 动作向导。
- **保持简洁轻量**：
  - 纯自包含离线可用（安装包内置 OCR 引擎与中英 fast 模型、中文正文字体子集、sRGB ICC），不依赖外部常驻 daemon。
  - **NSIS 安装包 ≤ 40 MB 硬上限**，超过 30 MB 预警并在交付中汇报各分项体积；预估稳态 15–22 MB。
  - 运行期轻量：OCR 走用完即退的子进程（0 常驻内存）；QuickJS VM 按任务临时创建销毁（不常驻）；页面像素按文档字节版本 `rev` 局部失效重绘，不做整份重载；撤销用有界快照栈（最多 20 步、累计快照字节上限 200 MB，超出裁剪最老快照）。
  - 界面不堆砌：保留 Office Fluent 2 Ribbon 外壳与现有折叠/自适应机制；高级入口归入现有组与「文件 → 导出/工具」；使用上下文选项卡（选中批注→批注格式、表单设计→表单域、测量→测量）平时隐藏；左侧统一「36px 图标窄轨 + 单面板 216px」一次只显示一个面板。
- **版本号全程保持 `0.1.0`**（只有用户明确发布指令时才升版本、打 tag、建 Release）。
- **每个 PR 必须更新 `CHANGELOG.md` 的 `## [Unreleased]` 标准分类段落**（Keep a Changelog；CI `Validate changelog` fail-closed），README 同步更新已知限制与特性清单。
- 每次 PR 合并 rebase 进 `main` 后：同步本地 `main`、删除本地分支，立即 `npm run tauri:build` 重打 NSIS，把 `target/release/bundle/nsis/PDF Studio_0.1.0_x64-setup.exe` 复制覆盖到 `C:\Users\shenliuyu\WorkBuddy\2026-12-29-14-05-05\release-artifacts\PDF Studio_0.1.0_x64-setup.exe`，用 `C:\Program Files\7-Zip\7z.exe` 核验含 `pdf-studio.exe`、`pdfium.dll` 同目录及新增的 `ocr/`、`fonts/` 资源，并报告大小与 SHA-256。CI 4 项必需检查全绿才可合并：`Validate changelog`、`Rust core tests`、`Frontend build`、`Tauri check (Windows)`。PR 合并方式 `rebase`（通过 `mcp__github-connector__gh_git_push` 推送，`gh_pr_create` / `gh_pr_merge` 操作）。
- 本机 git 提交：`git -c user.name="shenliuyu" -c user.email="728519549@qq.com" commit`。

## 2. 受保护兼容契约（现有测试绝不能破）

本地浏览器验收在 `C:\Users\shenliuyu\WorkBuddy\2026-12-29-14-05-05\.pw-runner\`：
- 旧套件（不可删改核心断言）：`check.mjs`（40）、`check-motion.mjs`（21）、`check-native.mjs`（41）、`check-shell.mjs`（34）、`check-interactions.mjs`（32）、`check-more-forms.mjs`（12）、`check-ribbon.mjs`（13），共 **193 条断言必须全绿、0 pageerror**。
- 硬契约清单：
  - `#btn-theme` 三态循环 `colorful → dark → black → colorful`，white 主题不加 `.dark`。
  - `#leftpanel` 展开宽度 **216px**（36px 窄轨做成独立 `#panel-rail` 放在 `#leftpanel` 左侧或内部工具条，不侵占 `#leftpanel` 自身 216px 宽度语义）。
  - `#text-modal` + `#text-input` 字符串模式：水印、文本批注、跳页等旧入口仍走 `openModal` 无 `fields` 时的字符串返回模式（`String | null`）。Modal `.modal-title` 查询必须限定 `#text-modal` 作用域（`#confirm-modal #cf-title` 同名类）。
  - `#ribbon-body` 折叠 `max-height:0` 时渲染高度 < 1.5px（卡片描边用 box-shadow，不能用上下 border）；8 个 `.rtab[data-ktip]` KeyTip 位置由 JS 计算。
  - QAT 默认 5 按钮顺序：`["btn-save","btn-undo","btn-redo","btn-qat-open","btn-qat-print"]`。
  - 以下元素 ID 及直接 `.onclick` 绑定不可删改： `#opt-toggle-motion`, `#opt-toggle-qat`, `#opt-customize-qat`, `#bs-open-cta`, `#bs-pdfa-check`, `#bs-compare`, `#bs-extract`, `#bs-split`, `#bs-ocr`, `#bs-pdfa`, `#fb-close`, `#fb-open`, `#fb-save`, `#fb-saveas`, `#fb-print`。选项页仍是后台页 `.bs-page[data-bspage=options]`，不改成对话框。
  - QAT 右键自定义依赖启动时给 `.rpanel button.rbig[id], .rpanel button.rsm[id]` 绑定：功能区按钮保留 `id`、`rbig`/`rsm` 类。
  - `UI` 是模块私有变量（不在 `window` 上）；Playwright 测试用 DOM 点击驱动或经测试暴露的安全只读诊断接口（新增 `window.__pdfStudioDebug` 只读快照可暴露 `S.docId/S.currentPage/S.numPages/S.docRev/S.annots.length`，供真后端联调读取状态，不替换 UI 逻辑）。
  - 后端 58 个现有 `#[tauri::command]` 保持注册与既有参数/返回主结构兼容（新增可选参数用 `#[serde(default)]` / `Option<T>`，或在 `OpenResult` 等结构体上新增带 `#[serde(default)]` 字段）。所有命令继续有真实实现。

## 3. 测试运行方式（本机）

- Rust 核心测试：`cargo test -p pdf-core --all-targets`（ubuntu CI 也跑，**不得依赖 pdfium.dll 或 Windows API**，跨平台纯 Rust/lopdf 测试放 `crates/pdf-core`）。
- Tauri 壳层测试：`cargo test -p pdf-studio --bins`（Windows CI 在 fetch PDFium 后运行；依赖 `pdfium.dll` 的测试放 `src-tauri/src/*.rs` 内，找不到 `pdfium.dll` 时优雅 `return` 跳过，有 DLL 时跑真断言）。
- 前端构建：`npm run build`（Vite 6，vanilla JS ES modules）。
- 浏览器验收：在 `.pw-runner` 下用 `playwright-core` 驱动 `%LOCALAPPDATA%/ms-playwright/chromium-1255/chrome-win64/chrome.exe`，起 `npx vite preview --host 127.0.0.1 --port 4173 --strictPort` 后台服务（测完必须 TaskStop 停止，并确认无残留 headless chrome 进程），测试脚本包 `try { ... } finally { await browser.close(); }`。
- 新后端能力除 mock 测试外，必须增加**不经 mock 的真后端集成测试**（直接调用命令层 Rust 核心函数生成真实 PDF 产物并用 PDFium/lopdf 独立读回断言）以及真 Tauri release 程序冒烟。

## 4. 架构总览

### 4.1 双引擎分工（不引入 MuPDF/Ghostscript/第二套 PDF 内核）

1. **PDFium（已内置 `pdfium.dll` 7.5 MB，bblanchon 构建，无 V8）**：
   - 像素渲染（现有 `pdfium-render` 渲染池保留）。
   - **文字几何与搜索**：`FPDFText_LoadPage`、`FPDFText_CountChars`、`FPDFText_GetUnicode`、`FPDFText_GetCharBox`、`FPDFText_GetLooseCharBox`、`FPDFText_GetRect`、`FPDFText_FindStart`/`FindNext`/`GetSchResultIndex`/`GetSchCount`/`FindClose`、`FPDFText_ClosePage`。
   - **页面级对象编辑**：`FPDFPage_CountObjects`/`GetObject`/`RemoveObject`/`InsertObject`、`FPDFPageObj_GetType`（1=text, 2=path, 3=image）/`GetBounds`/`SetMatrix`/`Transform`/`SetFillColor`/`SetStrokeColor`/`SetStrokeWidth`、`FPDFPageObj_CreateTextObj`、`FPDFText_LoadCidType2Font`、`FPDFText_SetCharcodes`/`SetText`、`FPDFTextObj_SetTextRenderMode`、`FPDFImageObj_SetBitmap`、`FPDFPage_GenerateContent`。
   - **批注与表单**：`FPDFPage_CreateAnnot`/`GetAnnotCount`/`GetAnnot`/`RemoveAnnot`/`CloseAnnot`、`FPDFAnnot_GetSubtype`/`SetRect`/`GetRect`/`SetStringValue`/`GetStringValue`/`SetColor`/`GetColor`/`SetBorder`/`SetAP`/`SetFlags`、`FPDFPage_Flatten(page, 0)`（真压平）。外观流复杂或 PDFium 不支持特定属性时，用 lopdf 写 `/AP` 后同步工作字节。
   - **密码与序列化**：`FPDF_LoadMemDocument64`（`pdfium-render` trait 签名：`fn FPDF_LoadMemDocument64(&self, data_buf: &[u8], password: Option<&str>) -> FPDF_DOCUMENT`）、`FPDF_CloseDocument`、`FPDF_SaveAsCopy`（flag `FPDF_REMOVE_SECURITY = 3` 去密码导出工作字节）。
2. **lopdf / pdf-core（`crates/pdf-core`）**：目录级结构——AcroForm 字段树 `/DR` `/DA` 合并（不覆盖）、OCG `/OCProperties` `/D` `/OFF` 图层开关、层级书签 `/Outlines`、EmbeddedFiles `/Names` 与 Portfolio `/Collection`、Info+XMP 元数据、AES-256 加密（权限位）、PDF/A XMP `pdfaid` 与 ICC OutputIntent、增量更新与数字签名 `/Sig` 结构、FDF/XFDF（配 `quick-xml` + 已有 `encoding_rs`）。
   - 注意：lopdf 写增量更新支持有限，签名增量部分可用「全量 `lopdf` 序列化正文 + 追加 xref 增量段」或基于 lopdf 的原始字节增量附加器自行实现确定性增量写入（ByteRange 覆盖签字节区间：从 0 到 `/Contents` 起点、以及 `/Contents` 末尾到文件末尾）。

### 4.2 PDFium 调用安全封装（`src-tauri/src/pdfium_engine.rs`）

- 使用 `pdfium_render::Pdfium::bind_to_library(path)` 加载现有同一份 `pdfium.dll`，通过公开的 `pdfium.bindings()` 拿到 `&dyn PdfiumLibraryBindings`（类型从 `pdfium_render::prelude::*` 导入）。
- `Pdfium` 在 pdfium-render 0.8.37 中为 `unsafe impl Sync` + `unsafe impl Send`。
- 编辑桥接统一放在**全局单例 `OnceLock<Result<Mutex<Pdfium>, String>>`**（或专用单编辑线程）中串行执行所有 C API 调用；不跨线程共享 `FPDF_PAGE` / `FPDF_DOCUMENT` / `FPDF_PAGEOBJECT` 裸句柄。
- RAII 句柄包装：`RawDoc { b: &'static dyn PdfiumLibraryBindings, h: FPDF_DOCUMENT, bytes: Vec<u8> }`（Drop 调 `FPDF_CloseDocument`；**必须保住 `bytes` 直到句柄关闭**，因为 PDFium 延迟从内存切片读数据）、`RawPage { doc_handle, h: FPDF_PAGE }`（Drop 调 `FPDF_ClosePage`）、`RawTextPage { h: FPDF_TEXTPAGE }`（Drop 调 `FPDFText_ClosePage`）。未插入页面的临时 `FPDF_PAGEOBJECT` 用完后 `FPDFPageObj_Destroy`，插入页面后所有权移交页面。
- `Pdfium::bindings()` 返回的 `&dyn PdfiumLibraryBindings` 生命周期绑定在 `Pdfium` 上，因此全局静态桥接持有 `&'static Pdfium`（`Box::leak` 一次，进程级单例）供所有 RAII guard 使用。
- `save_with_flags(b: &dyn PdfiumLibraryBindings, doc: FPDF_DOCUMENT, flags: u32) -> Result<Vec<u8>, String>`：
  - `#[repr(C)] struct SaveCtx { fw: FPDF_FILEWRITE, buf: Vec<u8> }`
  - `unsafe extern "C" fn write_block(p: *mut FPDF_FILEWRITE, data: *const c_void, size: c_ulong) -> c_int`：从 `p` 强转回 `SaveCtx*` 并 `extend_from_slice`，返回 1；返回 0 表示失败。
  - 调用 `b.FPDF_SaveAsCopy(doc, &mut ctx.fw, flags)` 并检查 `b.is_true(ret)`（`PdfiumLibraryBindings::is_true` 可用则直接用，否则 `ret != 0`）。

### 4.3 中文 CID 字体写入规范（统一走 `pdf-core/src/font_embed.rs` 纯 lopdf 嵌入器，Linux CI 可直接测试）

- **内嵌字体资源**：`crates/pdf-core/assets/NotoSansSC-Regular-subset.ttf`（Noto Sans SC / 思源黑体 SIL OFL 授权的 TrueType glyf 字体，预子集为 GB2312 6763 汉字 + 常用 ASCII/标点 ≈ 7,500 字形，文件约 2.5–3.5 MB，`include_bytes!` 嵌入或随 Tauri 资源分发；为保持安装包精简，放入 `crates/pdf-core/assets/` 在编译期嵌入 `pdf-core` 时会被压缩进最终 exe，随附 `OFL.txt`）+ 内置 sRGB ICC 字节。子集 TTF 编译进二进制时**只内嵌一份**静态字节（`&'static [u8]`），写到 PDF 里时再按该文档实际用到的字符二次子集，因此 exe 与产物 PDF 都不膨胀。
- **纯 lopdf 嵌入与编码机制（所有新写/改写中文文本与外观流统一走这里，不依赖 `FPDFText_LoadCidType2Font`）**：
  - `font_embed.rs` 提供 `pub fn ensure_cjk_font(doc: &mut Document, used_chars: &BTreeSet<char>, font_key: &str) -> Result<FontHandle>`：把本次文档累计用到的字符集编码为字符→GID 映射（`ttf-parser` 读 TTF `cmap`），用 `subsetter` crate 子集化出仅含所用 GID 的 TTF 字节流；构造 CIDFontType2 子字体（`/BaseFont /<PostScriptName>+SubsetTag`、`/Subtype /CIDFontType2`、`/CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >>`、`/CIDToGIDMap /Identity`、嵌入子集 `/FontFile2`（FlateDecode 压缩）于 FontDescriptor `/FontDescriptor`），父字体 Type0（`/Subtype /Type0`、`/Encoding /Identity-H`、`/DescendantFonts [cid_font_ref]`、`/ToUnicode` CMap 流把 `<gid_hex4>` 映射到 `<unicode_utf16be_hex>`）。返回资源名（如 `F_cjk_1`）与页 `/Resources /Font` 合并写入工具（**只向已有 Font 字典添加新键，不覆盖旧字体**）。
  - 文本写入助手：`write_text_ops(doc, page, items: &[TextItemSpec])` 生成标准 PDF 文本内容流追加到页面 `/Contents`（复用/追加现有流数组）：`q BT /F_cjk_1 <size> Tf r g b rg <angle_or_matrix> Tm <hex_gids> Tj ET Q`；字距宽度估算用 `ttf-parser` 的真实 `advance_width` 按缩放比累计（不再用 `0.55*size` 瞎猜），不可见 OCR 层加 `3 Tr`（`Tr` 文本渲染模式操作符）并设置水平缩放 `Tz` 让词宽度匹配词框宽度。
  - 优势：Linux `cargo test -p pdf-core --all-targets` 无需 `pdfium.dll` 即可断言写出中文 PDF 含正确 CIDFontType2/ToUnicode；Windows `src-tauri` 测试与 pdf.js 进一步用 PDFium 实际读回文本验证中文一字不差。
  - 系统字体选择（可选中文字体）：`C:\Windows\Fonts\simsun.ttc`、`simhei.ttf`、`msyh.ttc` 等 TTC 文件解析 sfnt 表目录提取单 TTF 字节；检查 OS/2 表 `fsType` 嵌入许可位（`0x0002` Restricted License 禁止嵌入则提示并回退内嵌 Noto Sans SC），按需子集嵌入。
- **TTF 预子集工具**：`scripts/build-font-subset.mjs` 或 Python/Rust 小工具（开发期运行一次生成产物并提交仓库），同时生成 `OFL.txt` 与许可证说明。字体验证：PDFium 提取文本与 pdf.js 提取文本都必须包含目标中文字符串。

### 4.4 文档权威状态（`src-tauri/src/doc_state.rs` + `AppState`）

- `DocEntry { bytes: Vec<u8>, rev: u64, dirty: bool, source_path: Option<PathBuf>, original_encrypted: bool, undo: VecDeque<Vec<u8>>, redo: Vec<Vec<u8>> }`。
- `AppState { docs: Mutex<HashMap<u64, DocEntry>>, counter: AtomicU64 }`。
- 所有修改命令（现有 `mutate` 以及 `merge_document`/`insert_document`/`rotate_pages`/`delete_pages` 等）走统一的 `commit_bytes(state, doc_id, next_bytes)`：把旧 `bytes` 推入 `undo`（超过 20 步或累计超 200 MB 弹最老），清空 `redo`，`bytes = next_bytes`，`rev += 1`，`dirty = true`。
- 新命令：`undo_document(doc_id) -> Result<String, String>`、`redo_document(doc_id) -> Result<String, String>`（返回 base64，前端复用 `refreshBytes(base64)` 重载并保留会话批注覆盖层）、`get_document_state(doc_id) -> DocStateInfo { rev, dirty, undo_len, redo_len, encrypted, page_count }`。
- `save_document_ex` 语义：
  - 输出文件 = 当前 `entry.bytes`（已提交的结构/内容修改）+ `opts.meta` + `opts.annots`（未提交会话批注覆盖层）+ `opts.flatten` 选择 + `opts.encrypt`（密码加密）。
  - 若 `opts.meta` 有值，把 metadata 同步写回 `entry.bytes`（避免下一次结构修改丢失保存时设置的元数据），并在 `entry.bytes` 非加密基础上继续编辑（保存为带密码副本不会锁死当前编辑会话，符合 Office/Foxit 另存加密副本体验）。
  - 不把 `opts.annots` 重复合入 `entry.bytes`，保证未关闭会话连续保存幂等（不产生重复批注）。M3 切换到「批注立即后端写入真 `/Annot`」后，前端在批注落盘提交后清空对应会话批注缓存并从后端读取真批注列表，彻底消除双轨状态。
- 密码打开流程：
  - `open_document(path: String, password: Option<String>)`：先用 `pdf_core::load` 判断是否加密（或 `doc.is_encrypted()`）。
    - 未加密：照旧直接载入。
    - 加密且给了 `password`：用 PDFium `FPDF_LoadMemDocument64(bytes, Some(password))` 加载，成功则 `save_with_flags(doc, FPDF_REMOVE_SECURITY)` 导出无密码工作字节；工作字节经 `pdf_core::load` 确认未加密且页数一致后作为 `entry.bytes` 存入 `AppState`；`OpenResult` 新增 `source_encrypted: bool`、`unlocked: bool` 字段，`info` 反映工作字节（`encrypted: false`）。密码错误时 `FPDF_LoadMemDocument64` 返回 null → 返回明确中文错误（或带标记的错误字符串供前端重试）。
    - 加密且无 `password`：为保持旧预览兜底，先存入原始加密字节并返回 `source_encrypted: true, unlocked: false`；前端 `openPath` 检测到后**主动弹出密码输入框**调新命令 `unlock_document(doc_id, password)`（带密码的 PDFium 加载→去密码导出→替换 `entry.bytes` 并返回新 base64 与 info），成功后前端重载 `S.pdf` 并显示普通可编辑状态；用户取消输入才退回 pdf.js 密码预览只读兜底并显示 InfoBar。
  - 新命令 `remove_password(doc_id) -> Result<String, String>`：对已解锁工作字节或空密码可开的加密字节用 PDFium `FPDF_REMOVE_SECURITY` 导出未加密字节、提交进 `DocEntry`，返回 base64，供「移除密码保护」按钮使用。
- 渲染缓存键：现有渲染 worker 的 `cache` 以 `(doc_id, fnv(bytes))` 为键（`main.rs:709-713`），`fnv(bytes)` 在字节修改后自动变化，因此渲染池天然不会命中旧字节缓存；但 `AppState` 更新与前端重载之间存在异步窗口——前端在 `refreshBytes` 期间递增请求序号 `S.renderSeq`，旧请求结果若对应过期序号则丢弃（latest-wins）。像素渲染池暂不传密码（因为 `entry.bytes` 已是解密工作字节；未解锁加密预览兜底仍走 pdf.js 或后续在 `RenderJob` 携带 session password 扩展）。

## 5. 代码组织（避免继续膨胀单文件）

- Rust `src-tauri/src/`：
  - `doc_state.rs`：DocEntry、有界撤销重做栈、纯逻辑测试。
  - `pdfium_engine.rs`：PDFium 单例桥接、RAII 句柄、密码解锁/去密码、字符几何、CID 字体写入、文本/图片/路径对象操作、批注 CRUD 基础封装。
  - `commands_pro.rs`（或按域拆 `cmd_annot.rs` / `cmd_form.rs` / `cmd_sign.rs` / `cmd_convert.rs` / `cmd_ocr.rs` / `cmd_js.rs` / `cmd_ofd.rs` / `cmd_action.rs`）：Tauri 命令薄壳，调用核心函数；命令核心逻辑写成普通 Rust 函数以便单元测试直接调用而不依赖 Tauri `State`。
- Rust `crates/pdf-core/src/`：纯跨平台 lopdf 逻辑继续放这里（`forms.rs`、`outline.rs`、`ocg.rs`、`attach.rs`、`xfdf.rs`、`sign_pades.rs`、`preflight.rs`、`pdfa.rs`、`diff.rs`、`ooxml.rs`、`ofd.rs`），全部能在 ubuntu CI `Rust core tests` 中独立跑通。
- 前端：
  - 新增 `src/modules/`：`textLayer.js`（PDFium 字符几何透明选择层与划选高亮）、`searchPanel.js`、`panelsNav.js`（36px 窄轨与单面板切换）、`bookmarksPanel.js`、`commentsPanel.js`、`layersPanel.js`、`attachPanel.js`、`signPanel.js`、`annotationEditor.js`（选择工具/点选移动缩放/上下文批注页签）、`inlineTextEdit.js`、`imageEditTool.js`、`shapeEditTool.js`、`formFillLayer.js`、`formDesigner.js`、`compareView.js`、`preflightView.js`、`measureTool.js`、`viewModes.js`（抓手/双页/Loupe/标尺）、`signatureDialog.js`（手写 Canvas + 证书选择 + 可见签名）、`jsConsole.js`、`actionWizardUI.js`。
  - 新增 `src/styles/` 对应 CSS 文件，在模块内或 `main.js` 顶部 `import "./styles/xxx.css"`。
  - 模块初始化函数签名统一 `export function initXxx(ctx)`，`ctx` 由 `main.js` 显式传入 `{ S, UI, invoke, $, setStatus, openModal, openConfirmModal, openDialog, saveDialog, refreshBytes, markDirty, redrawAll, redrawAnnots, b64ToBytes, bytesToB64 }`（或模块内部从 `./ctx` 读写同一上下文单例）。保持模块边界清晰，不依赖 `window.UI`（旧代码 `UI` 不挂在 window）。

## 6. 各里程碑接口与验收标准

### M1 编辑内核、密码工作流与状态一致性（`feat/pro-m1-edit-kernel`）
- `src-tauri/src/doc_state.rs`：`DocEntry`（含 20 步/200MB 上限撤销重做测试）、`DocStateInfo`。
- `src-tauri/src/pdfium_engine.rs`：`shared_pdfium() -> Result<&'static Pdfium, String>`、`save_pdfium_with_flags`、`RawDoc`/`RawPage` 安全封装、`unlock_pdf_bytes(bytes: &[u8], password: &str) -> Result<Vec<u8>, String>`（PDFium 带密码加载 → `FPDF_REMOVE_SECURITY` 保存 → `pdf_core::load` 验证未加密）。若输出 `bytes` 为空或加载失败返回中文错误。
- `src-tauri/src/main.rs`：`AppState.docs` 改为 `Mutex<HashMap<u64, DocEntry>>`；`open_document` 增加可选 `password`；新增 `unlock_document`、`remove_password`、`undo_document`、`redo_document`、`get_document_state`；`merge_document`、`insert_document`、`mutate` 统一走 `commit_bytes`（支持撤销）；`save_document_ex` 同步 meta 到工作字节并标记干净状态。
- 前端 `main.js`：
  - `openPath` 调 `open_document` 传 `{ path }`；若 `res.source_encrypted && !res.unlocked`，循环弹密码 modal（标题「该 PDF 受密码保护，请输入密码以完整编辑」）调 `unlock_document`；解锁成功用返回的新 base64/info 加载普通可编辑文档并提示「已解锁密码保护，可正常编辑（保存文件默认不带密码，可在加密保存中重新设密码）」；取消才保留旧预览兜底。
  - `S.docRev` 记录当前版本；`refreshBytes` 增加 `renderSeq` latest-wins 保护；结构编辑后 `updateUndoButtons()` 同时考虑后端 `get_document_state`（或本地缓存 `S.structUndoLen` 在每次 `refreshBytes` 后由 `get_document_state` 刷新）。
  - `undo`/`redo` 改造：优先撤销前端未落盘会话批注（`S.undoStack`/`S.redoStack` 非空时照旧，保证旧行为）；若为空且 `S.structUndoLen > 0`（`redo` 对应 `S.structRedoLen > 0`）则调用 `undo_document`/`redo_document` 拿 base64 后 `refreshBytes` 并标记 dirty。
  - 「加密与权限」或「安全」组新增/接通「移除密码」按钮（新 ID `#btn-remove-password`，不破坏任何旧 ID）调 `remove_password`。
- 测试：`doc_state.rs` 单测 ≥6（undo/redo 分支清空、20 步裁剪、200MB 字节裁剪、dirty 标记）；`pdfium_engine.rs` Windows 测试 ≥4（`pdfium.dll` 缺失跳过；含 AES-256 加密测试 PDF 的错误密码失败、正确密码解锁后 `!is_encrypted` 且 pdfium/pdf.js 文本一致、去密码工作流、原始 PDFium 句柄无泄漏开关循环）；前端新增 Playwright 套件 `check-pro-m1.mjs` 验证加密 PDF 打开→密码解锁→结构编辑→保存无重复批注→撤销恢复。

### M2 中文排版与真实文本选择/搜索（`feat/pro-m2-cjk-text-layer`）
- `pdf-core/src/font_embed.rs`：内嵌 Noto Sans SC 常用子集 TTF + `ttf-parser` + `subsetter` 子集 + ToUnicode + FontFile2 写入；TTC 解包 + `fsType` 检查；中文安全 `write_text_ops`（含 `3 Tr` 不可见层和 `Tz` 宽度缩放支持）。
- `src-tauri/src/pdfium_engine.rs`：`page_char_geometry(bytes, page) -> Vec<CharBox { ch, index, x0, y0, x1, y1, size }>`（PDFium `FPDFText_LoadPage` + `GetCharBox` + `GetUnicode`）；`search_page_rects(bytes, page, query, case_sensitive)` 用 `FPDFText_FindStart` 拿每个命中的精确 `FPDFText_GetRect` 矩形列表（跨文本 item 连续匹配，返回 pt 矩形数组而非仅页码）。
- 替换非 ASCII 乱码出口（`pdf-core/src/pro.rs` 内部实现切换到 `font_embed.rs`，**保持所有现有命令名、参数签名和返回 base64 不变**）：水印 `watermark`、页眉页脚 `add_header_footer`、新增文本 `add_text_content`、白块编辑 `edit_text`、图层文本 `add_layer_text`、文本批注 FreeText `/AP`、OCR 文字层 `add_ocr_text_layer`。
- 前端 `src/modules/textLayer.js`：在 `.page-wrapper` 内新增 `.text-select-layer`（位于 `.page-canvas` 之上、`.annot-canvas` 之下或置顶 pointer-events 按需：阅读选择模式下可划选，批注工具激活时穿透给批注 canvas）。按字符框合并相邻行内字符为 span，透明文字 `color: transparent` + 原生选区样式背景高亮，Ctrl+C/右键复制把选中 Unicode 文本写入剪贴板。双击选词（中英文边界判断）。
- 搜索面板：主页/左侧「搜索」入口列出匹配列表（页码 + 上下文片段），点击跳转并高亮精确矩形（替换现在整 item 涂黄），保留 `#search` 输入框 ID。
- 测试：Rust 测试断言写入 `"中文混排 ABC 123 标点，。"` 后 PDFium `FPDFText_GetText` 与 `lopdf`/pdf.js 提取均含原文、不再是 `?`；`CharBox` 数量与坐标递增合法；`FindStart` 能找到跨多个文本对象拼接的词。

### M3 全类型批注、真实书签与审阅面板（`feat/pro-m3-annotations`）
- 后端 `pdf-core/src/annot_model.rs` + `pdfium_engine`/`pdf-core` 命令：
  - 读取页面全部 `/Annot`（PDFium 拿 subtype/rect/color/contents/flags + lopdf 补充 QuadPoints、InkList、IRT、状态、日期）统一返回 `AnnotItem { id: String, page, subtype, rect, color, opacity, contents, title, quad_points, vertices, ink_list, in_reply_to, state, created, modified }`。
  - 创建/更新/删除批注立即落到工作字节并 `commit_bytes`（前端绘制完成后调用 `add_pdf_annot` 立即写入，返回 `{ annots, base64 }` 或刷新该页批注叠加；**保留旧前端 `S.annots` 与 `save_document_ex` 兼容**——新旧衔接策略：前端会话绘制仍即时上屏，完成后立即调用后端提交把该批注转为 PDF `/Annot`，提交成功后从 `S.annots` 移除该项并由 `pdfAnnots` 缓存统一绘制/命中，这样保存多少次都不重复；若浏览器 mock 测试未 mock 新命令则前端捕获失败回退保留旧 `S.annots` 路径——**兼容性关键**：现有 7 套旧测试 mock `__TAURI_INTERNALS__.invoke` 时只 mock 了部分命令，未知命令 mock 可能抛错或返回 undefined，必须优雅降级不崩 UI）。
  - 类型支持：高亮/下划线/删除线/波浪线（文本划选 → QuadPoints 吸附，使用 M2 字符框把选中字符区间合并为每行 QuadPoint）、便签（图标+备注）、FreeText（中文 AP）、Square（圆角可选）、Circle（椭圆！修正旧后端 Circle 用 Square subtype 画椭圆的语义问题：标准 subtype 用 `Circle` 或 `Ellipse` 正确映射——PDFium subtype 常量为 `FPDF_ANNOT_SUBTYPE_CIRCLE`）、Line（含箭头样式 LE/LEnd）、PolyLine、Polygon（含 Cloud 云线 `It` intent = `PolygonCloud` 绘制云线 AP）、Ink（手绘多笔画）、Stamp（内置「已阅/机密/草稿/同意/作废/审核通过」矢量印章 + 自定义图片章）、Caret、FileAttachment、Redact（预览标记）。
  - 选择工具（批注工具栏增加「选择/移动批注」工具按钮）：点选 PDF 批注 → 选中框与 8 控制点、拖动移动（调后端 `move_pdf_annot` 或前端预览松手提交）、Del 删除、颜色/线宽/透明度/不透明度/边框样式修改（上下文「批注格式」选项卡显示当前选中值并实时写回）。
  - 书签：新命令 `get_outline(doc_id) -> Vec<OutlineNode { title, page, color, bold, italic, children }>`（PDFium `FPDFBookmark_GetFirstChild`/`GetNextSibling`/`GetTitle`/`GetDest`/`FPDFDest_GetDestPageIndex` 或 lopdf 遍历 `/Outlines` 树——用 lopdf 直接解析 `/Dest` 数组页引用反查 `get_pages()` 更稳地支持非标准页目标），替换 `refreshBookmarks()` 写死文字，渲染可点击树（保留容器 DOM 兼容），支持新增子书签、重命名、改目标页、删除、上移下移。
  - 批注列表面板（替换 `S.annots` 单向镜像）：左侧统一窄轨含「批注」按钮，显示从后端 `get_pdf_annots` 读出的所有批注（含原文件已有批注），支持按类型/页/状态过滤、点击跳页定位闪烁高亮、双击编辑备注、回复（创建 `/IRT` 子批注）、状态标记（接受/拒绝/已解决/未完成，写入 `/Subj` 与回复状态文本或 `/Subj` 规范状态）。
  - FDF/XFDF 导入导出（`crates/pdf-core/src/xfdf.rs`，`quick-xml` 解析 XFDF `<annots>` 子元素 `<highlight> <text> <freetext> <square> <circle> <ink> <stamp> <line> <polygon> <polyline>` 的 `rect`、`page`、`color`、`title`、`subject`、`contents`；FDF 解析 ASCII FDF `dict` 基础格式或统一导出 XFDF）+ 批注汇总导出（生成独立摘要 PDF：按页列出批注类型/作者/内容/状态/缩略图快照——Foxit `CommentsSummary`）+ 真压平命令 `flatten_pdf`（`FPDFPage_Flatten(page, 0)` + `GenerateContent` + 全量重写）。
  - 旧 `#save-mode`（烧录/标准注释）选择保留兼容旧测试，但在批注直接写 `/Annot` 模式下 UI 提示默认批注已实时写入文档，可用「压平批注」固化。

### M4 内容真编辑与真脱敏（`feat/pro-m4-content-edit`）
- 文字原位编辑 `src/modules/inlineTextEdit.js`：调用 `pdfium_engine` 文本对象枚举（`FPDFPage_GetObject` 过滤 `FPDF_PAGEOBJ_TEXT` + `FPDFTextObj_GetText` 需 text_page 或直接用 M2 CharBox 行聚合匹配 + 对象索引映射；为支持对象级精确删除，枚举对象时同时用 `FPDFPageObj_GetBounds` 与对象类型/矩阵，把属于目标行的 TEXT 对象句柄索引列表记下来）。原位 `contenteditable` 显示当前文字，字体颜色/大小按 `GetFillColor`/`GetFontSize` 预填。提交命令 `replace_pdf_text_objects(doc_id, page, indices, new_text, font_size, color, font_key, reflow)`：先记录位置矩阵与颜色，调 `FPDFPage_RemoveObject` 移除目标 TEXT 对象，再 `write_cjk_text` 用原字号/颜色/位置写入新文本（若 `reflow` 开启，把同段后续行按可用宽度重排，行距保持原行距；单行模式不改其它行），`GenerateContent` 提交新字节。**禁止用白色遮盖冒充文字替换**（旧 `edit_text` 命令改为内容流移除模式或标注为「遮盖工具」在 UI 改名「白块遮盖」与「真编辑」区分）。
- 图片对象编辑：修正 `imgedit.rs` / 新 `pdfium_engine` 对象枚举只用 `FPDF_PAGEOBJ_IMAGE` 类型（杜绝 Form XObject 误判），通过 `FPDFPageObj_GetBounds` 拿精确画布框（支持 Form XObject 内嵌图像：若对象在 Form 内，使用递归 Form 展开或直接提示顶层对象；优先对顶层图像对象做 `FPDFPageObj_SetMatrix` 移动/缩放/旋转，`FPDFImageObj_SetBitmap` 替换图像，裁剪用矩阵+clip path，`FPDFPage_RemoveObject` 删除，`FPDFImageObj_GetImageDataRaw`/`GetBitmap` 导出原图 PNG/JPEG）。交互在画布出现可选中蓝色边框与 8 手柄，拖拽实时预览，松手提交后端。
- 矢量与形状：`FPDF_PAGEOBJ_PATH` 枚举真实对象，`FPDFPageObj_Transform` 移动、`FPDFPageObj_SetFillColor`/`SetStrokeColor`/`SetStrokeWidth` 改样式、`FPDFPage_RemoveObject` 删除、`FPDFPageObj_CreateNewPath`/`CreateNewRect` + `FPDFPath_MoveTo`/`LineTo`/`BezierTo` 往页面内容画矢量图形（区别于批注）。表格编辑保留区域级线框选中移动/删除。
- 水印/背景/页眉页脚升级：中文字体、颜色、透明度（通过 ExtGState 或 alpha 色值）、旋转角、平铺模式、页码范围、置于底层（把生成的水印对象放到页面对象列表前部——PDFium 对象顺序：新建对象 `InsertObject` 默认追加末尾；放底层可通过 lopdf 将生成流放到内容数组首部，或先用 PDFium 写到底层 Form/前置流：简单可靠方案是用 lopdf 在页面 `/Contents` 数组最前插入带 `/Font` 资源与 CMap 的子流，或 PDFium 插入后用 lopdf 调整流顺序；实现时以渲染像素对比验证底层不遮挡正文）。宏变量 `{page}` `{total}` `{date}` `{filename}` `{bates}` + **Bates 编号**（起止编号、位数补零、前缀后缀、页脚六位置布局）。
- 真脱敏 `redact_sanitize`：
  1. 预览标记阶段：创建 `/Subtype /Redact` 批注（红框+斜纹+「脱敏预览」标识），用户可逐个删除或补加（也支持按关键词整文档自动标记脱敏：`search_page_rects` 找全部命中词框）。
  2. 应用脱敏命令 `apply_redaction(doc_id, rects_by_page, sanitize_opts)`：
     - 对每页：枚举并删除与任一目标矩形相交面积 >0（或中心点/任意部分相交，默认相交即删更安全）的所有 `FPDF_PAGEOBJ_TEXT` 文本对象；
     - 图像像素擦除：对页面包含在矩形内的 `FPDF_PAGEOBJ_IMAGE` 图像，用 PDFium 渲染或 `FPDFImageObj_GetBitmap` 取像素，在图像坐标系换算脱敏区域并把对应像素矩形填成黑色/白色（不可逆物理像素修改），再用 `FPDFImageObj_SetBitmap` 写回；若图像部分跨越边界，扩大处理覆盖整个相交图像像素块，绝不留半截敏感像素；
     - 删除与矩形相交的矢量填充对象或在矩形上画不透明黑块并把相交路径从内容流移除（`FPDFPage_RemoveObject` 对相交 path 删除并记录，若为页面背景大图相交则走像素擦除）；
     - 用 `FPDFPage_CreateAnnot` 或直接页面黑矩形对象覆盖目标区域（不透明填充，无边框），`FPDFPage_GenerateContent` 后删除页面全部 `/Annot`（避免批注残留原文）并 `FPDFPage_Flatten`；
     - 文档级清理（可选勾选，默认全开）：清除 Info/XMP 元数据中的敏感字段或重置、删除书签中指向被清理内容或全部书签、删除 `/Names/JavaScript` 与 OpenAction、清理附件中指定项或全部附件（用户选项）、用 `FPDF_SaveAsCopy` 全量非增量重写丢弃孤儿对象；保存后用 PDFium `FPDFText_GetText` 独立验证敏感关键词不再可提取（测试中断言）。

### M5 全类型表单与表单设计器（`feat/pro-m5-forms`）
- `crates/pdf-core/src/forms.rs`：
  - `list_form_fields(bytes) -> Vec<FormFieldInfo { name, full_name, kind (text/check/radio/combo/list/button/signature), value, default_value, options: Vec<String>, multi_select, checked, export_value, flags, multiline, password, read_only, required, rect, page, font_size, color, align, max_len, tab_index }>`（遍历 AcroForm `/Fields` 递归 `/Kids` 合并字段树继承属性 FT/V/T/Ff/Opt，Widget `/Rect` 与页映射）。
  - `set_form_values(bytes, values: Vec<FieldValueInput>) -> Result<Vec<u8>, String>`：支持 Tx（含多行外观重新排版）、Btn 复选（设置 `/V` 与 `/AS` 为导出值或 `/Off` 并保证 AP 中对应 N 键存在）、Btn 单选组（同名字段的所有 kid widget `/AS` 同步设选中值/Off）、Ch 下拉/列表（写 `/V` 与 `/I` 索引数组，支持多选）、重置到 `/DV`。外观流生成含中文（用嵌入 Noto 字体或 PDFium AP 生成：优先用 PDFium `FPDFAnnot_SetStringValue` + 关闭批注时 PDFium 生成外观或自绘 AP 文本流，确保中文显示与提取一致）。
  - `add_form_field` 修复 `/DR` `/DA` 合并而非覆盖（保留已有 AcroForm 资源字典字体，只追加本工具用到的字体项）。新增创建类型：`text`, `checkbox`, `radio`, `combo`, `list`, `button`, `signature`；`move_form_field`/`resize`（改 Widget Rect）、`remove_form_field`（从 AcroForm `/Fields` 及页 `/Annots` 移除并清理孤儿）、`set_field_properties`（改名/提示/只读/必填/多行/密码/最大值/默认值/字体字号颜色对齐/Tab 顺序 `/Tabs` 与 `/Annots` 顺序）。
  - FDF/XFDF 表单数据导入导出（`<fields><field name="..."><value>...</value></field></fields>`）与 CSV 导入导出。
- 前端 `src/modules/formFillLayer.js`：开启「填写表单」模式时在每个页面 wrapper 上按 Widget `rect`（PDF pt 转 viewport CSS px：`x_css = x_pt * scale`（考虑页面旋转 `S.pdf.getPage(p).rotate`），`y_css = (page_height_pt - (y_pt + h_pt)) * scale`）渲染对应 HTML 控件（text/textarea/input password/checkbox/radio/select（支持 multiple）/button），外观样式轻量透明或淡蓝底色（Foxit 表单高亮浅蓝底 `#d9ebff` 50% 可开关，打印时不含高亮色——HTML 控件不进 PDF，只同步值到 PDF）。控件变更立即调 `set_form_values` 提交后端并局部刷新像素，Tab 键自然在 DOM 顺序切换；必填未填高亮红框。
- 前端 `src/modules/formDesigner.js`：Ribbon「表单」页签（或编辑→表单组扩充为下拉菜单，保持现有按钮 ID `#btn-add-field` 等不变，在其旁加各类型按钮或统一「表单设计」切换按钮展开上下文「表单域」页签）：画布拖拽画矩形创建域、拖动域位置、手柄改大小、选中域显示属性编辑器（复用多字段模态框或右侧面板，属性修改实时调 `set_field_properties`）、复制粘贴域、删除域、Tab 顺序重排模式（画布按点击顺序编号域 Tab 序号）。

### M6 视图、页面组织与图层/附件/Portfolio（`feat/pro-m6-nav-panels`）
- `src/modules/viewModes.js`：抓手工具按钮（`#tool-hand`）+ 空格按住临时抓手；仅视图旋转 `S.viewRotation`（0/90/180/270，不改 PDF `/Rotate`，显示徽标提示视图已旋转）；对开双页视图（CSS 两列 flex/grid 排布页 wrapper，配合连续/单页滚动）；Loupe 局部放大镜浮层（小圆/方框跟随鼠标，内部 canvas 复制当前页放大区域像素，可关闭）；标尺（顶部/左侧 SVG/Canvas 刻度条，单位 mm/pt/in 切换，拖到页面拉出蓝色参考虚线，仅显示在画布层，支持清除参考线）。
- 页面组织：缩略图支持 Ctrl/Shift 多选、拖拽排序（调 `reorder_pages` 传新页序数组）、右键菜单（旋转 90/270、删除、提取所选、插入空白、插入 PDF 文件、页面属性）；「组织页面」大网格视图对话框（卡片式页面缩略图多选拖拽、批量旋转/删除/插页）；五种页面框（MediaBox/CropBox/TrimBox/BleedBox/ArtBox）命令读取与设置（PDFium `FPDFPage_GetMediaBox`/`GetCropBox`/`SetCropBox` 等 + lopdf），裁剪工具画布框拖拽支持「裁剪 CropBox（去白边）」与「设置出血/Trim 框」切换；页面尺寸统一（A4/A3/Letter/原最大尺寸，内容等比缩放居中——用 lopdf 给页面包一层 `q sx 0 0 sy tx ty cm ... Q` 变换原内容流并更新 MediaBox）；横向双栏页对半拆分（每页拆成左半/右半两页）。
- 图层 OCG（`crates/pdf-core/src/ocg.rs`）：解析 `/OCProperties`（`/OCGs` 列表 + `/D` 的 `/Name`、`/Order`、`/OFF`、`/ON`、`/BaseState`），列出 OCG 名称与初始可见状态；`set_ocg_visibility(bytes, oc_ref_num, visible)` 把 OCG 引用加入/移出 `/D` 的 `/OFF` 数组并确保 `/BaseState` 为 `/ON` 时非 OFF 项可见（测试渲染对比：打开关闭图层后 PDFium 渲染同区域像素发生变化，验证 PDFium 原生遵守 `/D /OFF`！若测试发现需触发 OC 配置，则改用 PDFium `FPDFPageObj` marked-content 或同时更新 `/D` 字典）。新建图层保留原按钮，新图层立即出现在面板。
- 附件（`crates/pdf-core/src/attach.rs`）：列出 `/Names/EmbeddedFiles`（Filespec `/F` 或 `/UF`、描述 `/Desc`、内嵌流 `/EF /F` 的字节长度/解压长度、`/Params` Size/CreationDate/ModDate、MIME `/Subtype`）+ 页面 FileAttachment 批注附件；`extract_attachment(bytes, name_or_index) -> (filename, Vec<u8>)`（解压 FlateDecode 流）、`delete_attachment`（同时清理 `/Names` 树条目与可选 `/AF` 关联数组）、`add_attachment` 修复返回支持多文件。附件面板双击：文本/图片类在前端弹预览窗口，其它类型写到临时目录后用系统默认程序打开（前端 invoke 新命令 `open_attachment_external` 写临时文件并 `std::process::Command::new("cmd").args(["/c", "start", "", ...])` 或 Rust `open` 方式启动，注意防命令注入：用 Rust `std::process::Command` 直接传参数不经 shell 字符串拼接，Windows 用 `explorer.exe` 打开文件路径参数最稳）。
- Portfolio：修复 `enable_portfolio` 的 `let _ = title`（把 `/Collection` 的 `/View` `/InitialDocument` 设置正确，并把 `title` 写入 `/Collection` `/Title` 或文档标题），支持把多附件打包为 PDF Portfolio 初始视图。

### M7 文档比较与工程测量（`feat/pro-m7-compare-measure`）
- `crates/pdf-core/src/diff.rs`：实现 Myers diff 算法（输入两组字符串数组/词数组，输出 `Vec<DiffOp>`：`Equal(String)`、`Delete(String)`、`Insert(String)`）；文本对比提取改用 PDFium 按行/按字符流正确解码（含中文 CID），保存文档 A 与文档 B 副本（或 `other_path` 打开）逐页匹配文本块/词，生成结构化差异报告 `{ added, removed, modified_pages, hunks: Vec<{ page_a, page_b, kind, a_text, b_text }>, similarity }` 并生成「对比报告 PDF」（列出差异摘要与页码/原文对照）。
- 视觉像素比较：后端 `compare_pages_visual(doc_id_a 或 path_b, page_index, dpi)` 分别用 PDFium 渲染两文档对应页到相同像素宽高的 RGBA 位图，逐像素算欧氏差阈值 >32 记差异像素，生成叠加图：原 A 图像淡化灰度/青色为底，差异像素处 A 侧染红、B 侧染蓝（或 A 独有红 / B 独有蓝），返回 PNG base64 与差异像素百分比；支持把每页叠加差异图连同红/蓝差异高亮写入一个「视觉对比结果 PDF」（`FPDFImageObj` 插入页面）。
- 前端 `src/modules/compareView.js`：大模态/独立视图容器（不遮挡顶部关闭按钮）左右双 pane（左文档 A 页面 canvas、右文档 B 页面 canvas + 中间可切换显示差异叠加模式），滚动同步开关，差异导航「上一处/下一处」按钮跳转对应差异位置；替换原来只弹文本 blob 的 `compareDocs()` 或在其弹窗内嵌双栏对比视图（保留原按钮 `#btn-compare`/`#bs-compare` 的 onclick 绑定，升级其打开的对话框内容；注意旧 `check-*.mjs` 若断言 `#compare-modal` 或文本 modal 标题，先 grep 旧测试确认选择器后保持兼容）。
- 工程测量 `src/modules/measureTool.js`：工具栏测量支持选择模式（长度/周长/面积/角度），比例尺校准（在页面上点已知距离的两端 → 输入实际长度与单位 mm/cm/m/in → 计算 pt 到实际单位换算系数，按文档记住校准比例），面积用多边形鞋带公式、周长用顶点折线距离，标注结果直接写成页面上可见文字标签+线条（文字用中文安全 CID 字体）。

### M8 自包含 OCR、高级优化、PDF/A 与印前预检（`feat/pro-m8-ocr-optimize`）
- 自包含 OCR 运行时 `src-tauri/ocr/`：
  - 开发期脚本 `scripts/build-tesseract-min.ps1`：从 Tesseract 官方源码固定 tag（如 v5.4.0）与 Leptonica 固定版本源码，用 MSVC 编译 `BUILD_SHARED_LIBS=ON`、Leptonica 只开 PNG（关闭 JPEG/TIFF/WebP/OpenJPEG/GIF 等——Leptonica CMake 选项 `BUILD_PROG` off 等；若 CMake 无细粒度图像库开关，则用其 cmake 配置或禁用对应 find_package 变量，实测确认最小依赖 DLL 集合），禁用 CURL（Tesseract cmake `-DCMAKE_DISABLE_FIND_PACKAGE_CURL=ON` 或不装 curl 自动跳过），确保不链接 ICU。输出 `tesseract.exe` + 所需 DLL + `tessdata/chi_sim.traineddata`（tessdata_fast 版本，2.35MB）+ `tessdata/eng.traineddata`（tessdata_fast ~1.9MB）+ `LICENSE`/`NOTICE`。产物与许可证提交仓库（如果总未压缩 >25MB 或压缩后 >10MB，进一步裁剪只保留必要 DLL 并复核）。`tauri.conf.json` `bundle.resources` 添加 `"ocr": "ocr"`（保留原有 pdfium.dll 映射；同时 CI `cargo check`/`cargo test` 前资源路径必须存在——提交进仓库则天然存在！）。
  - `src-tauri` OCR 解析顺序：优先 `current_exe()` 同目录 `ocr/tesseract.exe` 及 `--tessdata-dir` 指向 `ocr/tessdata`；其次回退 `Program Files\Tesseract-OCR`（旧 3 个单测 `find_chinese_tessdata_in`/`ocr_attempts` 保留兼容，继续通过 `cargo test -p pdf-studio --bins`）。
  - OCR 执行命令 `ocr_document_pages(doc_id, pages: Vec<u32>, lang: String, dpi: u32, overwrite_mode) -> JobHandle` 或同步长任务 + 进度事件/轮询接口：采用后台线程执行 + 全局任务表 `OCR_JOBS: Mutex<HashMap<String, OcrJobStatus { total, done, current_page, finished, cancelled, errors, result_base64? }>>` + 前端轮询 `get_ocr_job(job_id)`（比 Tauri event emit 更容易在浏览器 mock 测试中控制和跨平台测试；完成/取消后清理临时目录）。每页 PDFium 渲染 300dpi PNG 写临时文件 → `Command::new(exe).creation_flags(CREATE_NO_WINDOW)`（Windows `std::os::windows::process::CommandExt`，避免弹黑框）跑 `tesseract` 输出 `tsv` → 解析词框与置信度 → 按页批量调中文 CID 不可见文字写入（RenderMode = 3 `FPDF_TEXTRENDERMODE_INVISIBLE`，用 `FPDFPageObj_SetMatrix` 缩放到词框宽高使文字覆盖整个词框）写入**原 PDF 对应页**（原矢量与像素完全不变）→ 所有页完成后 `commit_bytes` 更新文档。支持取消命令 `cancel_ocr_job(job_id)`（置 cancelled 原子标志，当前页子进程跑完或 kill 当前子进程后停止）。旧单页 `ocr_page` 命令保留并改为也走中文 CID 不可见层（修掉 `?` bug），供旧测试与按钮使用。
- 高级优化 `crates/pdf-core` + PDFium 图像处理：
  - 图像有效 DPI：遍历页面上 `FPDF_PAGEOBJ_IMAGE` 对象，`FPDFImageObj_GetImagePixelSize` 取像素宽高，结合对象矩阵缩放/页面旋转换算页面显示尺寸（pt），算 `effective_dpi = px_w / (disp_w_pt / 72)`。目标档位：屏幕清晰 150dpi / 电子书 120dpi / 极限压缩 96dpi / 自定义 dpi 与 JPEG 质量（30–95）、灰度开关。
  - 用 `image` crate 解码像素并重采样（`image::imageops::resize` FilterType::Triangle）到目标像素尺寸 → 编码为 JPEG（质量参数，灰度可选转 Luma8 大幅减小）→ 替换页面图像资源：用 PDFium `FPDFImageObj_SetBitmap` 写回或 lopdf 替换 XObject Stream（`/Filter /DCTDecode` JPEG 字节直接作为流数据写入 lopdf Stream，保留正确 `/Width` `/Height` `/ColorSpace` `/BitsPerComponent 8`，若有 `/SMask` 蒙版保留蒙版）。写完 `commit_bytes` 并用 PDFium 渲染测试页验证无花屏无破图。
  - 优化弹窗多档位（不改 `#btn-optimize` 默认直接轻优化行为以免旧测试弹窗卡住：先看旧测试对 `#btn-optimize` 断言——若旧测试直接点 `#btn-optimize` 期望不弹窗直接返回 b64，则保留 `#btn-optimize` 原行为，在旁边新增「高级优化」按钮 `#btn-advanced-optimize` 打开高级压缩选项卡）。优化结果对比提示原大小 → 新大小、减少百分比；若新文件更大则提示保留原文件。
- PDF/A-2b 与预检 `crates/pdf-core/src/preflight.rs`：
  - 内置真实 sRGB ICC 字节文件（开发期从可靠开源/标准 ICC 来源生成并入库 `crates/pdf-core/assets/sRGB-v2.icc`，~3KB）。
  - `pdfa_convert(doc_id)`：检查所有页字体嵌入（遍历页 `/Resources` 递归 Form `/Resources` 的 `/Font`：未嵌入 Type1 TrueType（无 `/FontFile` `/FontFile2` `/FontFile3`）列表记录并做兜底处理——提供选项「将未嵌入字体页光栅化为 300dpi 图像 + 原文字隐形文字层（RenderMode=3）」或「继续（预检报告不通过字体嵌入项）」，默认先把能嵌入的标准字体/已有嵌入保留，对非嵌入 Base14 字体提供光栅化保真转换选项使输出满足字体全嵌入），写入 `/OutputIntents`（`/Type /OutputIntent` `/S /GTS_PDFA1`（PDF/A-2 同样用 `GTS_PDFA1`）`/OutputConditionIdentifier (sRGB)` `/DestOutputProfile <icc stream ref>`，ICC stream dict `/N 3` + FlateDecode 压缩 ICC 数据）+ XMP 流包含 `<pdfaid:part>2</pdfaid:part><pdfaid:conformance>B</pdfaid:conformance>`、确保 `!doc.is_encrypted()`、移除 `/Encrypt`（工作字节本来不加密）、按用户选项剥离 `/JavaScript`。`pdfa_check` 升级为真检查 7 项：未加密、存在 XMP 含 `pdfaid:part` 且 conformance 合法、`/OutputIntents` 存在且带有效 ICC 流（长度>0 且 `/N` 正确）、所有页字体全部嵌入、不存在 `/JavaScript` 或加密字典、所有页 MediaBox 有效——报告 `pass: bool, issues: Vec<String>, checks: Vec<(String, bool)>`。旧 `pdfa_check` 返回 `PdfaReport` 若旧测试读固定字段，保留原字段并新增字段（`#[serde(default)]` 或结构体新增字段序列化无影响）。
  - Preflight `preflight_report`：返回结构化报告 `{ page_count, page_size_min_max, missing_trimbox_pages, missing_bleedbox_pages, low_dpi_images: Vec<{page, dpi}>, unembedded_fonts: Vec<String>, out_of_bounds_annots: Vec<{page}>, has_js, has_attachments, encrypted, issues: Vec<{severity, message, page?}> }`，前端报告面板点击问题跳页定位；`pdfa_check` 按钮（旧 `#bs-pdfa-check` 与 `#bs-pdfa` 保留原 ID 绑定）展示详细检查项列表。

### M9 全格式离线互转 + OFD（`feat/pro-m9-convert-ofd`）
- 依赖：`zip = { version = "2", default-features = false, features = ["deflate"] }`（写 OpenXML/OFD ZIP 与读 DOCX/XLSX/PPTX/OFD，纯 Rust deflate 无 C 依赖；版本按 Cargo 解析兼容固定）放入 `pdf-core`。
- 图片导出 `export_images(doc_id, pages, format, dpi, quality, out_dir, prefix)`：PDFium 渲染指定页到像素 → PNG/JPG/BMP/TIFF（多页合一多页 TIFF 或逐页 TIFF）/WebP 写盘（用 `image` crate 编码器，Tiff 多页用 `image::codecs::tiff` 或逐页标准命名；WebP 用 image webp encoder）。返回输出文件路径列表。
- 图片转 PDF `images_to_pdf(paths, page_size, orientation, margin_pt, jpeg_quality, out_path)`：用 `image` 解码 → 用 lopdf `embed_image` feature（`Cargo.toml` 已有 `features = ["embed_image"]`！lopdf 自带 `lopdf::...` image embedding 工具或直接用 PDFium `FPDFPageObj_NewImageObj` + `FPDFImageObj_SetBitmap` 把解码后的 RGBA/RGB 位图写入新 PDF 页——PDFium 路径最稳、支持任意 image crate 解码格式，页尺寸按原图像素/72 或目标纸张 A4/Letter 等比适配居中，插入到新建 PDFium 文档 `FPDF_CreateNewDocument` + `FPDFPage_New` + `FPDFPage_InsertObject` + `GenerateContent` 再 `FPDF_SaveAsCopy` 输出字节写盘）。
- PDF→图片/PPT/Word/Excel OpenXML 写入器（`crates/pdf-core/src/ooxml.rs` 拆子模块 `docx.rs` `xlsx.rs` `pptx.rs`）：
  - 公共底层：`write_zip_files(files: Vec<(String, Vec<u8>)>) -> Result<Vec<u8>>` 用 `zip` crate `ZipWriter` 生成合法 ZIP。
  - `layout_pdf_pages` 数据源：用 PDFium `FPDFText_GetText` + CharBox 按 y 容差（字号*0.4）聚类文本行、按 x 间隙聚类词/块，得到每页 `{ w_pt, h_pt, lines: [{ text, x, y, w, h, size, color, font_bold }], images: [{ bbox, png_bytes }] }`（图片通过 PDFium 对象导出 PNG 字节）。
  - **PDF→Word**：
    - `layout`（版式优先）模式：`word/document.xml` 每页段落设置精确行距/段前距按 y 推进（或用相对段落绝对定位文本框 `w:pict/v:textbox` / `w:drawing/wp:anchor` 文本框——Word 对绝对定位文本框兼容性最好的是 VML `v:shape style="position:absolute;margin-left:...pt;margin-top:...pt;width:...pt;height:...pt" ` 放在页首段落锚定，Word 打开位置精准且可编辑；同时嵌入图片用 `w:drawing` inline/anchor 或同法 `v:shape` `v:imagedata`），生成 `[Content_Types].xml`、`_rels/.rels`、`word/_rels/document.xml.rels`、`word/document.xml`、`word/styles.xml`（Normal 字体设 Noto Sans SC/微软雅黑），XML 转义严格处理 `&<>"'` 与非法 XML 控制字符。
    - `flow`（编辑优先）模式：按行序生成普通 `w:p` 段落与 `w:r`（保留 `w:rPr` 字号 `w:sz`（半磅）/颜色/粗体，段落间距近似），表格区域若检测到水平线围合则输出 `w:tbl`。
  - **PDF→Excel**：提取每页文本块（行内词按 x 排序），检测页面矢量水平/垂直线（从 PDFium PATH 对象 bounds 收集横平竖直线段）构建网格线坐标，把文本块按中心点落入网格单元（或用 y 聚类行 + x 列锚点对齐），数字字符串（支持逗号千分位、小数、百分号）写 `<c t="n"><v>...</v></c>`，文本写 inline string `<c t="inlineStr"><is><t xml:space="preserve">...</t></is></c>`，设置列宽 `<cols>`。每个 PDF 页一个 Sheet（Sheet 名 `第N页`）或合并单 Sheet 可选。生成完整 workbook.xml / rels / styles.xml / `[Content_Types].xml`。
  - **PDF→PPT**：每页一个 `<p:sld>`，`p:spTree` 内放文本块为 `<p:sp>`（`a:xfrm/a:off` 和 `a:ext` EMU 坐标：1pt = 12700 EMU；`<a:t>` 文本 run 带 `sz`（1pt=100 单位）、颜色 `srgbClr`），图片块为 `<p:pic>`（引用 `ppt/media/imageN.png` 及对应 `ppt/slides/_rels/slideN.xml.rels`）。`presentation.xml` `sldSz` 按 PDF 页 pt 尺寸转 EMU，保证比例不失真。提供「全可编辑」与「页面高清底图+文本」两种模式。
- Office/HTML/文本转 PDF：
  - `office_to_pdf(input_paths, out_dir)`：
    - 检测本机 Word/Excel/PowerPoint COM ProgID 是否注册（查注册表 `HKCR\Word.Application` 等，纯 Rust 读注册表或 `powershell Test-Path` 一次缓存）。本机有 Office 时**默认走独立隔离 PowerShell COM 脚本**（脚本内 `New-Object -ComObject Word.Application` 创建独立实例、`$w.Visible = $false`、打开文档（只读/不更新链接 `ConfirmConversions=$false`）、`SaveAs2`/`ExportAsFixedFormat` 输出 PDF、`Close`/`Quit` 并释放 COM，PowerShell 子进程超时（默认 120s）强杀——**绝不复用或杀掉用户正在运行的 Office 进程**，转换前后对比运行中的 Office PID 集合不变）。
    - 无 Office 时纯 Rust 回退解析器：
      - PPTX：zip 读 `ppt/presentation.xml` 的 `sldSz` 与各 slide `ppt/slides/slideN.xml` + rels → 解析 `<p:sp>`（`a:off`/`a:ext` EMU 坐标转 pt（÷12700）+ `<a:t>` 文本）、`<p:pic>`（rels 图片字节嵌入 PDF）、矩形 `<a:prstGeom>` 填充色 → PDFium 写页面对象生成 PDF（固定坐标直绘，质量高）。
      - XLSX：读 `xl/sharedStrings.xml` 与 `xl/workbook.xml` sheets + `xl/worksheets/sheetN.xml`（`c` 的 `r` 列行坐标、`t` 类型、`v` 值或 `is`）→ 按网格画边框线+文字到 A4 横向 PDF 页（超宽自动缩放适应页宽）。
      - DOCX：读 `word/document.xml` 遍历 `w:p`（段落 `w:jc` 对齐、`w:pPr/w:pageBreakBefore` 或 run 内 `w:br w:type="page"` 分页）与 `w:r`（`w:t` 文本、`w:b`/`w:sz`/`w:color`、`w:rFonts` 字体选择中文字体回退内嵌 Noto）+ `w:tbl` 表格按列宽排线绘制 → 简单流式排版分页（A4 默认或读 `w:sectPr/w:pgSz`）→ PDFium 写文字与线条生成 PDF。
  - HTML / 网页 / 文本转 PDF：
    - `.html`/`.htm`/URL：优先用 Windows 自带 Edge（在 `Program Files (x86)\Microsoft\Edge\Application\msedge.exe` 等路径探测）`--headless=new --disable-gpu --no-pdf-header-footer --print-to-pdf=<out.pdf> <file:///... 或 url>` 子进程生成矢量 PDF；若 Edge 不存在回退用本应用 WebView 环境把 HTML 文本简易排版为 PDF。
    - 纯文本 `.txt`/`.md`：读取文本（BOM/UTF-8/GBK 自动识别——`encoding_rs` 已有）按字号/页边距自动折行分页用中文 CID 字体写入新 PDF。
- OFD `crates/pdf-core/src/ofd.rs`：
  - 数据模型：`OdfDoc { pages: Vec<OdfPage> }`，`OdfPage { width_mm, height_mm, texts: Vec<OdfText { text, x_mm, y_mm, w_mm, h_mm, font_size_mm, color, font_name, dx_mm: Vec<f32>, dy_mm: Vec<f32>, matrix: [f32;6] }>, paths: Vec<OdfPath { segments, stroke, fill, line_width, matrix }>, images: Vec<OdfImage { x_mm, y_mm, w_mm, h_mm, data, ext, matrix }> }`。
  - `parse_ofd(zip_bytes) -> Result<OdfDoc, String>`：zip 打开找 `OFD.xml`（根条目可能包在唯一顶层文件夹下——处理无子目录或单顶层子目录两种情况），解析 `<ofd:DocBody><ofd:DocInfo>` 与 `<ofd:DocRoot>` 找 `Document.xml` 路径（或相对目录下 `Document.xml`）；解析 `Document.xml` 的 `<ofd:Pages><ofd:Page ID="..." BaseLoc="Pages/Page_0/Content.xml"/>` 与 `PageArea`（`PhysicalBox` `x y w h` mm）与 `Res` 资源文件（`DocumentRes.xml`/`PublicRes.xml` 中 `MultiMedia` 图片 `MediaFile` 相对路径、`Font` 字体名映射）。解析每页 `Content.xml` 的 `<ofd:Layer>`：
    - `TextObject`（`Boundary="x y w h"` mm、`Font` ID 引用字体名、`Size` mm、`FillColor` `Value="R,G,B"`、`TextCode` 内容、`DeltaX`/`DeltaY` 空格分隔 mm 偏移数组、`CGTransform` 可选）
    - `PathObject`（`Boundary`、`LineWidth`、`Stroke`/`Fill` 颜色、`AbbreviatedData` 路径指令 `M/L/C/B/Q/S/V/A/X` 等——先支持 M L C Q B S V H Z 常用指令，未知指令跳过并计数）
    - `ImageObject`（`Boundary` + `ResourceID` 映射到 MultiMedia 图像字节）。
  - OFD 查看与 OFD→PDF 共用转换器：`ofd_to_pdf_bytes(ofd_zip) -> Result<Vec<u8>, String>`：用 PDFium 新建文档，每页按 `PhysicalBox` mm×72/25.4 创建页面尺寸，把文本（用内嵌 Noto 中文字体，字号 mm→pt，mm 坐标转 PDF pt：OFD 坐标原点在左上、x 向右、y 向下；PDF 原点左下、y 向上，转换公式 `x_pt = x_mm*72/25.4`，`baseline_y_pt = page_h_pt - y_mm*72/25.4 - font_size_pt*0.85`（OFD TextCode 的 y 是基线位置还是左上角？GB/T 33190 中 TextObject 的 Boundary 是外接框，`TextCode` 的 `X` `Y` 属性指定**文字基线起点**（相对 Boundary 左上或绝对坐标需按规范验证：OFD 规范 TextCode X/Y 是相对页面还是相对 Boundary 原点的坐标——实现时参考本机 Foxit 或开源 OFD 样本实测校准！开发时可用 Python 生成最小 OFD 测试样本并用解析器自检边界合理性，确保文字在框内可读不重叠））写入 PDFium 文本对象，`PathObject` 用 `FPDFPath_*` 画路径，`ImageObject` 用 `FPDFImageObj_SetBitmap` 放图 → `FPDF_SaveAsCopy` 输出 PDF 字节。
  - PDF→OFD `pdf_to_ofd_bytes(pdf_bytes) -> Result<Vec<u8>, String>`：用 PDFium 提取每页文字行/块（位置 pt 转 mm `×25.4/72`、字号 pt 转 mm）与图片（bbox mm + PNG/JPG 字节），生成标准目录结构 ZIP：
    - `OFD.xml`（`<?xml version="1.0" encoding="UTF-8"?>` 根 `ofd:OFD` `Version="1.2" DocType="OFD"` 含 `ofd:DocBody` → `ofd:DocInfo`（`DocID` UUID、Title、Author、CreationDate）与 `ofd:DocRoot` `Doc_0/Document.xml`），按要求 `OFD.xml` 第一个写入 ZIP。
    - `Doc_0/Document.xml`（`ofd:Document` 含 `ofd:CommonData`（`ofd:MaxUnitID` 最大 ID、`ofd:PageArea` `PhysicalBox`、可选 `ofd:PublicRes` 路径 `PublicRes.xml`）与 `ofd:Pages` 每页 `ofd:Page ID` `BaseLoc="Pages/Page_N/Content.xml"`）。
    - `Doc_0/PublicRes.xml`（字体声明 `<ofd:Font ID="1" FontName="Noto Sans SC" FamilyName="Noto Sans SC"/>` 或指定中文字体名，图片 MultiMedia 声明放 PublicRes 或独立 DocumentRes.xml）。
    - `Doc_0/Pages/Page_N/Content.xml`（`ofd:Page` → `ofd:Content` → `ofd:Layer` 内 `ofd:TextObject`（ID 唯一、Boundary mm、Font="1"、Size mm、`<ofd:FillColor Value="0,0,0"/>`、`<ofd:TextCode X="0" Y="...">转义文本</ofd:TextCode>`）与 `ofd:ImageObject`）。
    - `Doc_0/Res/imageN.png` 图像资源。
  - 自生成 OFD 用自身 `parse_ofd` 读回验证页数、每页文字内容一致、并 `ofd_to_pdf_bytes` 再转 PDF 用 PDFium 渲染/提取验证。OFD 入口 UI：打开文件对话框过滤器加 `OFD (*.ofd)`，后端命令 `open_ofd_to_pdf_temp` 或前端 `openPath` 检测扩展名 `.ofd` 调 `convert_ofd_to_pdf_base64(path)` 直接载入内存 PDF 并记录来源路径（导出/另存为 OFD 在导出菜单新增项）。不伪造 OFD 电子签章。

### M10 数字签名 PAdES、QuickJS 沙箱与动作向导（`feat/pro-m10-sign-js-actions`）

#### A. 嵌入式数字签名（纯 Rust DER/CMS 编码 + Windows CNG 私钥签名）
- 依赖选择：不引 OpenSSL（避免 +5MB DLL 和编译环境坑）。在 `crates/pdf-core` 用 `rsa`/`sha2`（已在依赖中）+ 自写轻量 DER 编码器（约 150 行：TLV 长度编码、SEQUENCE `0x30`、SET `0x31`、OID `0x06`、INTEGER `0x02`、OCTET STRING `0x04`、BIT STRING `0x03`、UTCTime `0x17`、GeneralizedTime `0x18`、NULL `0x05`、context-specific tag `[0]`/`[1]`）构造 PKCS#7 `SignedData`。X.509 证书 DER 与 PKCS#12 私钥解密导入：
  - 方案优选 **Windows CNG/CryptoAPI（`windows-sys` crate，`Win32_Security_Cryptography` feature，`src-tauri` 侧）**：
    - 导入 `.pfx`/`.p12`：`CryptImportPFX`（或 `PfxImportCertStore`）得到 `HCERTSTORE`，遍历 `CertEnumCertificatesInStore` 找带私钥证书（`CertGetCertificateContextProperty(CERT_KEY_PROV_INFO_PROP_ID)`），取 `CERT_CONTEXT` 的 `pbCertEncoded/cbCertEncoded`（DER 证书原始字节）与 `CryptAcquireCertificatePrivateKey` 得 `NCRYPT_KEY_HANDLE`（标记 `CERT_NCRYPT_KEY_SPEC` 走 CNG `NCryptSignHash`，或 legacy CAPI `CryptSignHash`——统一优先 CNG `NCryptGetProperty` 判 `NCRYPT_ALGORITHM` RSA/ECDSA，RSA 用 `BCRYPT_PKCS1_PADDING_INFO { pszAlgId: BCRYPT_SHA256_ALGORITHM }` 调 `NCryptSignHash` 签 **SHA-256 摘要** 得到 PKCS#1 v1.5 签名）。
    - Windows 证书存储选择：`CertOpenSystemStoreW(null, "MY")` 枚举证书列出 `{ subject_cn, issuer_cn, not_before, not_after, has_private_key, serial, thumbprint_sha1 }`，签名时按 thumbprint 定位并打开私钥（支持 USB Key/U 盾插入后 Windows 证书存储中的硬件私钥，PIN 由 CSP/KSP 驱动弹出或用户提供）。
    - 自签证书生成：用纯 Rust `rcgen`（加 `rcgen = "0.13"`，含 `pkcs8`/`ring` 或纯 Rust `rsa` key 生成——`rcgen` 默认 ring C 汇编编译 MSVC 可行且快）生成自签 X.509 证书 DER 与 RSA-2048 私钥 → 用 CNG 或纯 Rust DER 编码成 PKCS#12（用 `pkcs12` 纯 Rust crate 或 Windows `PFXExportCertStoreEx` 导出加密 PFX 字节供用户保存 `.pfx`，同时把证书导入当前用户 `MY` 存储便于后续签名）。PFX 导入密码通过 Windows CNG `PfxImportCertStore` 处理（系统 API 直接解 PFX，不用自己写 PBES2/AES 解密！省去大量密码学代码与依赖）。
  - CMS SignedData 结构：
    - `ContentInfo ::= SEQUENCE { contentType OID 1.2.840.113549.1.7.2 (signedData), content [0] EXPLICIT SignedData }`
    - `SignedData ::= SEQUENCE { version INTEGER 1, digestAlgorithms SET OF AlgorithmIdentifier (sha256 OID 2.16.840.1.101.3.4.2.1 + NULL), encapContentInfo SEQUENCE { eContentType OID 1.2.840.1.113549.1.7.1 (data) }（ detached 签名省略 eContent ），certificates [0] IMPLICIT SET OF Certificate (放签名证书 DER + 可选链证书 DER), signerInfos SET OF SignerInfo }`
    - `SignerInfo ::= SEQUENCE { version INTEGER 1, sid IssuerAndSerialNumber SEQUENCE { issuer 证书DER里的issuer完整TLV原样切片, serialNumber INTEGER }, digestAlgorithm AlgorithmIdentifier(sha256), signedAttrs [0] IMPLICIT SET OF Attribute, signatureAlgorithm AlgorithmIdentifier (rsaEncryption 1.2.840.113549.1.1.1 NULL), signature OCTET STRING, ... }`
    - `signedAttrs`（对 **SET OF 的 DER 排序编码**进行签名，注意签名输入是 `SET OF` tag `0x31` 而不是 `[0]` tag `0xA0`）：包含 3 或 4 个 Attribute（按 DER SET 字典序排序，每个 Attribute 为 `SEQUENCE { attrType OID, attrValues SET OF value }`）：
      1. `contentType` OID 1.2.840.113549.1.9.3 → value `OID data (1.2.840.113549.1.7.1)`
      2. `messageDigest` OID 1.2.840.113549.1.9.4 → value `OCTET STRING (sha256(bytes[0..byte_range_1] + bytes[byte_range_2_start..]))` —— 消息摘要针对 **ByteRange 指定的原 PDF 字节**（不含 `/Contents` hex 字符串内部内容）。
      3. `signingTime` OID 1.2.840.113549.1.9.5 → value `UTCTime`（如 `261229123000Z`）
      4.（可选 PAdES B-B 要求）`signing-certificate-v2` OID 1.2.840.113549.1.9.16.2.47 → value `SEQUENCE { certs SEQUENCE OF ESSCertIDv2 { hashAlgorithm 默认 sha256 省略, certHash OCTET STRING(sha256(certDER)) } }` —— 加上此项即满足 **PAdES B-B** 基础属性要求！（注意加入后 SET OF 排序需按 DER 字节字典序对编码后的完整 Attribute TLV 排序）。
  - PDF 结构写入（增量更新）：
    1. 基于 lopdf 构造 AcroForm `/Fields` 增加签名域对象（或找到空白签名域）`/FT /Sig`、`/T (签名名)`、`/V` 指向 Sig 字典对象 ref、Widget `/Subtype /Widget` `/Rect`（可见签名框尺寸或不可见 `[0 0 0 0]`）`/Type /Annot` `/P` 页 ref，Sig 字典含 `/Type /Sig` `/Filter /Adobe.PPKLite` `/SubFilter /ETSI.CAdES.detached`（或 `/adbe.pkcs7.detached` 最大兼容性——Acrobat/Foxit 最通用的是 `/adbe.pkcs7.detached`，PAdES 也接受 CAdES：用 `/ETSI.CAdES.detached` 符合 PAdES 规范，Acrobat Reader DC 2015+ 均支持）、`/M` 日期字符串、`/Name`、`/Reason`、`/Location`、`/ByteRange [0 0 0 0]` 占位（先写成固定宽度字符串对象如 `/ByteRange [0 0000000000 0000000000 0000000000]` 方便按相同字节长度回填）、`/Contents <0000...>` 预留 hex 长度固定（如 16384*2 hex 字符）。
    2. **增量更新实现**（保证 ByteRange 原字节不被重写）：取当前未签名工作字节 `base`（以 `%%EOF` 结尾，找出上一个 startxref 偏移 `prev_xref` 或直接解析现有 xref 偏移），用 `lopdf` 加载 `base`、加入新对象与更新后的 Catalog/Pages/AcroForm 字典后，把 lopdf 序列化后的完整文件中对象偏移表提取出来只写变更对象 + xref 增量表 + trailer（`/Prev prev_startxref` `/Size max_id+1` `/Root` `/Info` 原引用）追加到 `base` 尾部——用 lopdf 的 `Document::save_to` 不支持纯增量，因此自己写增量追加器：
       - 用 `lopdf` 序列化整个修改后 doc 到临时 `Vec<u8>`，用正则/扫描找到 `N G obj ... endobj` 块，仅挑出本次修改/新增的对象 ID（修改前记录现有 `max_id`，再加上本次改动的 `trailer.Root`、受影响页对象 ID 集合、`AcroForm` 字典 id、`Sig` 字典 id、签名域 id、新外观流 id）写入增量 body（从 `base.len()` 偏移开始记录每个写入对象的 `obj_offset`）。
       - 写增量 xref 段（经典 table xref：`xref` + 每个连续区间 `start count` + 每项 20 字节 `0000000000 00000 n \r\n` 行）→ 写 `trailer << /Size ... /Root R /Prev old_xref_pos >>` → `startxref\n<增量xref起始偏移>\n%%EOF\n`。
       - 计算增量部分里 `/ByteRange` 字面量位置（搜索 `/ByteRange [` 最后一个匹配）和 `<hex>` 占位位置，计算真实 `ByteRange = [0, contents_hex_lt_offset, contents_hex_gt_offset_plus_1, file_total_len - end_offset]`（其中 `contents` 的 hex 字符串起止为 `<` 之后第一个 hex 字符到 `>` 前）。由于回填后的 `/ByteRange` 数字位数可能比占位短，**用前导零填充到与占位完全相同的字节宽度**（PDF 规范 Integer 不允许前导零？PDF 规范 Integer 是 `+?-?d+`，部分解析器对前导零整数严格报错——**更稳妥做法**：先在增量里写好 `ByteRange` 的**字节偏移占位定长文本对象**？标准做法是：先确定文件总长度与占位位置（文件总长度 = 增量序列长度 + 固定补位填充长度），把 ByteRange 初始写成不含前导零的固定宽度不可能，因为位数固定为比如 12 位带前导零——PDFium/Acrobat 实测前导零整数 `00001234` 通常能读但非严格合法；**零风险方案**：两趟法！第一趟构造好增量字节（ByteRange 先填 `[0 0 0 0]`），找到 `/Contents` 的 `<` 和 `>` 的精确字节偏移（用全文搜索最后一个 `/Contents` 键定位，极可靠），真实 `ByteRange = [0, lt_offset, gt_offset+1, total_len - (gt_offset+1)]`；然后**重新序列化增量 trailer/对象**，要求填充后的 `/ByteRange` 字符串字节长度与第一趟完全相同——可以通过在文件末尾 `startxref` 之前补一个 PDF **注释行 `% padding ....`**（`%` 注释行长度自由可调，用来把 `gt_offset` 对齐或者调整 ByteRange 字符串宽度至一致？注释放在 ByteRange 之后不影响 ByteRange 前面偏移 `lt_offset`，但 `total_len` 会随注释长度变化从而改变第三个/第四个数字宽度！**定长填充技巧**：`ByteRange` 保持初始格式 `[0 A B C]` 其中 A、B、C 的十进制位数**通过文件末尾填充块精确补齐到固定宽度**：选择预留总长度使 A、B、C 都恰好占 10 位数字——**前导补空格？不行；在 ByteRange 数组元素间补空格不会改变数字本身宽度！**）——**终极简单可靠方法（业界标准做法）**：先把整个增量 PDF 生成完整字节（ByteRange 暂时写 `[0 0 0 0]`），找到 `/ByteRange [` 到 `]` 的区间，直接原地改写为等长的字符串：用一个定宽格式，例如初始写入 `"/ByteRange [0 0000000000 0000000000 0000000000]"` 且**在 ByteRange 前后各填充一个固定的 PDF 注释**？前导零问题：PDF 规范 7.2.2「Integer object：optional sign followed by one or more decimal digits」，Adobe 和 PDFium 对前导零整数解析均为合法（C 解析器 `strtol` 直接读），lopdf 与 pdfium 都支持；为了更严格，可以**通过调整填充注释长度，使真实 `A`（10 位数不补零，若不足 10 位则调整尾部填充长度把文件总大小推大到刚好进位？不划算）**——最简单且 100% 合法无争议的两趟不动点算法：迭代 2 次计算 `/ByteRange [0 {a} {b} {c}]` 字符串，每次用真实数字替换（长度变化 `delta` 字节），同时调整尾部 padding 注释行字节长度使**文件总长度与 `/Contents` 后的 `gt_offset` 保持不变**（即让 ByteRange 占位区域长度始终固定：直接在 ByteRange 内部用空格填充凑齐定长！PDF 数组元素之间任意多个空白字符完全合法且严格符合规范！例如初始占位 `/ByteRange [0 0 0 0]` 长度太短时，直接先写 `/ByteRange [0          0          0          0]`（数字之间放 10 个空格），真实替换时每个数字后补空格到固定 12 字符宽度（右对齐补空格：`format!("{:<12}", a)`），**没有前导零且宽度绝对固定**！完美解法！）。
    3. 回填 `/Contents`：把 hex 编码的 CMS DER 字节写入 `<...>` 区域，剩余预留空间补 ASCII `'0'`？多余 `'0'` 会被当成 DER 数据解析导致尾部垃圾——PKCS#7 解析器按 DER 结构长度解析首个完整结构后忽略尾部零填充字节（标准 PDF 签名做法就是 Contents 不足补 `00` 字节，Adobe/PDFium 验证器都按 DER 长度读取），因此剩余预留位补 ASCII `'0'`（偶数个形成 `00` 零字节）是 PDF 标准惯例！写入后文件长度字节不变，ByteRange 依然精确有效。
  - 可见签名外观：为 Widget 写 `/AP` `/N` Form XObject 流（bbox = Rect 尺寸），绘制边框、浅灰/浅蓝底、印章图片（若有）和中文文字行（「数字签名：姓名」「签署时间：YYYY-MM-DD HH:mm」「原因：...」「位置：...」+「签名验证有效后显示」）。外观流内嵌中文字体：`pdf-core` 端需要写带中文字体的 PDF 内容流——在 M2 已经实现过 `pdf-core` 或 `src-tauri` 中文写入；签名模块在 `src-tauri`（能调 PDFium 写外观文字对象进 Form 或用 PDFium 页内外观生成），或 `pdf-core` 提供 TTF 子集嵌入 FontFile2 + CIDFontType2 + ToUnicode 写入器（**建议在 `pdf-core` 写一个纯 lopdf 的 TTF 子集嵌入字体工具 `embed_ttf_font`**，这样 `pdf-core` 的水印/页眉页脚/批注 AP/OFD/签名外观/测试在 **Linux CI 无 pdfium.dll 环境也能写中文并测试**！这比只在 `src-tauri` 写中文更通用！）。
    - 决策补充：`pdf-core` 增加 `font_embed.rs`（纯 Rust，用 `ttf-parser` 解析 TTF cmap 把字符串转成 GID，构建 Type0 `/Encoding /Identity-H` 父字体 + CIDFontType2 子字体（`/CIDToGIDMap /Identity` 如果 CID=GID；或 CID=Unicode codepoint + 显式 CIDToGIDMap 流）+ ToUnicode CMap + FontDescriptor + `/FontFile2` 嵌入 TTF 流（用 `subsetter` 或整字体流；为省事与兼容可嵌入整子集 TTF（已预子集 ~3MB，文档里每页共享同一个字体对象只嵌一次！单份 PDF 多嵌几次才大——必须全局复用一个字体对象：在文档级缓存 `Ref` 重用 `/BaseFont` 名称，整份文档只嵌一份 ~2.5MB TTF 或子集到本次文档实际用到的字符！用 `subsetter` crate 按文档累计用到的 GID 集合做真正子集嵌入 → 每份文档只增 **30–200KB**，极小且 Linux 纯 Rust 可测！））。然后在 `pdf-core` 内就能纯 lopdf 给任意内容流/外观流写中文文本（`BT /F_cjk size Tf ... Tm <hex_gids> Tj ET` 配 CID=GID + ToUnicode GID->Unicode + 真 subset TTF）！这比 PDFium `LoadCidType2Font` 更干净、跨平台可测、子集体积小。
    - **M2 技术路线定稿**：中文文本写入统一走 **`pdf-core/src/font_embed.rs` 纯 lopdf TTF 子集嵌入 + CIDFontType2 (`Identity-H`, CID=GID, 真 CIDToGIDMap=/Identity 若子集重排 GID 或显式 CIDToGIDMap 流, ToUnicode CMap) + `/FontFile2`**，水印/页眉页脚/新文字/批注 FreeText AP/图层文字/OCR 隐形文字（`Tr 3` 渲染模式即不可见）/签名外观/OFD 转换全部共用这一个经过 Linux CI 测试的写入器；PDFium 负责文字**读取与字符几何**（验证读回一致）与页面对象删除/插入。`subsetter` crate（Rust 社区成熟 TrueType 子集库，支持 glyf）若接入有 API 风险，备选直接用 `ttf-parser` 读取 glyph outline 自写小型 glyf/loca/hmtx/maxp/head/hhea/cmap/name/post OS/2 子集生成器（约 250 行）——实施 M2 时先用 `subsetter` crate 试，单测跑通即定。
  - 签名验证 `verify_pades_signature(pdf_bytes, sig_index)`：
    - 解析签名域与 `/Contents` DER → 解析 ByteRange → 计算 sha256 摘要与 `signedAttrs` 中 `messageDigest` 比对、用 `signedAttrs` DER（`0x31` SET tag）的哈希 + 公钥 RSA 验签（公钥从 signerInfo 对应证书 DER 解析 SubjectPublicKeyInfo：用 `x509-parser` crate（纯 Rust）解析证书提取公钥 n,e 与颁发者/序列号/有效期/subject CN，用 `rsa` crate `PublicKey::new(n, e)` 做 PKCS#1 v1.5 验签）→ 数学签名有效标志 `signature_valid`。
    - 检查文件总长度 vs ByteRange 末尾：若 `ByteRange[1]+ByteRange[2] < file_len`，提取签字之后的增量字节，解析增量中新增/修改的对象（用 lopdf 对比或直接列出增量对象数量与是否修改了签字覆盖的页对象）→ `modified_after_sign: bool` 与修改说明。
    - 证书链信任（在 `src-tauri` Windows 侧）：`windows-sys` `CertGetCertificateChain` + `CertVerifyCertificateChainPolicy`（policy `CERT_CHAIN_POLICY_BASE` / Authenticode）用 Windows 系统根存储判断证书是否受信/过期/自签名未信任，返回 `trust_status`（`"trusted" | "untrusted_root" | "expired" | "revoked_offline_unchecked"`）。在 `pdf-core` 跨平台侧至少判断有效期与自签名状态。
    - 前端签名面板列出所有签名域（包括未签名的空签名域可点击「签署此域」），显示绿色/黄色/红色徽标与详细验证项；新增/重签 `sign_pdf_pades(doc_id, options)` 返回新 base64 写入工作字节并支持「另存已签名 PDF」（注意已签名文件若再 `save_document_ex` 全量重写 lopdf 会破坏前面签名的 ByteRange——**已签名文档保护**：一旦文档含有有效 ByteRange 签名，任何后续非增量修改都必须弹确认「修改文档将使现有签名失效或产生增量修订」并在 InfoBar 提示；纯修改副本时默认「另存副本（保留原签名记录）」）。
- PDF JavaScript 引擎（`src-tauri/src/js_engine.rs` 用 `rquickjs`）：
  - Cargo `rquickjs = { version = "0.9"（或最新稳定兼容 MSVC 的版本，Cargo.lock 固定）, features = ["std"] }`（不带 `futures` 异步即可同步执行；QuickJS C 由 rquickjs-sys 用 cc 编译）。
  - 沙箱配置：`Runtime::new()` → `runtime.set_memory_limit(16 * 1024 * 1024)` → `runtime.set_max_stack_size(256 * 1024)` → 设置 interrupt handler（用 `std::sync::Arc<std::sync::atomic::AtomicBool>` deadline：记录 `Instant::now()`，超过 1500ms 返回 `true` 中断执行）。在 `Context::full()` 的 realm 中只注入白名单宿主函数（QuickJS 内置标准库 Object/Array/Math/JSON/Date/RegExp 等默认存在且纯内存安全；**不注入任何 fs/os/process/fetch/loadScript**，并确认全局没有暴露 C 模块 loader）。
  - 宿主桥接用「操作队列 + 快照状态」双向传递，避免 JS 同步执行中跨语言回调持锁死锁：
    - 执行前把当前文档上下文 JSON（`numPages`、`pageNum`（1 基）、字段快照数组 `{ name, value, values, type, options, readonly, required, rect, page, hidden, print }`、书签/选中文字等）注入 JS 端预置的 `__docState` 对象，并加载一段 JS 适配层（定义 `Doc`/`Field`/`App` 对象与 `AFSimple_Calculate`/`AFNumber_Format` 等函数，操作 `__docState` 并把副作用 push 到 `__effects` 数组）。
    - JS 执行完毕后，Rust 从 context 读回 `JSON.stringify({ fields: __docState.fields, effects: __effects, consoleLogs: __logs, returnValue: ... })`，反序列化为 Rust `JsRunOutcome { field_changes: Vec<(String, FieldChange)>, effects: Vec<JsEffect>, logs: Vec<String>, error: Option<String> }`。
    - `JsEffect` 枚举白名单：`Alert { message }`（前端弹 toast/modal）、`Print`（前端触发打印流程，需用户确认）、`ExecMenu { name }`（映射白名单命令）、`GoToPage { page }`、`SaveAs`（前端另存对话框）、`DeletePages { pages }`（必须用户确认弹窗后执行）、`SetTimeout`（转成延迟队列或提示不支持定时器循环，安全）。
    - 文档脚本来源：`/Names /JavaScript` 名称树中的脚本与 `/OpenAction` `/AA` JavaScript 动作（`pdf-core` 用 lopdf 提取脚本字符串数组），默认不执行；打开文档检测到脚本时后端 `open_document` 或 `get_doc_js_info` 返回 `has_js: true, script_count`，前端显示 InfoBar「此 PDF 包含 JavaScript 脚本（已安全拦截）」+ 按钮「允许本次会话运行脚本」，用户点击后才调用 `run_doc_js(doc_id)` 执行文档初始化脚本，字段 `K/F/V/C` 与按钮动作在表单交互时若会话允许脚本则执行（或每次允许表单交互时提示一次）。
  - JS 控制台 UI：`#js-console-modal`（或用 `openModal` 的 textarea 字段模式 + 历史日志区域），执行按钮调 `run_js_snippet(doc_id, code, context)`，展示返回值/日志/错误与字段变更预览；「从 .js 文件运行」按钮用 dialog 选 `.js` 文件 `read_file_base64` 读取后在同一沙箱执行。前端绑定不破坏旧按钮。
- 动作向导（`src-tauri/src/actions.rs` + `src/modules/actionWizardUI.js`）：
  - 动作数据结构 JSON（`serde_json`）：
    `ActionDef { id: String, name: String, steps: Vec<ActionStep> }`，`ActionStep { kind: String, params: serde_json::Value, enabled: bool }`。
  - 步骤种类（`kind`）：`open_files`（由运行输入给定文件列表，步骤参数可含子目录过滤/排序）、`convert_from_office`（非 PDF 输入转 PDF）、`ocr`（lang, dpi, pages）、`optimize`（preset, target_dpi, jpeg_quality, gray）、`watermark`（text, font_size, opacity, rotation）、`header_footer`、`encrypt`（user_password, permissions——参数密码在动作文件导出时可留空，运行时弹窗补输）、`decrypt`（password——同上运行时询问）、`remove_password`、`redact_keywords`（keywords 数组，自动搜索+真脱敏）、`flatten_annots`、`rotate`（angle, pages）、`resize_pages`（size, mode）、`metadata`（title/author/subject）、`add_bookmarks_from_titles` 或正则、`insert_blank` 不需要批处理可去掉、`sign_pades`（cert_thumbprint 或 pfx_path + reason，密码运行时询问）、`export_format`（format: pdf/docx/xlsx/pptx/png/jpg/txt/ofd）、`rename_pattern`（prefix/suffix）。精简为 18 个真实可用步骤，每个都调用已实现的引擎函数，不写空步骤。
  - 执行器 `run_action(input_paths, out_dir, steps_json, action_options_json, overwrite)`：
    - 后台任务（复用进度任务表 `TASK_JOBS` + `get_action_job(job_id)` 轮询 + `cancel_action_job` / `pause_action_job`）：每个文件独立加载（`pdf_core::load` 或 PDFium 转换，对输入加密 PDF 若密码参数提供则先解锁），顺序执行启用的 steps；**单文件出错 catch 住记入 `errors: Vec<{ file, error }>` 继续下一个文件**；输出默认写到 `out_dir`（不覆盖原文件除非 `overwrite=true`），文件名按规则生成 `<stem><suffix>.pdf` 或导出格式扩展名。
    - 动作 CRUD 存储在前端 `localStorage`（`pdfstudio-actions-v1`）并支持导入/导出 `.json` 文件；动作向导对话框 `#action-wizard-modal` 为全尺寸专业对话框：左列「可用命令」分类列表带「添加 →」按钮，中列「动作步骤」上下移动/删除/启用勾选/参数编辑按钮（复用 `openModal` 多字段表单编辑每个步骤参数），右列或顶部「要处理的文件」（添加文件/添加文件夹——文件夹读取新后端命令 `list_pdf_files_in_dir(dir, recursive) -> Vec<String>` 递归收集 `.pdf`/`.ofd`/`.docx`/`.xlsx`/`.pptx`/图片，注意防路径符号链接循环）与「输出位置」「命名规则」「运行」「保存动作」按钮；运行中显示进度条、当前文件、已完成/失败计数、可点「停止」，结束弹出摘要并可导出 CSV 日志。

## 7. 里程碑顺序与依赖

1. **M1**（地基：权威字节/撤销/密码解锁/PDFium FFI 安全封装/解密工作流）——必须先合并。
2. **M2**（`pdf-core` TTF 子集嵌入中文写入器 + PDFium 字符几何选择层 + 精确搜索 + 替换乱码出口）——依赖 M1 工作字节。
3. **M3**（批注立即写入/选择移动/全类型批注 QuadPoints/回复审阅/XFDF/真压平 + 真实大纲书签树）——依赖 M1/M2。
4. **M4**（文字对象真删除原位中文编辑/图片对象精确编辑/矢量编辑/底层水印与 Bates/两阶段真脱敏含像素擦除）——依赖 M1/M2。
5. **M5**（全类型 AcroForm 填写、设计器、FDF/XFDF/CSV 数据）——依赖 M1/M2。
6. **M6**（抓手/双页/Loupe/标尺/视图旋转/缩略图拖拽/五页面框/图层 OCG 开关/附件面板/Portfolio）——依赖 M1。
7. **M7**（并排双窗格比较、Myers 文本 diff 报告、像素差异热力叠加、比例尺工程测量）——依赖 M1/M2。
8. **M8**（内置最小 Tesseract+fast 中英模型、整文档可取消 OCR 中文不可见层、高级图像重采样压缩、PDF/A-2b 真 ICC+字体嵌入与规则检查、Preflight 预检）——依赖 M1/M2。
9. **M9**（图片互转、PDF→Word/Excel/PPT 纯 Rust OpenXML、Office COM 隔离转换+纯 Rust 回退、HTML/TXT 转 PDF、OFD 查看与双向互转）——依赖 M1/M2。
10. **M10**（嵌入式 `/Sig` ByteRange CMS/PAdES 签名 + Windows CNG 证书/PFX/U 盾 + 手写签名外观与验证面板、QuickJS 沙箱 + 表单 JS 事件与控制台 + 默认拦截授权 InfoBar、动作向导 18 步可视化批处理）——依赖 M1–M9 的各引擎函数。

每个里程碑一个 PR（若单 PR 过大可拆 Mx-a/Mx-b 连续子 PR）。全部完成后做最终验收：全量 Rust 测试、全部新旧 Playwright 测试、真 Tauri release 二进制非 mock 全流程冒烟（中文编辑/真脱敏/PAdES 签名/OCR/转换/OFD/JS 拦截确认/动作批处理）、NSIS ≤40MB 与 7z 资源核验、release-artifacts 最终包 SHA-256 报告。
