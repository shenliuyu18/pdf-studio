# M1 编辑内核地基（权威文档状态、密码解锁工作流、结构撤销与 PDFium 桥）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Execute inline continuously (user pre-approved continuous roadmap execution; per-task TDD and commits apply).

**Goal:** 让 pdf-studio 的编辑会话以同步的“权威 PDF 工作字节 + 版本号 rev”为中心，打通 AES 加密 PDF 输入密码 → PDFium 解密为可编辑工作副本的全链路，提供后端结构撤销/重做和移除密码，并消除保存不同步/重复叠加隐患。

**Architecture:** `DocEntry` 存工作字节与有界撤销/重做栈；所有结构修改走统一 `commit_map_bytes`；PDFium 原生 C API（通过 `pdfium-render` 公开的 `Pdfium::bindings()` trait）在全局共享实例上做带密码加载和 `FPDF_SaveAsCopy(FPDF_REMOVE_SECURITY)` 导出无密码工作字节。前端优先保留会话批注撤销栈，空栈时再调后端结构撤销，保证 193 条旧浏览器断言全绿。

**Tech Stack:** Tauri v2、Rust `pdfium-render` 0.8.37（`bindings()` trait）、lopdf（`pdf-core`）、Vanilla JS、Playwright（`.pw-runner`）。

**Spec:** `docs/superpowers/specs/2026-12-29-pro-pdf-editor-design.md`

## Global Constraints

- 版本号保持 `0.1.0`，不打 tag，不建 Release。
- PR 必须更新 `CHANGELOG.md` `## [Unreleased]`（标准分类）与 `README.md`。
- CI 4 项全绿（`Validate changelog`、`Rust core tests`、`Frontend build`、`Tauri check (Windows)`）后 rebase 合并；本地 `main` 同步后 `npm run tauri:build`，复制安装包到 `release-artifacts/` 并用 `C:\Program Files\7-Zip\7z.exe` 核验。
- `pdf-core`（Linux CI）不能引入 pdfium.dll 或 Windows API 依赖；PDFium 相关 Rust 测试放 `src-tauri` 且找不到 DLL 时优雅跳过。
- 不破坏 spec §2 全部兼容契约；新前端调用后端新命令时 mock 环境失败须 try/catch 降级。

---

### Task 1: `doc_state.rs` 有界撤销/重做文档状态容器（TDD）

**Files:**
- Create: `src-tauri/src/doc_state.rs`
- Modify: `src-tauri/src/main.rs`（加 `mod doc_state;`）

**Interfaces:**
- Produces:
  - `pub struct DocEntry { pub bytes: Vec<u8>, pub rev: u64, pub dirty: bool, pub original_encrypted: bool, pub undo: Vec<Vec<u8>>, pub redo: Vec<Vec<u8>>, pub undo_bytes: usize, pub redo_bytes: usize }`
  - `DocEntry::new(bytes: Vec<u8>, encrypted: bool) -> Self`
  - `DocEntry::commit(&mut self, next: Vec<u8>)`（推旧字节入 undo、清 redo、`rev += 1`、`dirty = true`、按 `MAX_UNDO_STEPS = 20` 与 `MAX_UNDO_BYTES = 200 * 1024 * 1024` 裁剪）
  - `DocEntry::undo(&mut self) -> Option<()>`、`DocEntry::redo(&mut self) -> Option<()>`、`DocEntry::reset_decrypted(&mut self, bytes: Vec<u8>)`（解密替换：清空 undo/redo，`rev += 1`）
  - `pub fn commit_map_bytes(docs: &mut HashMap<u64, DocEntry>, id: u64, next: Vec<u8>) -> Result<(), String>`
  - `pub fn map_bytes(docs: &HashMap<u64, DocEntry>, id: u64) -> Result<Vec<u8>, String>`

- [ ] Step 1: 写 `doc_state.rs` 内 `#[cfg(test)] mod tests`：覆盖 commit+undo+redo 恢复精确字节与 rev 递增、新 commit 清空 redo、20 步上限裁剪、200MB 字节预算裁剪（用较小测试字节构造检查逻辑正确，不用真分配 200MB×20：直接测 `MAX_UNDO_STEPS` 以及单独构造超预算快照测试）、不存在 id 返回 Err。同时 `main.rs` 声明 `mod doc_state;`。
- [ ] Step 2: 运行 `cargo test -p pdf-studio --bins doc_state` 确认未实现/测试失败。
- [ ] Step 3: 实现 `DocEntry` 与上述函数（`trim_stack(stack: &mut Vec<Vec<u8>>, budget_bytes: &mut usize)` 从 index 0 移除直到 `len <= 20 && *budget_bytes <= MAX_UNDO_BYTES`）。
- [ ] Step 4: 重跑 `cargo test -p pdf-studio --bins doc_state` 全部 PASS。
- [ ] Step 5: Commit `git add src-tauri/src/doc_state.rs src-tauri/src/main.rs && git -c user.name="shenliuyu" -c user.email="728519549@qq.com" commit -m "feat: add bounded document byte undo stack model"`

### Task 2: `pdfium_engine.rs` PDFium 原生桥与密码解锁（TDD）

**Files:**
- Create: `src-tauri/src/pdfium_engine.rs`
- Modify: `src-tauri/src/main.rs`（声明 `mod pdfium_engine;` 并扩充 `pdfium_dll_path()` 候选含 `env!("CARGO_MANIFEST_DIR")/pdfium/bin/pdfium.dll`）

**Interfaces:**
- Produces:
  - `pub fn shared_pdfium() -> Result<&'static pdfium_render::Pdfium, String>`（进程级单例，`OnceLock<Result<&'static Pdfium, String>>`）
  - `pub fn save_with_flags(b: &dyn pdfium_render::prelude::PdfiumLibraryBindings, doc: FPDF_DOCUMENT, flags: u32) -> Result<Vec<u8>, String>`
  - `pub fn unlock_pdf_bytes(bytes: &[u8], password: &str) -> Result<Vec<u8>, String>`（加载带密码 PDF → `FPDF_REMOVE_SECURITY` 保存 → `pdf_core::load` 校验 `!is_encrypted()`，失败返回中文错误）
  - `pub fn remove_security_bytes(bytes: &[u8]) -> Result<Vec<u8>, String>`（若 `pdf_core::load` 已非加密直接返回原字节；否则空密码 PDFium 加载 + `FPDF_REMOVE_SECURITY`）
  - RAII `RawDoc`（持有 `h: FPDF_DOCUMENT` 与 `bytes: Vec<u8>`，Drop 调 `FPDF_CloseDocument`）供本模块及 M2+ 使用。

- [ ] Step 1: 写测试 `unlock_wrong_password_fails_and_right_password_succeeds`：用 `pdf_core` 造 2 页 PDF，`pdf_core::encrypt` AES-256（user_password `"pw123"`），断言 `unlock_pdf_bytes(&enc, "bad")` 为 Err，`unlock_pdf_bytes(&enc, "pw123")` 为 Ok 且未加密、`page_count == 2`；找不到 `pdfium.dll` 时打印提示跳过（CI Windows 与本机 `pdfium_dll_path` 均能命中）。
- [ ] Step 2: 运行测试确认编译失败（函数未定义）。
- [ ] Step 3: 实现 `pdfium_engine.rs`：
  - `SaveCtx { fw: FPDF_FILEWRITE, buf: Vec<u8> }`（`#[repr(C)]`），`WriteBlock` 回调把字节 append 到 `buf` 返回 `1`；调 `b.FPDF_SaveAsCopy(doc, &mut ctx.fw, flags)`，检查 `ret != 0`（或用 `b.is_true`）且 `!ctx.buf.is_empty()`。
  - 注意：trait `FPDF_LoadMemDocument64(&self, data_buf: &[u8], password: Option<&str>)` 在函数返回前由 RawDoc 持有 `bytes` 所有权副本（`bytes.to_vec()` 存入 `RawDoc` 字段，传 `raw.bytes.as_slice()`）确保句柄存活期间 buffer 有效；Drop 先关 handle 后字段自然析构 `Vec<u8>`（Rust struct 字段 drop 顺序在 Drop::drop 之后，所以安全）。
- [ ] Step 4: 运行 `cargo test -p pdf-studio --bins pdfium_engine` 确认全部 PASS。
- [ ] Step 5: Commit `feat: add PDFium native save bridge and password unlock workflow`

### Task 3: `main.rs` 接入 `DocEntry` 与新命令（保持旧命令返回类型不变）

**Files:**
- Modify: `src-tauri/src/main.rs`

**Interfaces:**
- Consumes: Task 1/2 的 `DocEntry`/`commit_map_bytes`/`map_bytes` 与 `unlock_pdf_bytes`/`remove_security_bytes`。
- Produces:
  - `AppState { docs: Mutex<HashMap<u64, DocEntry>>, counter: AtomicU64 }`
  - `OpenResult` 增加 `#[serde(default)] pub source_encrypted: bool` 与 `#[serde(default)] pub unlocked: bool`
  - `open_document(state, path: String, password: Option<String>) -> Result<OpenResult, String>`
  - `unlock_document(state, doc_id: u64, password: String) -> Result<OpenResult, String>`
  - `remove_password(state, doc_id: u64) -> Result<String, String>`
  - `undo_document(state, doc_id: u64) -> Result<String, String>` / `redo_document(...)`
  - `get_document_state(state, doc_id: u64) -> Result<DocStateInfo, String>`，`DocStateInfo { rev, dirty, undo_len, redo_len, encrypted, page_count, original_encrypted }`
- 行为要求：
  - `open_document`：原字节 `pdf_core::load` 得 `is_encrypted`；加密且 password 非空则 `unlock_pdf_bytes`（Err 直接返回 `"密码错误，无法解密文档"` 或包含详情），`entry = DocEntry::new(work_bytes, true)`，`unlocked = true`；加密无密码则存原始字节 `unlocked = false`；未加密 `source_encrypted = false, unlocked = true`。返回 `info` 基于实际存入的 `bytes`。
  - `unlock_document`：用 entry 当前字节（若已被部分处理仍保留加密字节场景）调 `unlock_pdf_bytes`，成功后 `entry.reset_decrypted(out)`，返回新 base64 与 info。
  - `mutate`、`merge_document`、`insert_document` 改为 clone bytes → 释放锁算出新字节 → 重新拿锁 `commit_map_bytes`（避免持锁做 CPU 密集序列化），返回 `encode(&out)` 不变。
  - 读取字节处统一 `doc_bytes` 改读 `map_bytes`。
  - `save_document_ex`：保持 `opts.annots` 只在导出文件时应用一次（不写入 `entry.bytes` 以免重复保存叠加），若 `opts.meta` 有值则用 `pdf_core::pro::set_xmp` 更新工作字节并通过 `entry.commit` 或原位更新（原位更新不打乱批注撤销体验：`entry.bytes = with_meta_bytes` 并 `entry.mark_saved()`）；标记 `entry.dirty = false`。当 `opts.encrypt` 存在时导出的文件带密码，但会话工作字节保持未加密可继续编辑。
  - 所有新命令加入 `tauri::generate_handler!`。

- [ ] Step 1: 先在 `doc_state.rs` 测试或 `main.rs` `#[cfg(test)]` 写纯函数级状态流测试：加密打开存 bytes → `unlock` 纯函数替换 → `commit_map_bytes` → undo 恢复解锁字节 → 保存选项函数 `build_save_output(entry_bytes, &SaveOpts)` 两次调用产出的 PDF 含批注数量相同（不翻倍）。把导出文件生成逻辑抽成纯函数 `build_save_output(bytes: &[u8], opts: &SaveOpts) -> Result<Vec<u8>, String>`（`SaveOpts` 加 `Clone` derive）便于测试直接调用。
- [ ] Step 2: 运行 `cargo test -p pdf-studio --bins` 确认失败/未实现。
- [ ] Step 3: 实现并接线，跑 `cargo test -p pdf-studio --bins` 全绿，`cargo check -p pdf-studio` 通过。
- [ ] Step 4: 跑 `cargo test -p pdf-core --all-targets` 确认 46 个原有测试未受影响。
- [ ] Step 5: Commit `feat: unify app document state, add unlock, remove-password and structural undo commands`

### Task 4: 前端 M1 集成（`openPath` 密码解锁循环、混合撤销、移除密码按钮、调试只读钩子）

**Files:**
- Modify: `index.html`（在 `protect` 页签「安全与脱敏」组把 `.ritems` 包进 `.ritems.combo-row` 并加 `.rstack` 含 `<button id="btn-remove-password" class="rsm"><svg class="ic duo-b"><use href="#i-lock"/></svg><span>移除密码</span></button>`；保持两个 `.rbig` 原样和组 label 不变）
- Modify: `src/main.js`
- Create: `src/modules/proStateBridge.js`（可选放独立模块：`export function initProStateBridge(ctx)` 绑定 `#btn-remove-password` 与 `window.__pdfStudioDebug`，减少 main.js 膨胀）

**Interfaces & 行为：**
- `S` 增加初始字段：`docRev: 0, structUndoLen: 0, structRedoLen: 0, sourceEncrypted: false`。
- `openPath(path)`：
  - `invoke("open_document", { path, password: null })`；若 `res.source_encrypted && !res.unlocked`，循环 `openModal({ title: "该 PDF 受密码保护，请输入密码以完整编辑", placeholder: "打开密码", value: "" })`（默认字符串模式，不改旧 `#text-input` 契约）→ 输入调 `invoke("unlock_document", { docId: res.docId, password })` → 成功则把 `res.base64 = ures.base64`、`res.info = ures.info`、`res.unlocked = true` 并跳出；用户取消 modal 返回 `null` 则 break（保留 pdf.js 预览兜底）。
  - 若 `res.unlocked && res.source_encrypted` 显示状态「已解锁密码保护，可直接编辑」，InfoBar 提示保存默认不带密码可在「加密保存」重新设密码；若 `sourceEncrypted` 且无密码（取消）保持原限制 InfoBar。
  - 设 `S.sourceEncrypted = !!res.source_encrypted`，重置 `S.structUndoLen = 0; S.structRedoLen = 0;` 并刷新 undo 按钮。
- `refreshBytes(base64)`：保留现有 `S.annots` 恢复逻辑，额外 `try { const st = await invoke("get_document_state", { docId: S.docId }); if (st && typeof st.rev === "number") { S.docRev = st.rev; S.structUndoLen = st.undo_len || 0; S.structRedoLen = st.redo_len || 0; } } catch {}` 后 `updateUndoButtons()`。加 `S._renderSeq` latest-wins 令牌防快速连续修改旧结果覆盖新结果。
- `undo`/`redo`：优先现有批注栈分支（逻辑完全不变，仅 `updateUndoButtons` 改为 `disabled = S.undoStack.length === 0 && !(S.structUndoLen > 0)` 对应调整）；无批注栈且 `S.structUndoLen > 0` 时 `await invoke("undo_document", { docId: S.docId })` → `refreshBytes` → `markDirty(true)`。
- `initProStateBridge(ctx)` 绑定 `#btn-remove-password.onclick`：检查 `S.docId`，若 `!S.sourceEncrypted && !S.docInfo?.encrypted` 提示状态「当前文档未加密」；否则弹确认（`openConfirmModal` 若签名是 3 按钮 confirm，用 `openModal` 简单确认或直接执行+状态提示——用 `openConfirmModal` 前先查看 main.js 其函数签名避免误用）→ `invoke("remove_password", { docId: S.docId })` → `refreshBytes(b64)` → `S.sourceEncrypted = false` → `markDirty(true)` → 状态提示「已移除密码保护（保存后生效到目标文件）」。
- `window.__pdfStudioDebug = { getState: () => ({ docId: S.docId, docRev: S.docRev, currentPage: S.currentPage, numPages: S.numPages, sourceEncrypted: S.sourceEncrypted, structUndoLen: S.structUndoLen, annotCount: S.annots.length }) }`（只读快照函数，无敏感密码）。

- [ ] Step 1: 查看 `openConfirmModal` 函数签名并确认 `index.html` 插入点上下文。
- [ ] Step 2: 实现上述 HTML/JS 修改与 `src/modules/proStateBridge.js`。
- [ ] Step 3: `npm run build` 验证构建通过。
- [ ] Step 4: Commit `feat: wire frontend unlock workflow, hybrid undo and remove-password button`

### Task 5: Playwright M1 套件 + 全量 193 旧断言回归

**Files:**
- Create: `C:\Users\shenliuyu\WorkBuddy\2026-12-29-14-05-05\.pw-runner\check-pro-m1.mjs`
- 更新: `CHANGELOG.md`、`README.md`（`[Unreleased]` Added/Fixed 条目与已知限制第 1 条更新为“已支持输入密码解锁进入可编辑会话，保存可选密码”）

- [ ] Step 1: 写 `check-pro-m1.mjs`（mock `__TAURI_INTERNALS__.invoke` 实现一个有状态 doc store 模拟加密打开、`unlock_document` 首次错密码抛错第二次正确返回未加密 base64、`rotate_pages` 改变 rev/undo_len、`undo_document` 回退、`remove_password`、`save_document_ex` 等；用真实 PDF fixture 生成小 PDF base64 或用仓库既有 PDFium/pdf.js 可解析 fixture——复用 `.pw-runner` 其它 check 脚本里现成 PDF 生成/mock 方式）。断言 ≥12 项：输入密码弹窗出现、错密码报错不崩溃、正确密码进入 `__pdfStudioDebug.getState().sourceEncrypted` 且解锁、结构修改后 undo 按钮可用、撤销恢复页数、移除密码按钮更新状态、保存请求不重复叠加批注、0 pageerror。`try/finally` 关闭浏览器。
- [ ] Step 2: 起 vite preview 后台任务，跑 `check-pro-m1.mjs` 及全部 7 个旧套件确认 193 + 新增断言全绿；停止 preview 任务并确认无残留 headless chrome。
- [ ] Step 3: Commit `feat: add M1 pro state foundation tests and changelog/docs updates`

### Task 6: PR、CI 4 绿、rebase 合并、重打 NSIS 交付并立即进入 M2

- [ ] Step 1: `mcp_get` + `mcp_call` 用 `gh_git_push` 推 `feat/pro-m1-edit-kernel`（force=false）。`gh_pr_create` 标题 `feat(core): pro edit kernel M1 - authoritative state, password unlock and undo`，正文含测试证据。
- [ ] Step 2: 用 `gh` CLI 或 GitHub API 轮询 PR checks（不要固定 sleep 死等：轮询间隔 25–40s，同时预研 M2 `font_embed` 与字体子集资源准备；不设总超时过早放弃，Tauri check 约 5 分钟）。4 项必需检查全 SUCCESS 后 `gh_pr_merge` `merge_method: "rebase"`。
- [ ] Step 3: 本地 `git checkout main && git pull --ff-only origin main && git branch -d feat/pro-m1-edit-kernel`，确认 `git status` 干净、`rev-parse HEAD` 等于远端 main。
- [ ] Step 4: `npm run tauri:build`（前台 timeout 600000ms 或后台等完成通知）。完成后 `7z l` 检查 `pdf-studio.exe` 与 `pdfium.dll`；复制覆盖 `release-artifacts\PDF Studio_0.1.0_x64-setup.exe`；测大小（≤40MB 门禁）与 SHA-256。
- [ ] Step 5: 更新 `pro-pdf-plan/LEDGER.md` 进度表与本批安装包记录。不停止，立即开 M2 分支 `feat/pro-m2-cjk-text-layer` 继续。
