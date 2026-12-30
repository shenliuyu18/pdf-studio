// Thumbnail multi-select/drag reorder/context menu + Page Organizer modal + page box/CropBox tools.

export function initPageOrganizer(ctx) {
  const { S, UI, invoke, setStatus, openModal, openConfirmModal } = ctx;
  const refreshBytes = (b64) => (ctx.refreshBytes ? ctx.refreshBytes(b64) : Promise.resolve());
  const markDirty = () => { if (ctx.markDirty) ctx.markDirty(true); };
  const selPages = new Set();
  let lastSelPage = null;
  let dragSrcPage = null;
  let poOpen = false;
  let poSel = new Set();
  let thumbMenu = null;
  let pendingBoxRefresh = null;
  const heldKeys = new Set();
  window.addEventListener("keydown", (e) => heldKeys.add(e.key), true);
  window.addEventListener("keyup", (e) => heldKeys.delete(e.key), true);
  window.addEventListener("blur", () => heldKeys.clear());

  // Position rulers fixed within viewer-wrap: adjust once rulers created dynamically

  async function runPageOp(cmd, args, okMsg, refresh = true) {
    try {
      const b64 = await invoke(cmd, args);
      if (refresh && typeof b64 === "string" && b64) await refreshBytes(b64);
      markDirty();
      if (okMsg) setStatus(okMsg);
      return b64;
    } catch (e) {
      setStatus("页面操作失败: " + e);
      return null;
    }
  }

  function updateThumbSelClasses() {
    document.querySelectorAll("#thumbs .thumb").forEach((el) => {
      const p = Number(el.dataset.page);
      el.classList.toggle("thumb-selected", selPages.has(p));
    });
  }

  function markThumbsDraggable() {
    document.querySelectorAll("#thumbs .thumb").forEach((el) => { el.draggable = true; });
  }

  function computeReorderOrder(n, movingPages, targetPage) {
    // Build current 1..N list; remove moving items and insert them before target's original position.
    const base = [];
    for (let i = 1; i <= n; i++) base.push(i);
    const movingSet = new Set(movingPages);
    const movingItems = base.filter((p) => movingSet.has(p));
    const rest = base.filter((p) => !movingSet.has(p));
    // Target index within rest: position before target original index in rest (or after all if target itself is moving).
    let insertAt = 0;
    for (let i = 0; i < rest.length; i++) {
      if (rest[i] >= targetPage) { insertAt = i; break; }
      insertAt = i + 1;
    }
    rest.splice(insertAt, 0, ...movingItems);
    return rest;
  }

  async function doReorderByDrag(srcPage, targetPage) {
    const moving = selPages.has(srcPage) && selPages.size > 1 ? [...selPages].sort((a, b) => a - b) : [srcPage];
    const order = computeReorderOrder(S.numPages, moving, targetPage);
    if (order.some((v, i) => v !== i + 1)) {
      selPages.clear();
      await runPageOp("reorder_pages", { docId: S.docId, order }, "已通过缩略图拖拽重排页面（可撤销）");
    }
  }

  function showThumbMenu(x, y) {
    if (!thumbMenu) {
      thumbMenu = document.createElement("div");
      thumbMenu.id = "thumb-ctx-menu";
      document.body.appendChild(thumbMenu);
    }
    thumbMenu.innerHTML = "";
    const pages = [...selPages].sort((a, b) => a - b);
    const mk = (label, fn) => {
      const b = document.createElement("button");
      b.type = "button";
      b.textContent = label;
      b.onclick = (e) => { e.stopPropagation(); hideThumbMenu(); fn(); };
      thumbMenu.appendChild(b);
    };
    mk(`右旋 90°（${pages.length} 页）`, async () => {
      await runPageOp("rotate_pages", { docId: S.docId, pages, delta: 90 }, `已旋转 ${pages.length} 页`);
    });
    mk(`左旋 90°（${pages.length} 页）`, async () => {
      await runPageOp("rotate_pages", { docId: S.docId, pages, delta: -90 }, `已左旋 ${pages.length} 页`);
    });
    mk("提取所选页到新 PDF…", async () => {
      const path = await ctx.saveDialog({ defaultPath: "extracted-pages.pdf", filters: [{ name: "PDF", extensions: ["pdf"] }] });
      if (!path) return;
      await runPageOp("extract_pages_to", { docId: S.docId, keep: pages, savePath: path }, `已提取 ${pages.length} 页到新文件`, false);
    });
    mk("删除所选页", async () => {
      if (pages.length >= S.numPages) { setStatus("至少需要保留一页"); return; }
      // Remap session annots.
      const delSet = new Set(pages);
      S.annots = (S.annots || []).filter((a) => !delSet.has(a.page)).map((a) => {
        const before = pages.filter((d) => d < a.page).length;
        return { ...a, page: a.page - before };
      });
      await runPageOp("delete_pages", { docId: S.docId, pages }, `已删除 ${pages.length} 页`);
      selPages.clear();
    });
    mk("插入空白页到所选页之后", async () => {
      const pos = Math.max(...pages);
      await runPageOp("insert_blank_page", { docId: S.docId, position: pos + 1, width: 595, height: 842 }, `已在第 ${pos} 页后插入空白页`);
    });
    mk("打开组织页面大视图", () => openOrganizer());
    thumbMenu.style.left = `${Math.min(window.innerWidth - 190, x)}px`;
    thumbMenu.style.top = `${Math.min(window.innerHeight - 260, y)}px`;
    thumbMenu.style.display = "block";
  }
  function hideThumbMenu() { if (thumbMenu) thumbMenu.style.display = "none"; }
  document.addEventListener("pointerdown", (e) => {
    if (thumbMenu && thumbMenu.style.display !== "none" && !thumbMenu.contains(e.target)) hideThumbMenu();
  }, true);

  const thumbsBox = document.getElementById("thumbs");
  if (thumbsBox) {
    markThumbsDraggable();
    thumbsBox.addEventListener("click", (e) => {
      const div = e.target.closest(".thumb");
      if (!div || !thumbsBox.contains(div)) return;
      const p = Number(div.dataset.page);
      const isCtrl = e.ctrlKey || e.metaKey || heldKeys.has("Control") || heldKeys.has("Meta");
      const isShift = e.shiftKey || heldKeys.has("Shift");
      if (isCtrl || isShift) {
        e.preventDefault();
        e.stopPropagation();
        if (isShift && lastSelPage !== null) {
          const [lo, hi] = lastSelPage < p ? [lastSelPage, p] : [p, lastSelPage];
          for (let i = lo; i <= hi; i++) selPages.add(i);
        } else if (selPages.has(p)) {
          selPages.delete(p);
        } else {
          selPages.add(p);
        }
        if (!selPages.size) selPages.add(p);
        lastSelPage = p;
        updateThumbSelClasses();
        setStatus(`缩略图多选：已选中 ${selPages.size} 页`);
      } else {
        selPages.clear();
        selPages.add(p);
        lastSelPage = p;
        updateThumbSelClasses();
      }
    }, true);
    thumbsBox.addEventListener("dragstart", (e) => {
      const div = e.target.closest(".thumb");
      if (!div) return;
      div.draggable = true;
      dragSrcPage = Number(div.dataset.page);
      try { e.dataTransfer.setData("text/plain", String(dragSrcPage)); e.dataTransfer.effectAllowed = "move"; } catch {}
    });
    thumbsBox.addEventListener("dragover", (e) => {
      const div = e.target.closest(".thumb");
      if (!div) return;
      e.preventDefault();
      div.classList.add("thumb-drag-over");
    });
    thumbsBox.addEventListener("dragleave", (e) => {
      const div = e.target.closest(".thumb");
      if (div) div.classList.remove("thumb-drag-over");
    });
    thumbsBox.addEventListener("drop", (e) => {
      const div = e.target.closest(".thumb");
      if (!div) return;
      e.preventDefault();
      e.stopPropagation();
      div.classList.remove("thumb-drag-over");
      let src = dragSrcPage;
      try { src = Number(e.dataTransfer.getData("text/plain")) || dragSrcPage; } catch {}
      const target = Number(div.dataset.page);
      dragSrcPage = null;
      if (src && target && src !== target) doReorderByDrag(src, target);
    });
    thumbsBox.addEventListener("contextmenu", (e) => {
      const div = e.target.closest(".thumb");
      if (!div) return;
      e.preventDefault();
      e.stopPropagation();
      const p = Number(div.dataset.page);
      if (!selPages.has(p)) { selPages.clear(); selPages.add(p); lastSelPage = p; updateThumbSelClasses(); }
      showThumbMenu(e.clientX, e.clientY);
    });
    if (typeof MutationObserver !== "undefined") {
      new MutationObserver(() => markThumbsDraggable()).observe(thumbsBox, { childList: true });
    }
  }

  // -------------------------------------------------------------------- Organizer modal
  function buildOrganizerDom() {
    let m = document.getElementById("page-organizer-modal");
    if (m) return m;
    m = document.createElement("div");
    m.id = "page-organizer-modal";
    m.className = "hidden";
    const box = document.createElement("div");
    box.className = "po-box";
    const head = document.createElement("div");
    head.className = "po-head";
    const ht = document.createElement("span");
    ht.textContent = "组织页面";
    const sub = document.createElement("span");
    sub.className = "po-subtitle";
    sub.textContent = "点击卡片多选，支持批量旋转、删除、提取与调整顺序";
    const closeB = document.createElement("button");
    closeB.type = "button";
    closeB.id = "po-close";
    closeB.className = "modal-x po-close-x";
    closeB.title = "关闭";
    closeB.innerHTML = '<svg class="ic"><use href="#i-close"/></svg>';
    closeB.onclick = closeOrganizer;
    ht.className = "po-title";
    head.appendChild(ht); head.appendChild(sub); head.appendChild(closeB);

    const bar = document.createElement("div");
    bar.className = "po-bar";
    const mk = (id, label, fn) => {
      const b = document.createElement("button");
      b.type = "button";
      b.id = id;
      b.textContent = label;
      b.onclick = (e) => { e.stopPropagation(); fn(); };
      bar.appendChild(b);
    };
    mk("po-all", "全选", () => {
      poSel = new Set(Array.from({ length: S.numPages }, (_, i) => i + 1));
      renderPoGrid();
    });
    mk("po-rotate", "右旋90°", async () => {
      const pages = poSel.size ? [...poSel] : [1];
      await runPageOp("rotate_pages", { docId: S.docId, pages, delta: 90 }, "已旋转选中页面");
      await reloadPoAfterChange();
    });
    mk("po-left", "前移", async () => moveSelectedCards(-1));
    mk("po-right", "后移", async () => moveSelectedCards(1));
    mk("po-delete", "删除", async () => {
      const pages = [...poSel];
      if (!pages.length || pages.length >= S.numPages) { setStatus("请选择要删除的部分页面（至少保留一页）"); return; }
      await runPageOp("delete_pages", { docId: S.docId, pages }, `已删除 ${pages.length} 页`);
      poSel.clear();
      await reloadPoAfterChange();
    });
    mk("po-extract", "提取", async () => {
      const pages = poSel.size ? [...poSel].sort((a, b) => a - b) : [S.currentPage || 1];
      const path = await ctx.saveDialog({ defaultPath: "pages-out.pdf", filters: [{ name: "PDF", extensions: ["pdf"] }] });
      if (!path) return;
      await runPageOp("extract_pages_to", { docId: S.docId, keep: pages, savePath: path }, "已提取所选页", false);
    });
    mk("po-insert-blank", "插入空白页", async () => {
      const pos = poSel.size ? Math.max(...poSel) : S.currentPage || 1;
      await runPageOp("insert_blank_page", { docId: S.docId, position: pos + 1, width: 595, height: 842 }, "已插入空白页");
      await reloadPoAfterChange();
    });
    mk("po-boxes", "页面框设置", async () => {
      await openPageBoxesModal(poSel.size ? [...poSel].sort((a, b) => a - b) : [S.currentPage || 1]);
    });
    mk("po-crop-pick", "画布框选CropBox", async () => {
      closeOrganizer();
      await runCropBoxPick();
    });

    const grid = document.createElement("div");
    grid.id = "po-grid";
    grid.className = "po-grid";
    box.appendChild(head); box.appendChild(bar); box.appendChild(grid);
    m.appendChild(box);
    document.body.appendChild(m);
    m.addEventListener("mousedown", (e) => { if (e.target === m) closeOrganizer(); });
    return m;
  }

  async function renderPoGrid() {
    const grid = document.getElementById("po-grid");
    if (!grid) return;
    grid.innerHTML = "";
    const thumbs = [...document.querySelectorAll("#thumbs .thumb")];
    for (let p = 1; p <= S.numPages; p++) {
      const card = document.createElement("div");
      card.className = "po-card" + (poSel.has(p) ? " selected" : "");
      card.dataset.poPage = String(p);
      const tc = thumbs[p - 1]?.querySelector("canvas");
      if (tc) {
        const img = document.createElement("img");
        try { img.src = tc.toDataURL("image/png"); } catch {}
        img.width = 105;
        card.appendChild(img);
      }
      const num = document.createElement("div");
      num.className = "po-card-num";
      num.textContent = `第 ${p} 页`;
      card.appendChild(num);
      card.onclick = (ev) => {
        if (ev.ctrlKey || ev.metaKey || ev.shiftKey) {
          if (poSel.has(p)) poSel.delete(p); else poSel.add(p);
        } else {
          poSel = new Set([p]);
        }
        renderPoGrid();
      };
      card.ondblclick = () => { poSel = new Set([p]); closeOrganizer(); ctx.scrollToPage?.(p); };
      grid.appendChild(card);
    }
  }

  async function moveSelectedCards(dir) {
    if (!poSel.size) { setStatus("请先点击选择要移动的页面卡片"); return; }
    const order = Array.from({ length: S.numPages }, (_, i) => i + 1);
    const moving = [...poSel].sort((a, b) => a - b);
    // Move contiguous or individual selected pages by dir positions.
    const arr = order.slice();
    if (dir < 0) {
      for (const m of moving) {
        const idx = arr.indexOf(m);
        if (idx > 0) { arr.splice(idx, 1); arr.splice(idx - 1, 0, m); }
      }
    } else {
      for (const m of moving.slice().reverse()) {
        const idx = arr.indexOf(m);
        if (idx >= 0 && idx < arr.length - 1) { arr.splice(idx, 1); arr.splice(idx + 1, 0, m); }
      }
    }
    if (arr.every((v, i) => v === i + 1)) return;
    await runPageOp("reorder_pages", { docId: S.docId, order }, "已调整页面顺序");
    // Remap selection to new positions: page originally m now at index arr.indexOf(m)+1
    poSel = new Set(moving.map((m) => arr.indexOf(m) + 1).filter((p) => p >= 1));
    await reloadPoAfterChange();
  }

  async function reloadPoAfterChange() {
    if (!poOpen) return;
    await new Promise((r) => setTimeout(r, 60));
    await renderPoGrid();
  }

  function openOrganizer() {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    buildOrganizerDom();
    poOpen = true;
    poSel = new Set([S.currentPage || 1]);
    document.getElementById("page-organizer-modal")?.classList.remove("hidden");
    renderPoGrid();
  }
  function closeOrganizer() {
    poOpen = false;
    document.getElementById("page-organizer-modal")?.classList.add("hidden");
  }

  // -------------------------------------------------------------------- Page box & size & split & merge
  async function openPageBoxesModal(pages) {
    if (!pages.length) return;
    const page = pages[0];
    let defaultRect = [0, 0, 595, 842];
    try {
      const b = await invoke("pdf_get_page_boxes", { docId: S.docId, page });
      if (b && Array.isArray(b.crop)) defaultRect = b.crop.map((v) => Math.round(v * 10) / 10);
    } catch {}
    const r = await openModal({
      title: `设置页面框（应用到 ${pages.length} 页：第 ${pages.join(",")} 页）`,
      fields: [
        { key: "kind", label: "框类型", type: "select", value: "crop", span: 2, options: [
          { value: "crop", label: "CropBox 裁剪框（显示/打印区域）" },
          { value: "media", label: "MediaBox 媒体框（物理纸张）" },
          { value: "trim", label: "TrimBox 裁切框（印前成品尺寸）" },
          { value: "bleed", label: "BleedBox 出血框" },
          { value: "art", label: "ArtBox 作品框" },
        ] },
        { key: "x", label: "左下角 X (pt)", type: "number", value: defaultRect[0], span: 1 },
        { key: "y", label: "左下角 Y (pt)", type: "number", value: defaultRect[1], span: 1 },
        { key: "w", label: "宽 (pt)", type: "number", value: defaultRect[2], min: 1, span: 1 },
        { key: "h", label: "高 (pt)", type: "number", value: defaultRect[3], min: 1, span: 1 },
      ],
    });
    if (!r || r.__extra) return;
    let last = null;
    for (const p of pages) {
      const b64 = await runPageOp("pdf_set_page_box", { docId: S.docId, page: p, kind: String(r.kind || "crop"), rect: [Number(r.x), Number(r.y), Number(r.w), Number(r.h)] }, "", false);
      if (b64) last = b64;
    }
    if (last) {
      pendingBoxRefresh = (async () => {
        try { await refreshBytes(last); markDirty(); }
        finally { pendingBoxRefresh = null; }
      })();
      await pendingBoxRefresh;
    }
    setStatus("页面框已更新");
    await reloadPoAfterChange();
  }

  async function runCropBoxPick() {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    if (pendingBoxRefresh) { try { await pendingBoxRefresh; } catch {} }
    if (!ctx.pickRegion) return;
    const res = await ctx.pickRegion({ title: "框选 CropBox 裁剪框区域", mode: "rect", multi: false, showOk: false });
    if (!res || !res.rects || !res.rects[0]) { setStatus("已取消框选裁剪框"); return; }
    await runPageOp("pdf_set_page_box", { docId: S.docId, page: res.page, kind: "crop", rect: res.rects[0] }, `已设置第 ${res.page} 页 CropBox 裁剪框`);
  }

  async function runPageSizeDialog() {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    const r = await openModal({
      title: "统一页面尺寸（缩放原内容居中适应）",
      fields: [
        { key: "preset", label: "纸张预设", type: "select", value: "595x842", span: 2, options: [
          { value: "595x842", label: "A4 纵向 (595×842 pt)" },
          { value: "842x595", label: "A4 横向 (842×595 pt)" },
          { value: "842x1191", label: "A3 纵向 (842×1191 pt)" },
          { value: "612x792", label: "Letter 纵向 (612×792 pt)" },
        ] },
        { key: "fit", label: "保持纵横比居中适应（不拉伸变形）", type: "checkbox", value: true },
      ],
    });
    if (!r || r.__extra) return;
    const [w, h] = String(r.preset || "595x842").split("x").map(Number);
    await runPageOp("pdf_resize_pages", { docId: S.docId, width: w, height: h, pages: [], aspectFit: !!r.fit }, "已将页面统一为目标尺寸");
  }

  async function runSplitHalvesDialog() {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    const scope = await openModal({
      title: "拆分横向双页为左右两页",
      fields: [{ key: "scope", label: "拆分范围", type: "select", value: "current", options: [
        { value: "landscape", label: "全部横向页面（宽 > 高）" },
        { value: "current", label: `仅当前第 ${S.currentPage} 页` },
      ] }],
    });
    if (!scope || scope.__extra || !scope.scope) return;
    let pages = [];
    if (scope.scope === "current") pages = [S.currentPage];
    else {
      for (let p = 1; p <= S.numPages; p++) {
        const vp = S.pdf ? (await S.pdf.getPage(p)).getViewport({ scale: 1 }) : null;
        if (vp && vp.width > vp.height) pages.push(p);
      }
    }
    if (!pages.length) { setStatus("所选范围内没有横向页面，未拆分"); return; }
    await runPageOp("pdf_split_halves", { docId: S.docId, pages }, `已将 ${pages.length} 个横向页拆分为 ${pages.length * 2} 页`);
  }

  async function runMergeMultiFiles() {
    const paths = await ctx.openDialog({ multiple: true, filters: [{ name: "PDF 文件", extensions: ["pdf"] }] });
    const list = Array.isArray(paths) ? paths.filter(Boolean) : (paths ? [paths] : []);
    if (list.length < 1) return;
    const outPath = await ctx.saveDialog({ defaultPath: "merged-output.pdf", filters: [{ name: "PDF 文件", extensions: ["pdf"] }] });
    if (!outPath) return;
    try {
      setStatus(`正在合并 ${list.length} 个 PDF 文件…`);
      const total = await invoke("merge_files_to_pdf", { paths: list, outPath, addBookmarks: true });
      setStatus(`多文件合并完成：${list.length} 个文件共 ${total} 页 → ${outPath.split(/[\\/]/).pop()}（已生成文件名书签）`);
    } catch (e) { setStatus("多文件合并失败: " + e); }
  }

  const bind = (id, fn) => { const b = document.getElementById(id); if (b) b.onclick = fn; };
  bind("btn-page-organizer", openOrganizer);
  bind("btn-cropbox-pick", runCropBoxPick);
  bind("btn-page-size", runPageSizeDialog);
  bind("btn-split-spread", runSplitHalvesDialog);
  bind("btn-merge-multi", runMergeMultiFiles);
  bind("btn-page-boxes-all", () => {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    openPageBoxesModal([S.currentPage || 1]);
  });
  bind("btn-replace-pages", async () => {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    const path = await ctx.openDialog({ multiple: false, filters: [{ name: "源 PDF 文件", extensions: ["pdf"] }] });
    if (!path) return;
    const defP = S.currentPage || 1;
    const r = await openModal({
      title: "从外部 PDF 替换页面（保持当前文档总页数）",
      fields: [
        { key: "from", label: "当前文档起始页", type: "number", value: defP, min: 1, max: S.numPages || 99999, required: true },
        { key: "to", label: "当前文档结束页", type: "number", value: defP, min: 1, max: S.numPages || 99999, required: true },
        { key: "other_from", label: "源 PDF 起始页", type: "number", value: 1, min: 1, max: 99999, required: true },
      ],
    });
    if (!r || r.__extra) return;
    const from = Number(r.from) || 1;
    const to = Number(r.to) || from;
    const otherFrom = Number(r.other_from) || 1;
    setStatus("正在替换页面…");
    await runPageOp("pdf_replace_pages_from_file", { docId: S.docId, otherPath: path, from, to, otherFrom }, `已用 ${path.split(/[\\/]/).pop()} 第 ${otherFrom} 页起内容替换第 ${from}–${to} 页（可撤销）`);
  });
}
