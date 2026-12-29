# M2 中文 CID 字体子集嵌入 + 文本选择层/精确搜索 实施计划

> Spec: `docs/superpowers/specs/2026-12-29-pro-pdf-editor-design.md`（§4.3 定稿路线：中文写入统一走 `pdf-core/src/font_embed.rs` 纯 lopdf TTF 子集嵌入）。
> 前置状态：M1 已合并到 `main`，从同步后的 `main` 建分支 `feat/pro-m2-cjk-text-layer`。版本保持 `0.1.0`，PR 更新 `CHANGELOG.md` 与 `README.md`。

## 已备好的资产（全部验证过）
- 基础子集字体：`C:\Users\shenliuyu\Documents\Qoder\2026-12-29\ac81db29\m2-font-tool\NotoSansSC-BaseWithCmap.ttf`
  - 2,241,632 字节（2.14 MiB），来自 Google Fonts 官方静态 `NotoSansSC-Regular` TTF（非可变 `glyf`），经 Typst `subsetter` 子集为 7,718 字形（GB2312 6763 汉字+符号+ASCII+全角+希腊+常用数学标点），再由 Python 附加 `cmap` format 12 并重算 `head.checkSumAdjustment`，`ttf-parser` 实测 `glyph_index` 25/25 命中、`upem=1000`。
  - 自带 `cmap` 所以运行期可以再次 `ttf-parser::Face::parse` + `subsetter::subset` 做「按文档实际字符二次子集」！
  - 字体许可证文件：`C:\Users\shenliuyu\Documents\Qoder\2026-12-29\ac81db29\m2-downloads\noto\OFL.txt`（SIL OFL 1.1，原样字节来自 GitHub OFL.txt）。拷入 `crates/pdf-core/assets/OFL-NotoSansSC.txt` 随仓库分发（满足 OFL 第 2 条）。
  - 制作脚本存档：`m2-font-tool/src/main.rs`（编译参数 `subsetter = { version="0.2.6", default-features=false }`、`ttf-parser="0.25"`）。仓库内放一份 `scripts/build-base-font-subset.md` 或在 README/注释中说明字体来源与生成方式（简短即可）。
- 运行期依赖加入 `crates/pdf-core/Cargo.toml`：
  - `subsetter = { version = "0.2.6", default-features = false }`
  - `ttf-parser = "0.25"`
  - 两者纯 Rust、无 C 编译、Linux CI 直接通过。`subsetter` 自身只用 rustc-hash，包体增量很小。
- `subsetter` API（已从源码核实）：
  - `GlyphRemapper::new()` 自动 remap gid 0（`.notdef` 占新 gid 0），随后 `remap(old_gid)` 按调用顺序分配 1..N；`remapper.get(old_gid) -> Option<u16>` 取新 GID。
  - `subset(&data, index: u32, &remapper) -> Result<Vec<u8>, subsetter::Error>`；支持 TTC 时传 `index`（TTC 原生支持，不必手工拆 sfnt！`ttf_parser::Face::parse(&data, index)` 同样支持 TTC）。
  - 产物移除 `cmap`，所以我们在 PDF 中写 **Type0 (`/Encoding /Identity-H`, CID = 新 GID) + CIDFontType2 (`/CIDToGIDMap /Identity`) + `/ToUnicode` CMap（新 GID → Unicode UTF16BE）+ `/W` 字宽数组 + FontFile2 嵌入子集**。文本串写 hex `<gid1hex4 gid2hex4...>`（无空格紧凑大写 HEX）。

## 核心模块 `crates/pdf-core/src/font_embed.rs` 接口

```rust
pub const DEFAULT_CJK_TTF: &[u8] = include_bytes!("../assets/NotoSansSC-BaseWithCmap.ttf");

pub struct EmbeddedFont {
    pub font_ref: lopdf::ObjectId,        // Type0 父字体对象 id
    pub name: String,                     // 页资源名如 "F_cjk0"（调用方写入页 Font 字典时分配唯一名）
    pub char_width: std::collections::HashMap<char, f32>, // 每字符 1000 归一字宽
    pub char_gid: std::collections::HashMap<char, u16>,   // char -> 新 GID
}

pub fn load_font_bytes(font_bytes: &[u8], face_index: u32) -> ttf_parser::Face<'_>; // 内部辅助
pub fn find_system_cjk_font_for_chars(missing: &std::collections::BTreeSet<char>) -> Option<(Vec<u8>, u32)>;
//   在 Windows Fonts 目录探测 simsun.ttc / msyh.ttc / simhei.ttf（跨平台非 Windows 返回 None），检查 fsType 非 0x0002 受限嵌入。
pub fn embed_cjk_font(doc: &mut lopdf::Document, chars: &std::collections::BTreeSet<char>, base_font_bytes: Option<(&[u8], u32)>) -> crate::Result<EmbeddedFont>;
//   实现细节：
//   1. 选 base font（None 则用 DEFAULT_CJK_TTF index 0）；对每个 ch 查 face.glyph_index(ch)（gid!=0），收集 GID 列表。
//   2. 对不在 base 字体 cmap 中的 missing 字符，若有系统字体则只给这些字符生成第二个回退字体（简化：或统一对整串用系统字体嵌入；在 write_cjk_text 层按 run 拆字体最干净——为控制复杂度，embed_cjk_font 支持传入 custom font_bytes+index；上层 write_cjk_text_for_pages 先检查覆盖率：base 覆盖 >= 所有字符走默认，否则对缺失字符单独 embed 一个系统字体并拆段写 Tj 切换 Tf）。M2 首版建议简单稳妥：若 base 覆盖不全且有系统字体，则本次文本整段用系统 TTF（保持单字体单串，OFD/OCR 识别也能正常读），无系统字体（如 Linux 测试环境只有内嵌字体）则 base 缺失字符回退为内嵌空格 GID 并在 ToUnicode 映射为空格（避免问号乱码）。
//   3. 构造 GlyphRemapper（按 old_gid 排序或字符排序固定顺序 remap），调 subsetter::subset(font_bytes, face_index, &remapper)。
//   4. 构建 FontFile2 Stream（dictionary!{"Length1" => sub.len() as i64}），stream.compress()（忽略 Err 若失败也能用）。
//   5. 用原 face 的 ascender/descender/units_per_em/capital_height/global_bounding_box 换算 1000 单位写 FontDescriptor（Flags 32, StemV 80, ItalicAngle 0）；PostScript BaseFont 名取 `/PSFontName` 清理为 ASCII 字母数字加 `AAAAAA+` 前缀（禁止空格/非法 PDF Name 字符）。
//   6. `/W` 数组：收集 (new_gid, w1000) 按 new_gid 升序排列，把连续 new_gid 合并成 `start_gid [w1 w2 ...]` 形式（紧凑且 PDFium/pdf.js 原生解析）。
//   7. ToUnicode CMap 字符串：标准 `/CIDInit /ProcSet findresource begin ...` 模板，`1 begincodespacerange <0000> <FFFF>`，bfchar 每 ≤100 条分块（`N beginbfchar ... endbfchar`），`<gid4HEX> <UTF16BEHEX>`；Stream::compress() 后入 doc。
//   8. CIDFontType2 + Type0 字典入 doc，返回 EmbeddedFont。

pub fn attach_font_to_page(doc: &mut lopdf::Document, page_id: lopdf::ObjectId, font: &EmbeddedFont) -> crate::Result<String>;
//   解析页面继承 Resources（注意 /Resources 与 /Font 都可能是 Reference！），深拷贝后分配未占用的资源名（如已有 F_cjk0 则用 F_cjk1），只往 Font 字典 set 新键、不覆盖任何已有键，写回 page.Resources（若原 Font 是 ref 则直接更新该 ref 字典内容也可以，但合并克隆后内联写回 page Resources 最安全，不污染共享 Resources？若多页共享同一 Resources 字典 ref，直接改共享 dict 会导致其它页多出字体键——无害但稍微增大；内联克隆写回当前页 Resources 最安全不串页）。

pub struct TextRunSpec {
    pub x: f32, pub y: f32, pub font_size: f32,
    pub color: [f32; 3],          // 0..1 RGB（gray 调用方转 [g,g,g]）
    pub angle_deg: f32,           // 0 或 45 等
    pub invisible: bool,          // true -> 3 Tr
    pub target_width: Option<f32>,// 若 Some(w)：按估算宽度设 Tz = (w / measured_w * 100) 实现精确词框拉伸（OCR 层用）
    pub opacity_gs: Option<String>,// 若页资源已加 GS_wm 则 Some("GS_wm")
}
pub fn build_text_ops(font: &EmbeddedFont, runs: &[TextRunSpec]) -> Vec<u8>;
//   每条 run 输出: q [/<gs> gs] BT /<font.name> <size> Tf [<r g b rg>] [3 Tr] [a b c d tx ty Tm | x y Td] [<hex_gids> Tj] ET Q
//   angle_deg 非 0 时 Tm 用 cos/sin：c=cos, s=sin -> "c s -s c x y Tm"。Tz 非 100 时写 `<tz> Tz`。
pub fn measure_text(font: &EmbeddedFont, text: &str, font_size: f32) -> f32; // sum(char_width)/1000 * font_size
pub fn text_width_units(text: &str, font_bytes: &[u8], face_index: u32, size: f32) -> f32;
```

## 替换 `pro.rs` 乱码函数（保持签名与 `#[test]` 语义兼容）

先检查 `pro.rs` 里现有测试对这些函数断言的具体内容（比如 `watermark` 测试只断言流数变多/保存成功，还是 grep `/F_wm`？先用 Grep 看 `pro.rs` 中 `watermark(` / `add_text_content(` / `add_ocr_text_layer(` 测试断言再改，确保不破旧测试！）。保留 `append_content` 给非文本用途（如图片印章、白块矩形），或让文本函数用 `attach_font_to_page` + 自己的透明度 ExtGState 添加（不覆盖 `/GS_wm` 键而是复用或新建唯一 ExtGState 名，不碰原 `append_content` 以免其它非文本函数依赖它）。

1. `watermark(doc, text, opacity, font_size, gray)`：
   - 收集 `text` 所有字符集 → `embed_cjk_font`（**所有页共享同一个 font_ref**！只嵌一份字体流进 PDF，然后在每页 attach 同一 font_ref 取本页资源名）→ 每页按原 45° 角与居中逻辑计算（`approx_w` 改用 `measure_text` 真实字宽，cos=sin=0.7071），生成 ops 写入每页 `/Contents`，每页添加唯一 ExtGState alpha（`ca`/`CA` opacity，键名唯一避免冲突如 `GS_cjk_alpha`）。
2. `add_text_content(doc, page, x, y, text, font_size, gray)`：`embed_cjk_font` + `TextRunSpec{x, y, font_size, color:[g,g,g], ..}` 直接写 `Tm`（用 `Tm` 而非 `Td` 避免受前序文本矩阵影响——原代码用 `Td` 在 `BT` 后是初始文本矩阵等价于 Tm，用 `Tm` 更明确）。
3. `edit_text`（覆盖编辑文字）：白色矩形遮盖 ops + 中文安全文本 ops（M4 再提供真删除对象原位编辑；M2 先让中文不再变 `?`）。
4. `add_header_footer(doc, header, footer, page_numbers)`：收集全页用到的 header/footer/页码字符全集一次 `embed_cjk_font` 复用同一 font_ref；字号与位置保持原样但居中 `hx` 用 `measure_text` 计算，颜色 0.3 灰。
5. `add_layer_text`：`/OC /McLyr BDC` 保留，字体换中文嵌入字体，保留原有 layer 测试断言（查测试对 `/F_wm` 或文本的检查！若旧测试 grep 内容流里的字符串字面量 `(name)` 则改测试或保留字体资源别名——先看测试再定）。
6. `add_ocr_text_layer(doc, page, words)`：中文 CID 嵌入字体 + `3 Tr`（不可见）+ `target_width: Some(w)`（按词框宽度设 `Tz`）+ 字号按词高 h，返回成功词数 n（保持返回 `Result<usize>`）。

### 文本批注 FreeText 中文外观（`annotate.rs`）
- 查 `annotate.rs` 中 Text 类型批注（`AnnKind::Text`）的 `/AP` 生成（约 250–275 行）：如果当前对非 ASCII 写 `?`，在 `apply_as_annots`/`apply_annotations` 中把 FreeText `/AP` 流的中文用 `font_embed` 嵌入并在批注字典 `/Resources`（Form XObject AP stream 自带 Resources 字典！注意 `/AP` N 是 XObject Form 流，它的字体资源写在 stream 的 `dict.Resources` 里，不是页面 Resources！）写入 `/Font` 引用。M2 若工作量集中可先修上述 6 个正文函数，批注中文 AP 放到 M3 全类型批注统一处理——看 spec M2 承诺列表写批注 AP，就在 M2 一并修掉 Text 批注 AP（代码量小，复用 `embed_cjk_font` 即可）。测试断言 PDF 字节里文本流不再包含 `(...?)` 问号而是 hex `<...>`，且 PDFium 读回含中文。

## PDFium 字符几何与精确搜索（`src-tauri/src/pdfium_engine.rs` 扩展）

新增结构（derive `Serialize, Clone`）：
- `CharBox { pub ch: String, pub index: i32, pub x0: f32, pub y0: f32, pub x1: f32, pub y1: f32, pub size: f32 }`（单位 PDF pt，原点左下）
- `SearchRect { pub page: u32, pub rects: Vec<[f32; 4]> }` —— 或者每个命中返回 `{ page, rects: [[x0,y0,x1,y1] 或 [x,y,w,h] 统一格式!] }`：**前端 `S.matches` 与 `drawAnnotation` 的搜索高亮使用 `[x, y, w, h]`**（见 `runSearch` 第 1637 行 `rect = [minx, miny, w, h]`，画搜索框逻辑 grep `S.matches` 确认格式一致！必须统一成 `[x, y, w, h]`）。

新增函数（纯 Rust 函数接收 `bytes: &[u8]`，锁 `PDFIUM_OP_LOCK` 内部打开 `RawDoc`/`RawPage`/`RawTextPage` 短生命周期处理）：
- `page_char_boxes(bytes: &[u8], page_index0: u32) -> Result<Vec<CharBox>, String>`：
  - `FPDF_LoadPage(doc, page_index0 as c_int)` → `FPDFText_LoadPage(page_handle)`（核对 `PdfiumLibraryBindings` 里 `FPDFText_LoadPage` 参数顺序：之前 bindings.rs grep 确认是 `(document, page)` 还是 `(page)`？实现前 grep `fn FPDFText_LoadPage` 确认！）
  - `count = FPDFText_CountChars(tp)`；对每个 index：unicode = `b.FPDFText_GetUnicode(tp, i)`；若 unicode 为 0 或 surrogate 跳过；`char::from_u32(unicode)`（若 None 跳过）；`b.FPDFText_GetCharBox(tp, i, &mut l, &mut r, &mut b_, &mut t)`（pdfium-render trait 参数名确认 `left,right,bottom,top` 顺序与 C 一致）；`size` 用 `b.FPDFText_GetFontSize(tp, i) as f32`（有该方法，前面导出确认 `FPDFText_GetFontSize`）；归一 `x0=min(l,r), x1=max(l,r), y0=min(b_,t), y1=max(b_,t)`。
  - Drop text_page、page（新增 `RawPage` 和 `RawTextPage` RAII struct 放 `pdfium_engine.rs`，Drop 分别调 `FPDF_ClosePage` 和 `FPDFText_ClosePage`）。
- `search_bytes_rects(bytes: &[u8], query: &str, case_sensitive: bool) -> Result<Vec<SearchHit>, String>`，`SearchHit { page: u32, rect: [f32; 4], text: String }`（page 为 1-based 页码对齐前端 `S.currentPage` 与旧 `pdfium_find` 返回页码语义；rect 为 `[x, y, w, h]` PDF pt）：
  - `FPDFText_FindStart` 的 trait 签名 `findwhat: FPDF_WIDESTRING` 是 `*const u16`：传 `Vec<u16>`（`query.encode_utf16().chain(std::iter::once(0)).collect()`）的 `.as_ptr()`。flags：`case_sensitive` → `1`（`FPDF_TEXT_FIND_CASEINSENSITIVE` 默认 0 = 区分大小写！PDFium 的 flag 是 `FPDF_TEXT_FIND_CASEINSENSITIVE = 1`：区分大小写传 0，忽略大小写传 1！注意别搞反——在 bindgen 里 grep `FPDF_TEXT_FIND_` 确认常量值后使用）。
  - 循环：`while b.FPDFText_FindNext(hsch)` true：取 `start = b.FPDFText_GetSchResultIndex(hsch)`，`cnt = b.FPDFText_GetSchCount(hsch)`；调 `b.FPDFText_CountRects(tp, start, cnt)`（trait 签名 `(text_page, start_index, count)`）后 `0..nrects` 调 `b.FPDFText_GetRect(tp, ridx, &mut l, &mut t, &mut r, &mut b_)`（**注意 PDFium C API `FPDFText_GetRect` 参数顺序是 `(text_page, rect_index, left, top, right, bottom)` 是 top 在 second，与 GetCharBox 的 bottom 在 third 不同！实现前从 bindings.rs 文档注释核实 GetRect 的 left/top/right/bottom 顺序**，归一化 min/max 后合并各 rect 为一个外接框 `[minx, miny, w, h]`，或逐 rect 返回多个 box：前端搜索高亮按单个 rect 画框，同一命中多个 rect 就拆成多条 `SearchHit` 或合并外接框——合并外接框简单可读，同段文本行内一般 1 个 rect）。
  - 结束 `b.FPDFText_FindClose(hsch)`。
- Tauri 命令（`main.rs` 注册）：
  - `page_text_geometry(state, doc_id, page_index: u16) -> Result<Vec<CharBox>, String>`（从 `AppState` 读工作字节）
  - `search_text_precise(state, doc_id, query: String, case_sensitive: bool) -> Result<Vec<SearchHit>, String>`（全页循环调用上述纯函数，页码转 1-based）

## 前端选择文本层与搜索面板

### `src/modules/textLayer.js`（`initTextLayer(ctx)`）
- 数据结构：在每页 `.page-wrapper` 内（`.annot-canvas` 之后追加）创建 `<div class="text-select-layer" data-page="p">`（CSS `position:absolute; inset:0; overflow:hidden; z-index:2;` `.annot-canvas` 设 z-index 3 且默认 `pointer-events` 按需，保证批注绘制不被文字选择层挡住）。
  - 交互协调（关键，不破旧测试！）：
    - 旧测试 `check.mjs` 等会在页面用 mouse.down/move/up 画批注/框选，若选择层拦截鼠标会导致批注画不上！**默认策略**：文字选择层只在「选择文本」工具激活时接收 pointer 事件，平时 `pointer-events: none`（文字依然能被 PDFium 选择框高亮显示，右键或快捷键复制，双击文本不可选中时用户切「选择文本」工具）。同时当 `S.tool === "none"`（当前无批注工具激活）时让 `.text-select-layer` 启用 `pointer-events: auto`——检查旧测试：旧测试画批注前都会先点击批注工具按钮（`S.tool` 变成 highlight/rect/ink/text 等），此时层设 `pointer-events: none`；而 `check-pro-m1` 画批注前点了 `[data-tool='rect']`，也没问题。但跳页/点页码等测试不依赖页面拖拽，安全。另外新增 Ribbon「选择文本」工具按钮 `#btn-select-text`（放在主页「查找」组或「页面视图」组里合适位置——主页 `快速批注` 或 `查找` 组加一个 `.rsm` 小按钮不破坏 3 行栈结构：主页 `查找` 组看下结构再决定，或放在 `编辑` 页文字编辑组里加 `#btn-select-text` 小按钮），点击后设置 `S.tool = "select"`（不触发旧批注类型）并刷新层 pointer-events 与光标为 `text`。
  - 几何渲染：拿到 `page_text_geometry` 返回的 CharBox 列表后，逐字符或按相邻字符聚行 span：
    - 每个字符的 PDF pt 矩形 `(x0, y0, x1, y1)` 用 `viewport.convertToViewportPoint(x, y)` 转 CSS 视口坐标（与 `drawAnnotation` 同一套坐标转换，正确处理缩放和旋转！注意 `viewport` 是 `o.viewport`（scale = S.viewScale），`wrapper` 宽高等于 `viewport.width/height`，所以直接放 wrapper 内 CSS px 坐标即准）。
    - 为减少 DOM 节点（100 页大文档每页几百字会卡）：懒加载——只在视口附近页（IntersectionObserver 或首次进入/工具开启时）构建该页 span，合并同一行内连续字符为 `<span>`（用该 span 字符的 minX..maxX 定位，`font-size` 设为 span 高度近似值，`line-height` 等于行高，`position:absolute; left:...; top:...; color:transparent;`，这样浏览器原生划选产生选区蓝底！）。Ctrl+C 时浏览器原生 selection 复制文本——再监听 `document` 的 `copy` 事件（只在选择层内存在非空 `window.getSelection().toString()` 时）无需拦截，原生复制即可（透明文字复制出来就是真实 Unicode 文本！）。
    - 缩放变化时：`renderAll()` 重建 wrapper 后清空层缓存，工具处于 `select` 模式时重新填充。
  - 右键菜单新增「复制选中文字」（若有选区则复制）。旧右键菜单测试检查菜单打开不报错，新增项不影响断言（除非旧测试断言菜单项数量精确等于 N——先 grep `check.mjs` 右键菜单断言条数！若断言条数则不加菜单项，只做 Ctrl+C 原生复制）。
- 搜索升级 `runSearch(q)`（在 `main.js` 原函数内改或委托模块）：
  - 保留旧函数名与 `#search`、`#search-count` DOM 更新、`S.matches` 数组结构 `[{ page, rect:[x,y,w,h] }]`、`jumpToMatch` 与 `redrawAll`。
  - 改为：先调用后端 `search_text_precise`（try/catch 包裹；若抛错或返回非数组——旧 mock `pdfium_find` 返回 `[]` 而未知命令 `search_text_precise` 在 `check.mjs` 会 throw → catch 后**回退到旧 pdf.js `getTextContent` 搜索逻辑**，保证旧测试 100% 不受影响！）。返回有效数组时把每个 `{ page, rect }` 放入 `S.matches`（`rect` 就是后端给的 `[x,y,w,h]`），`#search-count` 写 `${S.matches.length} 处` / `"无结果"`，`S.searchIndex=0; jumpToMatch(0)`。
  - 搜索结果列表（Foxit 式查找结果面板）：在主页「查找」组或左侧栏新增轻量结果下拉/面板容器（如点击状态栏或搜索框旁结果数时展开一个小浮层列出前 200 条「第 N 页：上下文」——上下文可由 PDFium CharBox 提取或省略只显示「第 N 页 匹配框」；做成可点击列表容器 `#search-results-panel`，默认隐藏，点击 `#search-count` 切换显示，点击条目 `jumpToMatch(i)`）。不干扰旧测试。

## 测试计划
1. `pdf-core` 新增 `font_embed` 测试（Linux CI 可跑）≥8：
   - 嵌入 `"中文混排 ABC 123 标点，。"` 后 `lopdf::Document` 的 Type0/CIDFontType2/ToUnicode/FontFile2 字典完整存在，FontFile2 流解压后字节数 < 500KB（证明二次子集生效，文档不膨胀 2MB）。
   - `build_text_ops` 输出包含 `<` hex 字符串和 `Tj`，不包含 `(中文` 或问号兜底。
   - 水印 `pro::watermark(&mut doc, "机密文件 内部资料", ...)` 后页面资源含 CID 字体、`save_to_bytes` 可重新 `load`、内容流含 hex 而非 `?`。
   - `add_text_content` / `add_header_footer` / `edit_text` / `add_ocr_text_layer` 中文写入均不再含 `escape` 问号替换，保存重载页数不变。
   - `measure_text` 对 CJK 字符宽≈字号、对空格宽较小；不可见 OCR 层 ops 含 `3 Tr` 与 `Tz`。
2. `src-tauri` Windows 测试 ≥4（有 pdfium.dll 时跑）：
   - 用 `font_embed` 写中文进测试 PDF → 用 PDFium `FPDFText_GetText`（或 `page_char_boxes` 拼接字符）读回，断言包含完整原中文字符串「中文排版测试 ABC」且**无 `?` 替换**！这是本里程碑最硬核的端到端证明。
   - `page_char_boxes` 返回字符框数量与中文汉字数匹配，`x1>x0, y1>y0` 且按阅读顺序坐标合理。
   - `search_bytes_rects` 搜索跨文本对象/中文词能找到精确矩形（构造一个 Tj 拆开写的文本流测试跨对象匹配）。
   - TTC 或回退路径测试（缺失生僻字如 `"𠮷野"` 含增补平面字）不崩溃且输出有效 PDF。
3. Playwright 新增 `check-pro-m2.mjs`：
   - mock `page_text_geometry` 返回固定矩形数组、`search_text_precise` 返回精确命中数组 → 验证选择文本层 DOM span 生成、点击「选择文本」工具显示文本层且可正常划选、点击搜索结果跳页与搜索计数正确；不 mock 新命令（用默认 throw）的旧 mock 行为下搜索回退 pdf.js 不报错；Ribbon 增加按钮后各页签高度仍统一 ~98px、1440px 无横向溢出。
   - 回归全部 7 套旧测试 193 断言 + M1 13 断言全绿。
4. 截图目视检查中文渲染（把 Rust 测试生成的带中文嵌入字体 PDF 存到 `C:\Users\...\pro-pdf-plan\samples\cjk-test.pdf`，用浏览器 pdf.js 渲染打开截图目视确认汉字真正显示为汉字，而不是 tofu 方框！——**渲染像素视觉验证不可省略**，提取文本正确≠字形渲染正确）。

## 交付流程
同 M1：更新 CHANGELOG/README → push via `gh_git_push` → PR → GraphQL 轮询 4 项 CI 全 SUCCESS → `gh_pr_merge` rebase（带 `sha` 乐观锁）→ 本地 `main` ff-only 同步删分支 → `npm run tauri:build` → 7z 核验 → 覆盖 release-artifacts → 记录字节数与 SHA-256 → 更新 LEDGER.md → 立即进入 M3。
