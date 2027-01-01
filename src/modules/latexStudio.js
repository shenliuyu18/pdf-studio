// LaTeX support for PDF Studio:
// 1) LaTeX math formula -> MathJax pure-path SVG -> PDF vector Form XObject
// 2) .tex compile via local TeX Live (xelatex/pdflatex/lualatex) + SyncTeX forward/inverse search
// 3) Export PDF text runs to .tex (ctex aware)
// 4) Import external formula PDF pages (vector page insert or high-DPI region stamp) / PNG/JPEG images

import mathjaxUrl from "mathjax/es5/tex-svg.js?url";
import { svgNodeToPdfContents } from "./svgPathToPdf.js";
import "../styles/latexStudio.css";

let mjPromise = null;
function ensureMathJax() {
  if (window.MathJax && window.MathJax.tex2svgPromise && window.MathJax.__pdfStudioReady) {
    return Promise.resolve(window.MathJax);
  }
  if (mjPromise) return mjPromise;
  if (!window.MathJax || !window.MathJax.startup) {
    window.MathJax = {
      tex: { inlineMath: [["$", "$"], ["\\(", "\\)"]] },
      svg: { fontCache: "none" },
      startup: { typeset: false },
    };
  }
  mjPromise = new Promise((resolve, reject) => {
    const s = document.createElement("script");
    s.src = mathjaxUrl;
    s.async = true;
    s.onload = async () => {
      try {
        await window.MathJax.startup.promise;
        window.MathJax.__pdfStudioReady = true;
        resolve(window.MathJax);
      } catch (e) { mjPromise = null; reject(e); }
    };
    s.onerror = () => { mjPromise = null; reject(new Error("MathJax 公式渲染引擎加载失败")); };
    document.head.appendChild(s);
  });
  return mjPromise;
}

async function renderFormulaSvg(tex, displayMode = true) {
  await ensureMathJax();
  const src = (tex || "").trim();
  if (!src) throw new Error("请输入 LaTeX 公式内容");
  const wrap = await window.MathJax.tex2svgPromise(src, { display: !!displayMode });
  const merr = wrap.querySelector?.('[data-mml-node="merror"], merror');
  if (merr) {
    const msg = merr.getAttribute("data-mjx-error") || merr.textContent || "LaTeX 语法错误";
    throw new Error(String(msg).slice(0, 200));
  }
  const svg = wrap.querySelector("svg");
  if (!svg) throw new Error("MathJax 未生成 SVG 图形");
  return svg;
}

function svgAspect(svg) {
  const vb = (svg.getAttribute("viewBox") || "").split(/[\s,]+/).map(Number);
  if (vb.length >= 4 && vb[2] > 0 && vb[3] > 0) return vb[3] / vb[2];
  return 0.35;
}

function makePsmModal(id, title, cardExtra = "lx-card") {
  let m = document.getElementById(id);
  if (m) return { m, close: () => m.classList.add("hidden") };
  m = document.createElement("div");
  m.id = id;
  m.className = "psm-modal hidden";
  m.innerHTML = `
    <div class="psm-card ${cardExtra}" role="dialog" aria-label="${title}">
      <div class="psm-head"><span class="psm-title">${title}</span><button type="button" class="psm-close-x" data-lx-close>×</button></div>
      <div class="psm-body"></div>
    </div>`;
  document.body.appendChild(m);
  const close = () => m.classList.add("hidden");
  m.querySelector("[data-lx-close]").onclick = close;
  m.addEventListener("mousedown", (e) => { if (e.target === m) close(); });
  window.addEventListener("keydown", (e) => {
    if (m.classList.contains("hidden")) return;
    if (e.key === "Escape") { e.preventDefault(); e.stopImmediatePropagation(); close(); }
  }, true);
  return { m, close };
}

export function initLatexStudio(ctx) {
  const { S, UI, invoke, setStatus, openModal, openDialog, saveDialog, pickRegion, afterOp, openPath, scrollToPage } = ctx;
  const $ = (id) => document.getElementById(id);

  const PRESETS = [
    ["分式", String.raw`\frac{a+b}{\sqrt{c}}`],
    ["二次根式", String.raw`\sqrt{x^2+y^2}`],
    ["积分", String.raw`\int_{0}^{\infty} e^{-x}\,\mathrm{d}x`],
    ["求和", String.raw`\sum_{n=1}^{\infty} \frac{1}{n^2}`],
    ["极限", String.raw`\lim_{x \to 0} \frac{\sin x}{x}`],
    ["矩阵", String.raw`\begin{pmatrix} a & b \\ c & d \end{pmatrix}`],
    ["行列式", String.raw`\det\begin{vmatrix} a & b \\ c & d \end{vmatrix}`],
    ["希腊字母", String.raw`\alpha + \beta = \gamma \quad \Omega \nabla \cdot \mathbf{E}`],
    ["偏微分", String.raw`\frac{\partial^2 u}{\partial t^2} = c^2 \nabla^2 u`],
    ["范数/期望", String.raw`\mathbb{E}[X] \le \sqrt{\mathbb{E}[X^2]}`],
  ];

  // ---------------- 1. Formula insert dialog ----------------
  const fDlg = makePsmModal("latex-formula-modal", "插入 LaTeX 数学公式（矢量）");
  let previewSvg = null;
  let previewDirty = true;
  let previewTimer = null;
  let previewSeq = 0;

  function buildFormulaBody() {
    const body = fDlg.m.querySelector(".psm-body");
    body.innerHTML = `
      <div class="lx-note">公式由内置 MathJax 离线渲染为矢量路径后写入 PDF（无位图锯齿、无需本机安装 TeX）。输入标准 LaTeX 数学语法（无需手动写 $ 定界符）。</div>
      <div class="lx-toolbar" id="lx-presets"></div>
      <textarea id="lx-tex" class="lx-tex-input" rows="3" spellcheck="false"></textarea>
      <div class="lx-row">
        <label class="lx-field">颜色 <input type="color" id="lx-color" value="#1a1a1a" /></label>
        <label class="lx-field">最大宽度 (pt) <input type="number" id="lx-maxw" value="220" min="20" max="2000" /></label>
        <label class="lx-field">放置方式
          <select id="lx-place-mode">
            <option value="rect">在画布上框选区域（按比例居中）</option>
            <option value="point">点击位置放置（公式中心对齐点击点）</option>
          </select>
        </label>
        <label class="lx-field" style="flex-direction:row;align-items:center;gap:6px"><input type="checkbox" id="lx-display" checked /> 行间公式样式</label>
      </div>
      <div id="lx-preview" class="lx-preview" aria-label="公式预览"><span class="lx-note">公式预览</span></div>
      <div id="lx-err" class="lx-err"></div>
      <div class="psm-actions">
        <button type="button" class="psm-btn" id="lx-cancel">取消</button>
        <button type="button" class="psm-btn primary" id="lx-insert">在页面插入公式</button>
      </div>`;
    const texEl = $("lx-tex");
    texEl.value = String.raw`\frac{a+b}{\sqrt{x^2+y^2}} = \int_{0}^{1} t^2\,\mathrm{d}t`;
    const wrap = $("lx-presets");
    for (const [name, snippet] of PRESETS) {
      const b = document.createElement("button");
      b.type = "button"; b.className = "lx-chip"; b.textContent = name;
      b.onclick = () => {
        const s = texEl.selectionStart ?? texEl.value.length;
        const e = texEl.selectionEnd ?? texEl.value.length;
        texEl.value = texEl.value.slice(0, s) + snippet + texEl.value.slice(e);
        previewDirty = true;
        schedulePreview();
        texEl.focus();
      };
      wrap.appendChild(b);
    }
    texEl.addEventListener("input", () => { previewDirty = true; schedulePreview(); });
    $("lx-display").addEventListener("change", () => { previewDirty = true; schedulePreview(); });
    $("lx-cancel").onclick = fDlg.close;
    $("lx-insert").onclick = () => { runFormulaInsert().catch((e) => setStatus("LaTeX 公式插入失败：" + (e?.message || e))); };
  }
  buildFormulaBody();

  async function refreshPreview() {
    if (!previewDirty) return previewSvg;
    previewDirty = false;
    const seq = ++previewSeq;
    const texSnapshot = $("lx-tex").value;
    const dispSnapshot = $("lx-display").checked;
    try {
      const svg = await renderFormulaSvg(texSnapshot, dispSnapshot);
      if (seq !== previewSeq) return previewSvg;
      previewSvg = svg;
      $("lx-err").textContent = "";
      $("lx-preview").replaceChildren(svg.cloneNode(true));
      return svg;
    } catch (e) {
      if (seq !== previewSeq) return previewSvg;
      $("lx-err").textContent = "公式渲染错误：" + (e?.message || e);
      return null;
    }
  }
  function schedulePreview() {
    clearTimeout(previewTimer);
    previewTimer = setTimeout(() => { refreshPreview().catch(() => {}); }, 180);
  }

  function openFormulaDialog() {
    if (!S.docId) { setStatus("请先打开 PDF 文档再插入公式"); return; }
    cDlg.close();
    UI.closeBackstage?.();
    fDlg.m.classList.remove("hidden");
    previewDirty = true;
    refreshPreview().catch(() => {});
  }

  async function runFormulaInsert(override = null) {
    if (!S.docId) return null;
    const tex = override?.tex ?? $("lx-tex").value;
    const color = override?.color ?? $("lx-color").value;
    const maxW = Number(override?.maxW ?? $("lx-maxw").value) || 220;
    const placeMode = override?.placeMode ?? $("lx-place-mode").value;
    const displayMode = override?.display ?? $("lx-display").checked;
    const svg = override?.contents ? null : (await renderFormulaSvg(tex, displayMode));
    const aspect = override?.aspect || (svg ? svgAspect(svg) : 0.35);

    fDlg.close();
    UI.closeBackstage?.();
    let outer;
    let page;
    if (override?.rect) {
      outer = override.rect;
      page = override.page || S.currentPage || 1;
    } else if (placeMode === "point") {
      const p = await pickRegion({ title: "点击公式放置位置", hint: "在页面上点击目标位置（公式中心对齐该点）", mode: "point" });
      if (!p || !p.point) { setStatus("已取消公式插入"); return null; }
      const estH = maxW * aspect;
      outer = [p.point[0] - maxW / 2, p.point[1] - estH / 2, maxW, estH];
      page = p.page;
    } else {
      const r = await pickRegion({ title: "框选 LaTeX 公式放置区域", hint: "在页面上拖动框出公式显示区域（Esc 取消）", mode: "rect" });
      if (!r || !r.rects || !r.rects.length) { setStatus("已取消公式插入"); return null; }
      outer = [r.rects[0][0], r.rects[0][1], r.rects[0][2], r.rects[0][3]];
      page = r.page;
    }

    let drawW = outer[2], drawH = drawW * aspect;
    if (drawH > outer[3]) { drawH = outer[3]; drawW = drawH / aspect; }
    const dx = outer[0] + (outer[2] - drawW) / 2;
    const dy = outer[1] + (outer[3] - drawH) / 2;
    const rect4 = [dx, dy, drawW, drawH].map((v) => Number(v.toFixed(4)));
    const contents = override?.contents || svgNodeToPdfContents(svg, drawW, drawH);
    if (!contents.length) throw new Error("公式没有可写入的矢量路径");
    const b64 = await invoke("pdf_insert_latex_shapes", { docId: S.docId, page, rect: rect4, color, contents });
    if (afterOp) await afterOp(b64, `LaTeX 公式已矢量插入到第 ${page} 页`);
    else { await ctx.refreshBytes(b64); ctx.markDirty?.(true); setStatus(`LaTeX 公式已矢量插入到第 ${page} 页`); }
    UI.showInfoBar?.(`已插入 ${contents.length} 个矢量图形路径（Form XObject），缩放不失真，可一次 Ctrl+Z 撤销。`, { kind: "info" });
    return { page, rect: rect4, shapes: contents.length };
  }

  // ---------------- 2. .tex compile & SyncTeX ----------------
  const cDlg = makePsmModal("latex-compile-modal", "LaTeX 编译与预览（.tex / SyncTeX）");
  let lastCompile = null;
  let toolchain = null;

  function defaultTexTemplate() {
    return [
      "\\documentclass[UTF8]{ctexart}",
      "\\usepackage{amsmath,amssymb}",
      "\\usepackage[margin=2.5cm]{geometry}",
      "\\title{PDF Studio LaTeX 预览示例}",
      "\\author{}",
      "\\date{}",
      "\\begin{document}",
      "\\maketitle",
      "\\section{引言}",
      "这是一份由 PDF Studio 调用本机 TeX Live 编译的中文 LaTeX 文档。",
      "\\section{公式}",
      "质能方程 $E = mc^2$，以及欧拉公式：",
      "\\begin{equation}",
      "e^{i\\pi} + 1 = 0",
      "\\end{equation}",
      "定积分示例：$\\displaystyle \\int_0^1 x^2\\,\\mathrm{d}x = \\frac{1}{3}$。",
      "\\end{document}",
      "",
    ].join("\n");
  }

  function buildCompileBody() {
    const body = cDlg.m.querySelector(".psm-body");
    body.innerHTML = `
      <div class="lx-note" id="lxc-status-line">正在检测本机 TeX Live / LaTeX 工具链…</div>
      <div class="lx-row">
        <label class="lx-field">编译引擎
          <select id="lxc-engine">
            <option value="xelatex">XeLaTeX（推荐，原生支持中文 ctex）</option>
            <option value="pdflatex">pdfLaTeX（英文/纯数学）</option>
            <option value="lualatex">LuaLaTeX</option>
          </select>
        </label>
        <label class="lx-field">来源
          <select id="lxc-src-mode">
            <option value="code">编辑 / 粘贴 LaTeX 源码</option>
            <option value="file">选择磁盘上的 .tex 文件</option>
          </select>
        </label>
        <label class="lx-field">编译遍数
          <select id="lxc-passes"><option value="1">1 遍（快速预览）</option><option value="2">2 遍（目录/交叉引用）</option></select>
        </label>
      </div>
      <div id="lxc-file-row" style="display:none;margin-top:8px">
        <label class="lx-label">.tex 文件路径</label>
        <div class="lx-row">
          <input type="text" id="lxc-path" class="lx-path-input" style="flex:1" readonly placeholder="点击右侧按钮选择 .tex 文件…" />
          <button type="button" class="psm-btn" id="lxc-browse">选择 .tex 文件…</button>
        </div>
      </div>
      <div id="lxc-code-wrap">
        <label class="lx-label">LaTeX 源码（不含 \\documentclass 时会自动包装为 ctexart 文档）</label>
        <textarea id="lxc-code" class="lx-code-input" spellcheck="false"></textarea>
      </div>
      <div class="psm-actions" style="justify-content:flex-start;flex-wrap:wrap">
        <button type="button" class="psm-btn primary" id="lxc-run">编译并预览 PDF</button>
        <button type="button" class="psm-btn" id="lxc-save-tex">另存为 .tex…</button>
        <span style="flex:1"></span>
        <button type="button" class="psm-btn" id="lxc-synctex-inv">PDF 点选 → 查源码行</button>
        <input type="number" id="lxc-line" placeholder="行号" min="1" value="10" style="width:72px;padding:4px 6px" />
        <button type="button" class="psm-btn" id="lxc-synctex-fwd">源码行 → 定位 PDF</button>
        <button type="button" class="psm-btn" id="lxc-close">关闭</button>
      </div>
      <div id="lxc-result" class="lx-note"></div>
      <pre id="lxc-log" class="lx-log" style="display:none"></pre>`;
    $("lxc-code").value = defaultTexTemplate();
    $("lxc-src-mode").onchange = () => {
      const m = $("lxc-src-mode").value;
      $("lxc-file-row").style.display = m === "file" ? "block" : "none";
      $("lxc-code-wrap").style.display = m === "code" ? "block" : "none";
    };
    $("lxc-browse").onclick = async () => {
      const p = await openDialog({ multiple: false, filters: [{ name: "LaTeX 源文件", extensions: ["tex"] }] });
      if (p) $("lxc-path").value = p;
    };
    $("lxc-close").onclick = cDlg.close;
    $("lxc-run").onclick = () => { runCompileFlow().catch((e) => showCompileError(String(e?.message || e))); };
    $("lxc-save-tex").onclick = async () => {
      const sp = await saveDialog({ defaultPath: "document.tex", filters: [{ name: "LaTeX 源文件", extensions: ["tex"] }] });
      if (!sp) return;
      try {
        const saved = await invoke("pdf_latex_write_source", { path: sp, content: $("lxc-code").value });
        $("lxc-path").value = saved;
        setStatus("LaTeX 源文件已保存：" + saved);
      } catch (e) { setStatus("保存 .tex 失败：" + e); }
    };
    $("lxc-synctex-inv").onclick = () => { runSynctexInverseFlow().catch((e) => setStatus("SyncTeX 反向定位失败：" + e)); };
    $("lxc-synctex-fwd").onclick = () => { runSynctexForwardFlow().catch((e) => setStatus("SyncTeX 正向定位失败：" + e)); };
  }
  buildCompileBody();

  async function openCompileDialog() {
    fDlg.close();
    cDlg.m.classList.remove("hidden");
    try {
      toolchain = await invoke("latex_toolchain_status");
      const line = $("lxc-status-line");
      if (toolchain.available) {
        line.textContent = `已检测到本机 LaTeX 工具链：${toolchain.binDir}（SyncTeX ${toolchain.synctex ? "可用" : "不可用"}）`;
        line.className = "lx-note lx-ok";
      } else {
        line.textContent = "未检测到本机 xelatex/pdflatex（TeX Live / MiKTeX）。安装 TeX Live 或将其 bin 目录加入 PATH 后即可编译；也可在环境变量 PDF_STUDIO_TEX_DIR 指定 bin 目录。";
        line.className = "lx-note lx-fail";
      }
    } catch (e) {
      $("lxc-status-line").textContent = "工具链检测失败：" + e;
    }
  }

  function showCompileError(msg) {
    const r = $("lxc-result");
    r.className = "lx-note lx-fail";
    r.textContent = "编译失败：" + String(msg);
    setStatus("LaTeX 编译失败：" + msg);
  }

  async function runCompileFlow(override = null) {
    const mode = override?.mode || $("lxc-src-mode").value;
    const engine = override?.engine || $("lxc-engine").value;
    const passes = Number(override?.passes || $("lxc-passes").value || 1);
    const sourcePath = mode === "file" ? (override?.sourcePath ?? $("lxc-path").value.trim()) : null;
    const texContent = mode === "code" ? (override?.texContent ?? $("lxc-code").value) : null;
    if (mode === "file" && !sourcePath) { showCompileError("请先选择 .tex 文件"); return null; }
    const btn = $("lxc-run");
    btn.disabled = true;
    $("lxc-result").textContent = `正在使用 ${engine} 编译（第 ${passes} 遍）…`;
    setStatus(`正在使用 ${engine} 编译 LaTeX 文档…`);
    try {
      const res = await invoke("pdf_latex_compile", { req: { sourcePath, texContent, engine, passes, timeoutSecs: 90 } });
      lastCompile = { pdfPath: res.pdfPath, texPath: res.texPath, engine: res.engine, success: res.success };
      const logBox = $("lxc-log");
      logBox.style.display = "block";
      logBox.textContent = (res.errorSummary ? res.errorSummary + "\n\n" : "") + (res.logTail || "");
      logBox.scrollTop = logBox.scrollHeight;
      if (res.success && res.pageCount > 0) {
        const rEl = $("lxc-result");
        rEl.className = "lx-note";
        rEl.textContent = `编译成功：${res.pageCount} 页，用时 ${(res.durationMs / 1000).toFixed(1)}s → ${res.pdfPath}`;
        setStatus(`LaTeX 编译完成（${res.engine}，${res.pageCount} 页），正在新标签打开预览`);
        if (!override?.stayOpen) cDlg.close();
        if (openPath) await openPath(res.pdfPath, { forceNew: true });
        return res;
      }
      showCompileError(res.errorSummary || `编译器退出码 ${res.exitCode}（未生成有效 PDF）`);
      return res;
    } catch (e) {
      showCompileError(String(e?.message || e));
      return null;
    } finally {
      btn.disabled = false;
    }
  }

  async function runSynctexInverseFlow() {
    const pdfPath = S.filePath || lastCompile?.pdfPath;
    const texPathHint = lastCompile?.texPath || "";
    if (!pdfPath) { setStatus("请先编译或打开一份由 TeX 编译的 PDF"); return null; }
    if (!S.docId) { setStatus("请先打开目标 PDF"); return null; }
    cDlg.close();
    UI.closeBackstage?.();
    const p = await pickRegion({ title: "点击 PDF 内容反查 LaTeX 源码行", hint: "在页面上点击公式或文字附近（Esc 取消）", mode: "point" });
    if (!p || !p.point) { setStatus("已取消 SyncTeX 反向定位"); return null; }
    const res = await invoke("pdf_latex_synctex_inverse", { pdfPath, page: p.page, pdfX: p.point[0], pdfY: p.point[1] });
    setStatus(`SyncTeX 反查结果：${res.input || texPathHint} 第 ${res.line} 行`);
    if (openModal) {
      await openModal({
        title: `SyncTeX 反查：源码第 ${res.line} 行`,
        okText: "关闭",
        value: `文件：${res.input || texPathHint}\n行号：${res.line}\n内容：${res.snippet}`,
      });
    }
    return res;
  }

  async function runSynctexForwardFlow() {
    if (!lastCompile?.pdfPath || !lastCompile?.texPath) { setStatus("请先执行一次 LaTeX 编译，再进行源码行 → PDF 定位"); return null; }
    const line = Number($("lxc-line").value || 1);
    const pdfPath = S.filePath || lastCompile.pdfPath;
    const texPath = String(pdfPath).replace(/\.pdf$/i, ".tex");
    const res = await invoke("pdf_latex_synctex_forward", { pdfPath, texPath, line: Math.max(1, Math.round(line)) });
    cDlg.close();
    if (openPath) await openPath(lastCompile.pdfPath);
    if (scrollToPage && res.page >= 1) scrollToPage(res.page);
    setStatus(`SyncTeX 正向定位：源码第 ${line} 行 → PDF 第 ${res.page} 页（x=${res.x.toFixed(1)}, y=${res.y.toFixed(1)}）`);
    return res;
  }

  // ---------------- 3. Export PDF text to .tex ----------------
  async function runLatexExportFlow(explicitSavePathArg) {
    if (!S.docId) { setStatus("请先打开 PDF 文档"); return null; }
    const explicit = typeof explicitSavePathArg === "string" ? explicitSavePathArg : null;
    let savePath = explicit;
    if (!savePath) {
      const stem = (S.filePath || "document").split(/[\\/]/).pop().replace(/\.pdf$/i, "");
      savePath = await saveDialog({ defaultPath: `${stem}.tex`, filters: [{ name: "LaTeX 源文件", extensions: ["tex"] }] });
      if (!savePath) return null;
    }
    setStatus("正在导出 LaTeX 源文件…");
    const res = await invoke("pdf_export_latex", { docId: S.docId, savePath, useCtex: null });
    const msg = `已导出 LaTeX 源文件：${res.outputPath}（${res.pageCount} 页，${res.charCount} 字符${res.useCtex === true ? "，含 ctex 中文模板" : ""}）`;
    setStatus(msg);
    UI.showInfoBar?.(`LaTeX 源文件已写出：${res.outputPath}。文本按段落/标题层级与 LaTeX 特殊字符转义导出，复杂矢量公式需人工校对。`, { kind: "info" });
    return res;
  }

  // ---------------- 4. Import external formula PDF / image ----------------
  async function openImportFormulaDialog() {
    if (!S.docId) { setStatus("请先打开 PDF 文档"); return null; }
    const opts = await openModal({
      title: "导入外部公式图片 / PDF",
      okText: "下一步",
      fields: [
        {
          key: "mode", label: "导入方式", type: "select", value: "pdf_image",
          options: [
            ["pdf_image", "外部 PDF 指定页 → 高清贴入当前页选定框（288 DPI，保持比例）"],
            ["pdf_pages", "外部 PDF 全部页 → 矢量整页插入到当前文档"],
            ["image", "本地 PNG/JPEG 公式图片 → 贴入当前页选定框"],
          ],
        },
        { key: "sourcePage", label: "外部 PDF 页码（第 1 种方式使用）", type: "number", value: 1, min: 1 },
        {
          key: "position", label: "整页插入位置（第 2 种方式使用）", type: "select", value: "after",
          options: [["after", "插入到当前页之后"], ["before", "插入到当前页之前"]],
        },
      ],
    });
    if (!opts || !opts.mode) return null;
    const mode = String(opts.mode);
    const isImg = mode === "image";
    const sourcePath = await openDialog({
      multiple: false,
      filters: [isImg ? { name: "图片文件", extensions: ["png", "jpg", "jpeg"] } : { name: "PDF 文件", extensions: ["pdf"] }],
    });
    if (!sourcePath) return null;

    let targetPage = S.currentPage || 1;
    let rect = null;
    if (mode !== "pdf_pages") {
      UI.closeBackstage?.();
      const r = await pickRegion({ title: "框选外部公式放置位置与大小", hint: "在页面上拖动框出目标区域（公式保持原始宽高比居中贴入）", mode: "rect" });
      if (!r || !r.rects || !r.rects.length) { setStatus("已取消公式导入"); return null; }
      targetPage = r.page;
      rect = [r.rects[0][0], r.rects[0][1], r.rects[0][2], r.rects[0][3]];
    }
    const res = await invoke("pdf_import_formula_source", {
      docId: S.docId,
      sourcePath,
      mode,
      sourcePage: Number(opts.sourcePage || 1),
      targetPage,
      rect,
      insertAfter: opts.position !== "before",
    });
    const msg = mode === "pdf_pages"
      ? `已从外部 PDF 矢量插入 ${res.insertedPages} 页到文档`
      : mode === "image"
        ? `外部图片公式已贴入第 ${targetPage} 页`
        : `外部 PDF 第 ${Number(opts.sourcePage || 1)} 页公式已高清贴入第 ${targetPage} 页`;
    if (res.base64 && afterOp) await afterOp(res.base64, msg);
    else setStatus(msg);
    return res;
  }

  UI.openLatexFormulaDialog = openFormulaDialog;
  UI.openLatexCompileDialog = openCompileDialog;
  UI.runLatexExportFlow = runLatexExportFlow;
  UI.openLatexImportDialog = openImportFormulaDialog;

  const latexApi = {
    renderTexToContents: async (tex, w, h, display = true) => {
      const svg = await renderFormulaSvg(tex, display);
      return { aspect: svgAspect(svg), contents: svgNodeToPdfContents(svg, w, h) };
    },
    openFormulaDialog,
    openCompileDialog,
    runLatexExportFlow,
    openImportFormulaDialog,
    runFormulaInsert,
    runCompileFlow,
    getLastCompile: () => lastCompile,
  };
  window.__pdfStudioLatex = latexApi;
  if (window.__pdfStudioDebug) window.__pdfStudioDebug.latex = latexApi;

  // Backstage Export page card (no new ribbon buttons -> zero impact on ribbon layout contracts).
  const exportGrid = document.querySelector('section.bs-page[data-bspage="export"] .bs-export-grid');
  if (exportGrid && !$("card-latex-tools")) {
    const card = document.createElement("div");
    card.id = "card-latex-tools";
    card.className = "bs-card export-card";
    card.innerHTML = `
      <div class="export-ic">TeX</div>
      <h2>LaTeX 与数学公式</h2>
      <p class="bs-card-desc">支持矢量 LaTeX 公式插入当前页、调用本机 TeX Live 编译 .tex 并预览、将当前 PDF 文本导出为 .tex 源文件，以及从外部 PDF/图片导入公式。</p>
      <div class="lx-bs-actions">
        <button id="ex-latex-formula" class="office-secondary-btn" type="button">插入 LaTeX 公式…</button>
        <button id="ex-latex-compile" class="office-secondary-btn" type="button">编译 .tex 预览…</button>
        <button id="ex-latex-export" class="office-secondary-btn" type="button">导出为 .tex…</button>
        <button id="ex-latex-import" class="office-secondary-btn" type="button">导入公式 PDF/图片…</button>
      </div>`;
    exportGrid.appendChild(card);
    $("ex-latex-formula").onclick = openFormulaDialog;
    $("ex-latex-compile").onclick = openCompileDialog;
    $("ex-latex-export").onclick = () => { runLatexExportFlow().catch((e) => setStatus("导出 LaTeX 失败：" + e)); };
    $("ex-latex-import").onclick = () => { openImportFormulaDialog().catch((e) => setStatus("导入公式失败：" + e)); };
  }

  return latexApi;
}
