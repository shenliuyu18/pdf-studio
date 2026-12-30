import "../styles/proCompare.css";

// M7: Pro document compare studio (side-by-side sync scroll, visual diff overlay, text diff report PDF)
// and engineering measurement (length/perimeter/area/angle/calibration, committed to PDF annots).

export function initProCompareMeasure(ctx) {
  const { S, UI, invoke, setStatus, openModal, openConfirmModal, openDialog, saveDialog, refreshBytes, markDirty } = ctx;
  const $ = (id) => document.getElementById(id);

  // ------------------------------------------------------------- Compare Studio
  const pcm = {
    open: false,
    otherPath: "",
    page: 1,
    maxPages: 1,
    mode: "split",
    textReport: null,
    visSeq: 0,
    textSeq: 0,
  };

  function buildCompareDom() {
    if ($("pro-compare-modal")) return;
    const root = document.createElement("div");
    root.id = "pro-compare-modal";
    root.className = "pcm-modal hidden";
    root.innerHTML = `
      <div class="pcm-card" role="dialog" aria-label="文档比较">
        <div class="pcm-head">
          <div style="display:flex;align-items:center;min-width:0;">
            <span class="pcm-title">文档比较</span>
            <span id="pcm-other-label" class="pcm-other">未选择对比文件</span>
          </div>
          <div class="pcm-head-actions">
            <button type="button" id="pcm-pick-other">选择对比文件…</button>
            <button type="button" id="pcm-export-text-pdf">导出文本差异 PDF</button>
            <button type="button" id="pcm-export-vis-pdf">导出视觉差异 PDF</button>
            <button type="button" id="pcm-close" class="primary">关闭</button>
          </div>
        </div>
        <div class="pcm-bar">
          <div class="pcm-modes">
            <button type="button" id="pcm-mode-split" class="active">并排对比</button>
            <button type="button" id="pcm-mode-overlay">视觉叠加差异</button>
            <button type="button" id="pcm-mode-text">文本差异列表</button>
          </div>
          <div class="pcm-pagenav">
            <button type="button" id="pcm-prev">上一页</button>
            <span id="pcm-page-label" style="font-size:12px;min-width:96px;text-align:center;">第 1 页</span>
            <button type="button" id="pcm-next">下一页</button>
          </div>
          <div id="pcm-summary" class="dark">正在准备对比…</div>
        </div>
        <div class="pcm-body">
          <div id="pcm-split-view">
            <div class="pcm-pane">
              <div class="pcm-pane-label" id="pcm-label-a">原文档 A（当前文档）</div>
              <div class="pcm-pane-scroll" id="pcm-scroll-a"><img id="pcm-img-a" alt="原文档页面"/></div>
            </div>
            <div class="pcm-pane">
              <div class="pcm-pane-label">对比文档 B</div>
              <div class="pcm-pane-scroll" id="pcm-scroll-b"><img id="pcm-img-b" alt="对比文档页面"/></div>
            </div>
          </div>
          <div id="pcm-overlay-view" style="display:none;">
            <div><span class="pcm-legend">红 = 原文档独有（被删除内容） · 蓝 = 对比文档独有（新增内容） · 紫 = 双方都有但位置/形态变化</span></div>
            <img id="pcm-img-diff" alt="视觉叠加差异图"/>
          </div>
          <div id="pcm-text-view" style="display:none;"><div id="pcm-hunks"></div></div>
          <div class="pcm-empty" id="pcm-empty">
            <div>选择另一份 PDF 进行并排、像素级叠加与文本行级对比</div>
            <button type="button" id="pcm-empty-pick">选择对比 PDF 文件…</button>
          </div>
        </div>
      </div>`;
    document.body.appendChild(root);

    $("pcm-close").onclick = closeCompareStudio;
    root.addEventListener("mousedown", (e) => { if (e.target === root) closeCompareStudio(); });
    $("pcm-pick-other").onclick = pickOtherForCompare;
    $("pcm-empty-pick").onclick = pickOtherForCompare;
    $("pcm-export-text-pdf").onclick = exportTextDiffPdf;
    $("pcm-export-vis-pdf").onclick = exportVisualDiffPdf;
    $("pcm-mode-split").onclick = () => setCompareMode("split");
    $("pcm-mode-overlay").onclick = () => setCompareMode("overlay");
    $("pcm-mode-text").onclick = () => setCompareMode("text");
    $("pcm-prev").onclick = () => { if (pcm.page > 1) { pcm.page--; loadVisualPage(); } };
    $("pcm-next").onclick = () => { if (pcm.page < pcm.maxPages) { pcm.page++; loadVisualPage(); } };

    // Synchronized scroll between A and B panes (guarded against feedback loop).
    let syncLock = false;
    const sa = $("pcm-scroll-a");
    const sb = $("pcm-scroll-b");
    const link = (src, dst) => {
      src.addEventListener("scroll", () => {
        if (syncLock) return;
        syncLock = true;
        const maxS = Math.max(1, src.scrollHeight - src.clientHeight);
        const maxD = Math.max(0, dst.scrollHeight - dst.clientHeight);
        dst.scrollTop = (src.scrollTop / maxS) * maxD;
        syncLock = false;
      }, { passive: true });
    };
    link(sa, sb);
    link(sb, sa);
  }

  function setCompareMode(mode) {
    pcm.mode = mode;
    $("pcm-mode-split")?.classList.toggle("active", mode === "split");
    $("pcm-mode-overlay")?.classList.toggle("active", mode === "overlay");
    $("pcm-mode-text")?.classList.toggle("active", mode === "text");
    const sv = $("pcm-split-view"), ov = $("pcm-overlay-view"), tv = $("pcm-text-view");
    if (sv) sv.style.display = mode === "split" ? "grid" : "none";
    if (ov) ov.style.display = mode === "overlay" ? "block" : "none";
    if (tv) tv.style.display = mode === "text" ? "block" : "none";
    const nav = $("pcm-prev");
    if (nav) nav.parentElement.style.visibility = mode === "text" ? "hidden" : "visible";
    if ((mode === "split" || mode === "overlay") && pcm.otherPath) loadVisualPage();
  }

  function closeCompareStudio() {
    pcm.open = false;
    pcm.visSeq++;
    pcm.textSeq++;
    $("pro-compare-modal")?.classList.add("hidden");
  }

  async function pickOtherForCompare() {
    const path = await openDialog({ multiple: false, filters: [{ name: "PDF 文件", extensions: ["pdf"] }] });
    if (!path || typeof path !== "string") return;
    pcm.otherPath = path;
    pcm.page = 1;
    const name = path.split(/[\\/]/).pop();
    const lbl = $("pcm-other-label");
    if (lbl) lbl.textContent = `对比：${name}`;
    const empty = $("pcm-empty");
    if (empty) empty.style.display = "none";
    setStatus(`正在对比当前文档与 ${name}…`);
    await Promise.all([loadTextReport(), loadVisualPage()]);
  }

  async function loadTextReport() {
    const mySeq = ++pcm.textSeq;
    try {
      const r = await invoke("pdf_compare_text_report", { docId: S.docId, otherPath: pcm.otherPath });
      if (mySeq !== pcm.textSeq || !pcm.open) return;
      pcm.textReport = r;
      pcm.maxPages = Math.max(1, r.pageCountA || 1, r.pageCountB || 1);
      renderHunks(r);
      const s = $("pcm-summary");
      if (s) s.textContent = `文本相似度 ${Number(r.similarity).toFixed(2)}% · 差异块 ${r.changedBlocks}（+${r.addedLines} / -${r.removedLines}）`;
      setStatus("文档文本对比完成");
    } catch (e) {
      if (mySeq !== pcm.textSeq) return;
      const s = $("pcm-summary");
      if (s) s.textContent = "文本对比失败：" + e;
      setStatus("文本对比失败：" + e);
    }
  }

  function renderHunks(r) {
    const box = $("pcm-hunks");
    if (!box) return;
    box.innerHTML = "";
    if (!r.hunks || !r.hunks.length) {
      const ok = document.createElement("div");
      ok.className = "pcm-hunk insert";
      ok.textContent = "两份文档的可提取文本完全一致（无文本差异块）。";
      box.appendChild(ok);
      return;
    }
    for (const h of r.hunks) {
      const card = document.createElement("div");
      card.className = `pcm-hunk ${h.kind}`;
      const meta = document.createElement("div");
      meta.className = "pcm-hunk-meta";
      const tag = document.createElement("span");
      tag.textContent = h.kind === "delete" ? "删除（原文档 A）" : h.kind === "insert" ? "新增（对比文档 B）" : "修改内容";
      const jump = document.createElement("button");
      jump.type = "button";
      jump.textContent = `跳转第 ${h.page} 页`;
      jump.onclick = (ev) => { ev.stopPropagation(); pcm.page = h.page; setCompareMode("split"); };
      meta.appendChild(tag); meta.appendChild(jump);
      card.appendChild(meta);
      if (h.aText) {
        const pre = document.createElement("pre");
        pre.className = "old-line";
        pre.textContent = "- " + h.aText.split("\n").join("\n- ");
        card.appendChild(pre);
      }
      if (h.bText) {
        const pre = document.createElement("pre");
        pre.className = "new-line";
        pre.textContent = "+ " + h.bText.split("\n").join("\n+ ");
        card.appendChild(pre);
      }
      box.appendChild(card);
    }
  }

  async function loadVisualPage() {
    if (!pcm.otherPath || !pcm.open) return;
    const mySeq = ++pcm.visSeq;
    try {
      const r = await invoke("pdf_compare_visual_page", { docId: S.docId, otherPath: pcm.otherPath, page: pcm.page });
      if (mySeq !== pcm.visSeq || !pcm.open) return;
      pcm.maxPages = Math.max(1, r.pageCountA || 1, r.pageCountB || 1);
      const a = $("pcm-img-a"), b = $("pcm-img-b"), d = $("pcm-img-diff");
      if (a) a.src = `data:image/png;base64,${r.pngA}`;
      if (b) b.src = `data:image/png;base64,${r.pngB}`;
      if (d) d.src = `data:image/png;base64,${r.diffPng}`;
      const lbl = $("pcm-page-label");
      if (lbl) lbl.textContent = `第 ${pcm.page} / ${pcm.maxPages} 页`;
      const s = $("pcm-summary");
      if (s) s.textContent = `文本相似度 ${pcm.textReport ? Number(pcm.textReport.similarity).toFixed(2) + "%" : "计算中…"}${pcm.textReport ? " · 差异块 " + pcm.textReport.changedBlocks : ""} · 本页像素差异率 ${(r.changedRatio * 100).toFixed(2)}%`;
    } catch (e) {
      if (mySeq !== pcm.visSeq) return;
      setStatus("渲染视觉对比失败：" + e);
      const s = $("pcm-summary");
      if (s) s.textContent = "视觉对比失败：" + e;
    }
  }

  async function exportTextDiffPdf() {
    if (!pcm.otherPath) { setStatus("请先选择对比文件"); return; }
    const out = await saveDialog({ defaultPath: "文档差异报告.pdf", filters: [{ name: "PDF 文件", extensions: ["pdf"] }] });
    if (!out) return;
    try {
      setStatus("正在生成文本差异报告 PDF…");
      const n = await invoke("pdf_compare_export_text_pdf", { docId: S.docId, otherPath: pcm.otherPath, savePath: out });
      setStatus(`文本差异报告 PDF 已导出（${n} 字节）：${out}`);
    } catch (e) { setStatus("导出文本差异报告失败：" + e); }
  }

  async function exportVisualDiffPdf() {
    if (!pcm.otherPath) { setStatus("请先选择对比文件"); return; }
    const out = await saveDialog({ defaultPath: "视觉差异对比.pdf", filters: [{ name: "PDF 文件", extensions: ["pdf"] }] });
    if (!out) return;
    try {
      setStatus("正在逐页生成视觉差异叠加 PDF…");
      const n = await invoke("pdf_compare_export_visual_pdf", { docId: S.docId, otherPath: pcm.otherPath, savePath: out, maxPages: 50 });
      setStatus(`视觉差异对比 PDF 已导出（共 ${n} 页）：${out}`);
    } catch (e) { setStatus("导出视觉差异 PDF 失败：" + e); }
  }

  function openProCompareStudio() {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    buildCompareDom();
    pcm.open = true;
    $("pro-compare-modal").classList.remove("hidden");
    setCompareMode(pcm.mode);
    if (pcm.otherPath) {
      const empty = $("pcm-empty");
      if (empty) empty.style.display = "none";
      loadTextReport();
      loadVisualPage();
    } else {
      pickOtherForCompare();
    }
  }

  UI.openProCompare = openProCompareStudio;

  window.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && pcm.open) { e.stopPropagation(); closeCompareStudio(); }
    else if (e.key === "Escape" && S._measureKind) { exitMeasureMode(); }
  }, true);

  // ------------------------------------------------------------- Engineering Measure
  const ms = {
    kind: null, // "length" | "perimeter" | "area" | "angle" | null
    points: [], // {page, x, y} in PDF points
    hoverPdf: null,
    scaleMmPerPt: 25.4 / 72.0,
    unit: "mm",
    precision: 2,
  };
  S._measureKind = null;
  S._measureScaleMmPerPt = ms.scaleMmPerPt;
  let measureBar = null;
  const overlays = new Map(); // pageNumber -> {capture, svg}

  function getObjForPage(p) {
    return (S.pageObjs || []).find((o) => o.pageNumber === p);
  }

  function pointFromEventOnObj(e, o) {
    const c = o.annotCanvas || o.canvas || o.wrapper.querySelector("canvas");
    const r = c.getBoundingClientRect();
    const vx = (e.clientX - r.left) * (o.viewport.width / r.width);
    const vy = (e.clientY - r.top) * (o.viewport.height / r.height);
    const [px, py] = o.viewport.convertToPdfPoint(vx, vy);
    return [px, py];
  }

  function ensureMeasureBar() {
    if (measureBar) return measureBar;
    measureBar = document.createElement("div");
    measureBar.id = "measure-bar";
    measureBar.style.display = "none";
    measureBar.innerHTML = `
      <div class="mb-title"><span>工程测量</span><button type="button" id="mb-close" style="border:none;background:none;cursor:pointer;">×</button></div>
      <div class="mb-modes">
        <button type="button" data-mkind="length" data-testid="mb-length">长度</button>
        <button type="button" data-mkind="perimeter">周长</button>
        <button type="button" data-mkind="area" data-testid="mb-area">面积</button>
        <button type="button" data-mkind="angle" data-testid="mb-angle">角度</button>
      </div>
      <div class="mb-live" id="mb-live">移动鼠标查看尺寸，点击添加测量点</div>
      <div class="mb-info" id="mb-scale-info"></div>
      <div class="mb-actions">
        <button type="button" id="mb-finish">完成本段</button>
        <button type="button" id="mb-undo-pt">撤销点</button>
        <button type="button" id="mb-clear-preview">清空草稿点</button>
        <button type="button" id="mb-calib">校准比例</button>
      </div>`;
    document.body.appendChild(measureBar);
    measureBar.querySelectorAll("[data-mkind]").forEach((b) => {
      b.onclick = () => setMeasureKind(b.dataset.mkind);
    });
    $("mb-close").onclick = exitMeasureMode;
    $("mb-finish").onclick = () => finishCurrentMeasurement();
    $("mb-undo-pt").onclick = () => { ms.points.pop(); redrawMeasurePreview(); };
    $("mb-clear-preview").onclick = () => { ms.points = []; redrawMeasurePreview(); };
    $("mb-calib").onclick = openCalibrationDialog;
    return measureBar;
  }

  function updateMeasureBar() {
    ensureMeasureBar();
    measureBar.style.display = ms.kind ? "flex" : "none";
    measureBar.querySelectorAll("[data-mkind]").forEach((b) => b.classList.toggle("active", b.dataset.mkind === ms.kind));
    const si = $("mb-scale-info");
    if (si) si.textContent = `当前比例：1 pt = ${ms.scaleMmPerPt.toFixed(6)} mm（显示单位 ${ms.unit}）`;
  }

  function setMeasureKind(kind) {
    ms.kind = kind;
    S._measureKind = kind;
    ms.points = [];
    ms.hoverPdf = null;
    document.body.classList.add("measure-mode");
    updateMeasureBar();
    rebuildMeasureOverlays();
    redrawMeasurePreview();
    const hint = kind === "angle" ? "角度：依次点击【起点 → 顶点 → 终点】3 点自动出结果" :
      (kind === "area" || kind === "perimeter") ? "点击放置多边形顶点，双击或点「完成本段」闭合计算" : "点击两点测直线距离，多点测折线总长";
    $("mb-live") && ($("mb-live").textContent = hint);
    setStatus("测量模式：" + hint + "（Esc 退出）");
  }

  function exitMeasureMode() {
    ms.kind = null;
    S._measureKind = null;
    ms.points = [];
    ms.hoverPdf = null;
    document.body.classList.remove("measure-mode");
    if (measureBar) measureBar.style.display = "none";
    clearMeasureOverlays();
    setStatus("已退出工程测量模式");
  }

  function clearMeasureOverlays() {
    for (const [, v] of overlays) { v.capture.remove(); v.svg.remove(); }
    overlays.clear();
  }

  function rebuildMeasureOverlays() {
    if (!ms.kind) return;
    const seen = new Set();
    for (const o of S.pageObjs || []) {
      const p = o.pageNumber;
      seen.add(p);
      if (overlays.has(p) && overlays.get(p).capture.isConnected && overlays.get(p).svg.isConnected) continue;
      const wrap = o.wrapper;
      if (!wrap) continue;
      if (getComputedStyle(wrap).position === "static") wrap.style.position = "relative";
      const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
      svg.setAttribute("class", "measure-svg-layer");
      const ns = "http://www.w3.org/2000/svg";
      const poly = document.createElementNS(ns, "polyline");
      poly.setAttribute("fill", "none");
      poly.setAttribute("stroke", "#d9381d");
      poly.setAttribute("stroke-width", "2");
      poly.setAttribute("vector-effect", "non-scaling-stroke");
      svg.appendChild(poly);
      const labelBg = document.createElementNS(ns, "rect");
      labelBg.setAttribute("fill", (getComputedStyle(document.body).getPropertyValue("--accent").trim() || "#7353c6")); labelBg.setAttribute("rx", "3");
      labelBg.setAttribute("class", "measure-label-bg");
      const label = document.createElementNS(ns, "text");
      label.setAttribute("fill", "#ffffff"); label.setAttribute("font-size", "12");
      label.setAttribute("class", "measure-label-text");
      svg.appendChild(labelBg); svg.appendChild(label);
      wrap.appendChild(svg);

      const cap = document.createElement("div");
      cap.className = "measure-capture-layer";
      cap.dataset.measurePage = String(p);
      cap.addEventListener("pointermove", (ev) => {
        if (!ms.kind) return;
        const pt = pointFromEventOnObj(ev, o);
        ms.hoverPdf = { page: p, x: pt[0], y: pt[1] };
        redrawMeasurePreview();
      });
      cap.addEventListener("pointerleave", () => { ms.hoverPdf = null; redrawMeasurePreview(); });
      cap.addEventListener("pointerdown", (ev) => {
        if (ev.button !== 0 || !ms.kind) return;
        ev.preventDefault();
        ev.stopPropagation();
        const pt = pointFromEventOnObj(ev, o);
        onMeasurePointClick(p, pt[0], pt[1]);
      });
      cap.addEventListener("dblclick", (ev) => {
        ev.preventDefault();
        ev.stopPropagation();
        finishCurrentMeasurement();
      });
      cap.addEventListener("contextmenu", (ev) => {
        if (ms.kind === "perimeter" || ms.kind === "area") { ev.preventDefault(); finishCurrentMeasurement(); }
      });
      wrap.appendChild(cap);
      overlays.set(p, { capture: cap, svg });
    }
    for (const [p, v] of [...overlays.entries()]) {
      if (!seen.has(p)) { v.capture.remove(); v.svg.remove(); overlays.delete(p); }
    }
  }

  function pdfToLocal(o, px, py) {
    // Convert PDF point (x,y) to local CSS offset inside wrapper using viewport matrix.
    const c = o.annotCanvas || o.canvas || o.wrapper.querySelector("canvas");
    const r = c.getBoundingClientRect();
    const wr = o.wrapper.getBoundingClientRect();
    // viewport.convertToViewportPoint returns coordinates relative to canvas top-left in CSS pixels at current scale
    const [vx, vy] = o.viewport.convertToViewportPoint(px, py);
    return [ (vx * (r.width / o.viewport.width)) + (r.left - wr.left), (vy * (r.height / o.viewport.height)) + (r.top - wr.top) ];
  }

  function redrawMeasurePreview() {
    if (!ms.kind) return;
    const livePts = ms.points.slice();
    if (ms.hoverPdf && livePts.length && livePts[livePts.length - 1].page === ms.hoverPdf.page) {
      livePts.push(ms.hoverPdf);
    }
    for (const [p, v] of overlays) {
      const poly = v.svg.querySelector("polyline");
      const lbl = v.svg.querySelector("text");
      const bg = v.svg.querySelector(".measure-label-bg");
      const o = getObjForPage(p);
      if (!o) continue;
      const ptsOnPage = livePts.filter((pt) => pt.page === p).map((pt) => pdfToLocal(o, pt.x, pt.y));
      if (ptsOnPage.length >= 2) {
        poly.setAttribute("points", ptsOnPage.map((q) => `${q[0].toFixed(1)},${q[1].toFixed(1)}`).join(" "));
        poly.style.display = "";
        const mid = ptsOnPage[Math.min(ptsOnPage.length - 1, 1)];
        lbl.setAttribute("x", mid[0] + 6); lbl.setAttribute("y", mid[1] - 6);
        bg.setAttribute("x", mid[0] + 3); bg.setAttribute("y", mid[1] - 20);
        bg.setAttribute("width", "150"); bg.setAttribute("height", "18");
        lbl.textContent = "";
      } else {
        poly.setAttribute("points", "");
      }
    }
    // Compute quick client-side preview label text using backend-independent geometry (exact formula matches Rust).
    const previewText = computePreviewText(livePts);
    const liveEl = $("mb-live");
    if (liveEl && ms.points.length) liveEl.textContent = previewText;
  }

  function computePreviewText(livePts) {
    const uf = { mm: 1, cm: 0.1, m: 0.001, in: 1 / 25.4 }[ms.unit] || 1;
    const fmt = (v, u) => `${v.toFixed(ms.precision)} ${u}`;
    if (ms.kind === "angle" && livePts.length >= 2) return `已选 ${livePts.length}/3 点（起点→顶点→终点）`;
    if (livePts.length < 2) return `已放置 ${livePts.length} 点`;
    const dist = (a, b) => Math.hypot(a.x - b.x, a.y - b.y);
    let d = 0;
    for (let i = 1; i < livePts.length; i++) d += dist(livePts[i - 1], livePts[i]);
    if (ms.kind === "length") return fmt(d * ms.scaleMmPerPt * uf, ms.unit);
    if (ms.kind === "perimeter" || ms.kind === "area") {
      d += dist(livePts[livePts.length - 1], livePts[0]);
      if (ms.kind === "perimeter") return fmt(d * ms.scaleMmPerPt * uf, ms.unit);
      let sum = 0;
      for (let i = 0; i < livePts.length; i++) {
        const a = livePts[i], b = livePts[(i + 1) % livePts.length];
        sum += a.x * b.y - b.x * a.y;
      }
      const u2 = { mm: "mm²", cm: "cm²", m: "m²", in: "in²" }[ms.unit] || "mm²";
      return fmt(Math.abs(sum / 2) * Math.pow(ms.scaleMmPerPt, 2) * uf * uf, u2);
    }
    return "";
  }

  async function onMeasurePointClick(page, x, y) {
    if (!ms.kind) return;
    // Disallow chaining across different pages silently.
    if (ms.points.length && ms.points[0].page !== page) ms.points = [];
    ms.points.push({ page, x, y });
    if (ms.kind === "length" && ms.points.length === 2) {
      await finishCurrentMeasurement();
      return;
    }
    if (ms.kind === "angle" && ms.points.length === 3) {
      await finishCurrentMeasurement();
      return;
    }
    redrawMeasurePreview();
  }

  async function finishCurrentMeasurement() {
    if (!ms.kind) return;
    const kind = ms.kind;
    const minPts = kind === "angle" ? 3 : (kind === "area" || kind === "perimeter") ? 3 : 2;
    // Filter trailing near-duplicate points from double-click
    const pts = ms.points.filter((p, i, arr) => i === 0 || Math.hypot(p.x - arr[i - 1].x, p.y - arr[i - 1].y) > 0.6);
    if (pts.length < minPts) {
      setStatus(`测量点不足（${kind === "angle" ? "角度需 3 点" : kind === "length" ? "长度需 2 点" : "面积/周长需至少 3 个顶点"}）`);
      ms.points = [];
      redrawMeasurePreview();
      return;
    }
    const page = pts[0].page;
    const coords = pts.map((p) => [p.x, p.y]);
    try {
      const r = await invoke("pdf_measure_geometry", {
        input: {
          kind, points: coords, scaleMmPerPt: ms.scaleMmPerPt, unit: ms.unit, precision: ms.precision,
        },
      });
      const liveEl = $("mb-live");
      if (liveEl) liveEl.textContent = r.display;

      // Commit as standard PDF annotations (permanent & reviewable in comments panel).
      const labelPos = labelAnchorFor(kind, coords);
      let lastB64 = null;
      if (kind === "length" || kind === "angle") {
        const p0 = coords[0], p1 = kind === "length" ? coords[coords.length - 1] : coords[1];
        const minX = Math.min(p0[0], p1[0]), minY = Math.min(p0[1], p1[1]);
        const w = Math.max(1, Math.abs(p1[0] - p0[0])), h = Math.max(1, Math.abs(p1[1] - p0[1]));
        const res1 = await invoke("pdf_annot_add", {
          docId: S.docId,
          spec: {
            page, kind: "line", rect: [minX, minY, w, h], points: [[p0[0], p0[1]], [p1[0], p1[1]]],
            color: [0.85, 0.22, 0.1], opacity: 1, lineWidth: 1.5, text: r.display, title: "工程测量",
            fontSize: 10, quadRaw: [], inkPaths: [], inReplyTo: "", state: "", angleDeg: 0, style: "",
          },
        });
        lastB64 = res1?.base64;
      } else {
        const xs = coords.map((c) => c[0]), ys = coords.map((c) => c[1]);
        const minX = Math.min(...xs), minY = Math.min(...ys);
        const w = Math.max(1, Math.max(...xs) - minX), h = Math.max(1, Math.max(...ys) - minY);
        const res1 = await invoke("pdf_annot_add", {
          docId: S.docId,
          spec: {
            page, kind: "polyline", rect: [minX, minY, w, h], points: [...coords, coords[0]],
            color: [0.85, 0.22, 0.1], opacity: 1, lineWidth: 1.5, text: r.display, title: "工程测量",
            fontSize: 10, quadRaw: [], inkPaths: [], inReplyTo: "", state: "", angleDeg: 0, style: "",
          },
        });
        lastB64 = res1?.base64;
      }
      if (kind !== "angle") {
        const res2 = await invoke("pdf_annot_add", {
          docId: S.docId,
          spec: {
            page, kind: "freetext", rect: [labelPos[0], labelPos[1] - 4, Math.max(90, r.display.length * 11), 22],
            points: [], color: [0.08, 0.36, 0.74], opacity: 1, lineWidth: 0.6, text: r.display, title: "工程测量",
            fontSize: 10.5, quadRaw: [], inkPaths: [], inReplyTo: "", state: "", angleDeg: 0, style: "",
          },
        });
        lastB64 = res2?.base64 || lastB64;
      }
      if (lastB64 && typeof lastB64 === "string") {
        ms.points = [];
        if (typeof refreshBytes === "function") await refreshBytes(lastB64);
        if (typeof markDirty === "function") markDirty(true);
        if (ms.kind) rebuildMeasureOverlays();
      }
      setStatus(`测量结果：${r.display}（已写入 PDF 测量批注）`);
    } catch (e) {
      setStatus("测量失败：" + e);
      ms.points = [];
    }
    redrawMeasurePreview();
  }

  function labelAnchorFor(kind, coords) {
    const xs = coords.map((c) => c[0]), ys = coords.map((c) => c[1]);
    return [(Math.min(...xs) + Math.max(...xs)) / 2, Math.max(...ys) + 12];
  }

  async function openCalibrationDialog() {
    const r = await openModal({
      title: "测量比例校准（设定 1 pt 对应实际物理尺寸）",
      fields: [
        { key: "mode", label: "校准方式", type: "select", value: "scale", span: 2, options: [
          { value: "scale", label: `直接输入比例（当前 1 pt = ${ms.scaleMmPerPt.toFixed(6)} mm）` },
          { value: "known", label: "先点选一段已知长度，再输入其实际长度" },
        ] },
        { key: "scale", label: "1 pt 对应的毫米数（mm/pt）", type: "number", value: Number(ms.scaleMmPerPt.toFixed(6)), min: 0.000001, step: 0.000001, span: 2,
          visibleIf: (v) => v.mode === "scale" },
        { key: "realLen", label: "已知段落的实际长度数值", type: "number", value: 100, min: 0.0001, span: 1,
          visibleIf: (v) => v.mode === "known" },
        { key: "unit", label: "单位", type: "select", value: ms.unit, span: 1, options: [
          { value: "mm", label: "毫米 mm" }, { value: "cm", label: "厘米 cm" }, { value: "m", label: "米 m" }, { value: "in", label: "英寸 in" },
        ] },
        { key: "distPt", label: "已知段落的图纸长度 (pt，可先自行量取输入)", type: "number", value: 72, min: 0.01, span: 2,
          visibleIf: (v) => v.mode === "known" },
      ],
    });
    if (!r || r.__extra) return;
    if (r.mode === "scale") {
      const sc = Number(r.scale);
      if (!isFinite(sc) || sc <= 0) { setStatus("比例数值无效"); return; }
      ms.scaleMmPerPt = sc;
    } else {
      try {
        const sc = await invoke("pdf_measure_calibrate", { distPt: Number(r.distPt), realValue: Number(r.realLen), realUnit: String(r.unit || "mm") });
        ms.scaleMmPerPt = sc;
      } catch (e) { setStatus("校准失败：" + e); return; }
    }
    ms.unit = String(r.unit || "mm");
    S._measureScaleMmPerPt = ms.scaleMmPerPt;
    updateMeasureBar();
    setStatus(`测量比例已校准：1 pt = ${ms.scaleMmPerPt.toFixed(6)} mm`);
  }

  // Rebuild overlays when viewer pages re-render.
  const viewerEl = $("viewer");
  if (viewerEl && typeof MutationObserver !== "undefined") {
    new MutationObserver(() => { if (ms.kind) setTimeout(() => { rebuildMeasureOverlays(); redrawMeasurePreview(); }, 40); })
      .observe(viewerEl, { childList: true });
  }

  const bind = (id, fn) => { const b = $(id); if (b) b.onclick = fn; };
  bind("btn-pro-measure", () => {
    if (ms.kind === "length") exitMeasureMode();
    else setMeasureKind("length");
  });
  bind("btn-measure-area", () => {
    if (ms.kind === "area") exitMeasureMode();
    else setMeasureKind("area");
  });
  bind("btn-measure-calib", openCalibrationDialog);

  UI._proMeasureState = () => ({ kind: ms.kind, scaleMmPerPt: ms.scaleMmPerPt, unit: ms.unit, points: ms.points.slice() });
  UI._setMeasureKindForTest = (k) => setMeasureKind(k);
}
