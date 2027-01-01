// Pro annotation tools, backend /Annot commit, review threads, XFDF & select/move/delete.

import "../styles/annotReview.css";

const KIND_CN = {
  highlight: "高亮", underline: "下划线", strikeout: "删除线", squiggly: "波浪线",
  note: "便签", freetext: "自由文本", rect: "矩形", circle: "椭圆", ellipse: "椭圆",
  line: "直线", arrow: "箭头", polygon: "多边形", polyline: "折线", cloud: "云线",
  ink: "画笔", stamp: "图章", caret: "插入符", redact: "脱敏标记", reply: "回复",
};

function hexToRgb01(hex) {
  const h = String(hex || "").replace("#", "").trim();
  if (h.length >= 6) {
    return [parseInt(h.slice(0, 2), 16) / 255, parseInt(h.slice(2, 4), 16) / 255, parseInt(h.slice(4, 6), 16) / 255];
  }
  return [1.0, 0.85, 0.2];
}

function decodeB64Text(b64) {
  const bin = atob(b64 || "");
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return new TextDecoder("utf-8").decode(bytes);
}

export function initAnnotReview(ctx) {
  const { S, UI, invoke, setStatus, openModal, openConfirmModal } = ctx;
  S.pdfAnnots = Array.isArray(S.pdfAnnots) ? S.pdfAnnots : [];
  S._annotSelectMode = false;
  S._newAnnotTool = null;
  S._selectedAnnotId = "";
  let dragState = null;
  let draftRect = null;
  let ctxMenu = null;

  const viewer = document.getElementById("viewer");
  const redrawAll = () => { if (ctx.redrawAll) ctx.redrawAll(); };
  const refreshBytes = (b64) => (ctx.refreshBytes ? ctx.refreshBytes(b64) : Promise.resolve());

  async function loadPdfAnnots() {
    if (!S.docId) { S.pdfAnnots = []; renderCommentsPanel(); return; }
    const docAt = S.docId;
    try {
      const res = await invoke("get_pdf_annots", { docId: S.docId });
      if (S.docId !== docAt) return;
      if (Array.isArray(res)) S.pdfAnnots = res;
    } catch {
      // Backend/mock without this command: keep session-only behavior.
    }
    renderCommentsPanel();
  }
  UI.refreshPdfAnnots = loadPdfAnnots;

  function currentColor() {
    const c = document.getElementById("annot-color");
    return hexToRgb01(c ? c.value : "#ffd633");
  }

  async function applyResult(res, msg) {
    if (res && res.base64) await refreshBytes(res.base64);
    await loadPdfAnnots();
    redrawAll();
    if (res && msg) setStatus(msg);
    if (ctx.markDirty && res && res.base64) ctx.markDirty(true);
  }

  async function addAnnot(spec, okMsg) {
    if (!S.docId) { setStatus("请先打开 PDF"); return null; }
    try {
      const full = {
        page: 1, kind: "rect", rect: [100, 600, 100, 24], color: [1, 0.85, 0.2], opacity: 0.85,
        lineWidth: 2, text: "", title: "", fontSize: 12, points: [], quadRaw: [], inkPaths: [],
        inReplyTo: "", state: "", angleDeg: 0, style: "", ...spec,
      };
      const res = await invoke("pdf_annot_add", { docId: S.docId, spec: full });
      await applyResult(res, okMsg || "已添加批注");
      return res ? res.id : null;
    } catch (e) {
      setStatus("添加批注失败: " + e);
      return null;
    }
  }

  async function patchAnnot(id, patch, okMsg) {
    try {
      const clean = { ...patch };
      const res = await invoke("pdf_annot_update", { docId: S.docId, id, patch: clean });
      await applyResult(res, okMsg || "批注已更新");
    } catch (e) {
      setStatus("更新批注失败: " + e);
    }
  }

  async function deleteAnnotById(id) {
    if (!id) return;
    try {
      const res = await invoke("pdf_annot_delete", { docId: S.docId, id });
      if (S._selectedAnnotId === id) S._selectedAnnotId = "";
      await applyResult(res, "批注已删除");
    } catch (e) {
      setStatus("删除批注失败: " + e);
    }
  }

  async function replyToAnnot(id) {
    const r = await openModal({
      title: "回复批注",
      fields: [
        { key: "text", label: "回复内容", type: "textarea", required: true },
        { key: "author", label: "署名", type: "text", value: "审阅人" },
      ],
    });
    if (!r || r.__extra || !r.text) return;
    try {
      const res = await invoke("pdf_annot_reply", { docId: S.docId, parentId: id, text: String(r.text), author: String(r.author || "") });
      await applyResult(res, "已添加回复");
    } catch (e) {
      setStatus("回复失败: " + e);
    }
  }

  // ------------------------------------------------------------------ overlay drawing hook
  UI._drawAnnotSelection = (obj, ctx2d) => {
    ctx2d.save();
    const drawRectLocal = (rect, color, dash, handles) => {
      const [x, y, w, h] = rect;
      const [vx1, vy1] = obj.viewport.convertToViewportPoint(x, y + h);
      const [vx2, vy2] = obj.viewport.convertToViewportPoint(x + w, y);
      const left = Math.min(vx1, vx2);
      const top = Math.min(vy1, vy2);
      const rw = Math.abs(vx2 - vx1);
      const rh = Math.abs(vy2 - vy1);
      ctx2d.strokeStyle = color;
      ctx2d.lineWidth = 1.5;
      ctx2d.setLineDash(dash);
      ctx2d.strokeRect(left, top, rw, rh);
      ctx2d.setLineDash([]);
      if (handles) {
        ctx2d.fillStyle = "#ffffff";
        for (const [hx, hy] of [[left, top], [left + rw, top], [left, top + rh], [left + rw, top + rh]]) {
          ctx2d.fillRect(hx - 3, hy - 3, 6, 6);
          ctx2d.strokeRect(hx - 3, hy - 3, 6, 6);
        }
      }
      return { left, top, rw, rh };
    };
    if (S._selectedAnnotId) {
      const sel = S.pdfAnnots.find((a) => a.id === S._selectedAnnotId);
      if (sel && sel.page === obj.pageNumber) {
        const r = dragState && dragState.moved && dragState.curRect ? dragState.curRect : sel.rect;
        drawRectLocal(r, (getComputedStyle(document.body).getPropertyValue("--accent").trim() || "#7353c6"), [5, 3], true);
      }
    }
    if (draftRect && draftRect.page === obj.pageNumber) {
      drawRectLocal(draftRect.rect, (getComputedStyle(document.body).getPropertyValue("--accent").trim() || "#7353c6"), [3, 3], false);
    }
    ctx2d.restore();
  };

  // ------------------------------------------------------------------ tools & selection modes
  const toolButtons = [
    ["btn-annot-select", "select"],
    ["btn-sticky-note", "note"],
    ["btn-underline", "underline"],
    ["btn-strikeout", "strikeout"],
    ["btn-squiggly", "squiggly"],
    ["btn-ellipse", "ellipse"],
    ["btn-arrow", "arrow"],
    ["btn-seal-stamp", "stamp"],
  ];

  function refreshToolButtons(activeMode) {
    for (const [id, m] of toolButtons) {
      const b = document.getElementById(id);
      if (b) b.classList.toggle("active", m === activeMode);
    }
    document.body.classList.toggle("annot-select-mode", activeMode === "select");
  }

  function setMode(mode) {
    const target = mode || null;
    S._annotSelectMode = target === "select";
    S._newAnnotTool = target && target !== "select" ? target : null;
    if (target) {
      S._selectTextMode = false;
      document.body.classList.remove("select-text-mode");
      document.getElementById("btn-select-text")?.classList.remove("active");
      if (S.tool && S.tool !== "none") {
        document.querySelector('#annotbar .tool[data-tool="none"]')?.click();
      }
    }
    if (target !== "select" && target !== null) S._selectedAnnotId = "";
    refreshToolButtons(target);
    redrawAll();
    if (target === "select") setStatus("选择批注：点击文档中的 PDF 批注可选中、拖动移动或右键修改属性");
    else if (target) setStatus(`批注工具：在页面上${target === "note" || target === "stamp" ? "单击放置" : "拖拽绘制"}（按 Esc 退出）`);
  }

  for (const [id, m] of toolButtons) {
    const b = document.getElementById(id);
    if (b) b.onclick = () => {
      const cur = m === "select" ? (S._annotSelectMode ? "select" : null) : (S._newAnnotTool === m ? m : null);
      setMode(cur ? null : m);
    };
  }

  document.querySelectorAll("#annotbar .tool").forEach((b) => {
    b.addEventListener("click", () => {
      if (b.dataset.tool && b.dataset.tool !== "none") setMode(null);
    });
  });

  window.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      if (S._annotSelectMode || S._newAnnotTool) { setMode(null); }
      hideCtxMenu();
    } else if (e.key === "Delete" && S._selectedAnnotId) {
      const tag = (document.activeElement && document.activeElement.tagName) || "";
      const modalOpen = !document.getElementById("text-modal")?.classList.contains("hidden") || !document.getElementById("confirm-modal")?.classList.contains("hidden");
      if (tag !== "INPUT" && tag !== "TEXTAREA" && !modalOpen) {
        e.preventDefault();
        openConfirmModal({
          title: "删除批注",
          message: "确定删除选中的批注吗？",
          buttons: [{ label: "删除", value: "yes", primary: true }, { label: "取消", value: null }],
        }).then((c) => { if (c === "yes") deleteAnnotById(S._selectedAnnotId); });
      }
    }
  });

  function pointFromEvent(e, o) {
    const r = o.annotCanvas.getBoundingClientRect();
    const vx = (e.clientX - r.left) * (o.viewport.width / r.width);
    const vy = (e.clientY - r.top) * (o.viewport.height / r.height);
    return o.viewport.convertToPdfPoint(vx, vy);
  }

  function findObjAt(e) {
    const w = e.target && e.target.closest ? e.target.closest(".page-wrapper") : null;
    if (!w) return null;
    const pnum = Number(w.dataset.page);
    return S.pageObjs.find((o) => o.pageNumber === pnum) || null;
  }

  function hitAnnot(o, px, py) {
    const list = S.pdfAnnots.filter((a) => a.page === o.pageNumber && a.subtype !== "reply" && a.subtype !== "link" && a.subtype !== "widget");
    for (let i = list.length - 1; i >= 0; i--) {
      const a = list[i];
      const [x, y, w, h] = a.rect;
      if (px >= x - 2 && px <= x + w + 2 && py >= y - 2 && py <= y + h + 2) return a;
    }
    return null;
  }

  if (viewer) {
    viewer.addEventListener("pointerdown", (e) => {
      if (e.button !== 0) return;
      if (S._pinchActive || S._pinchTouchBlock) return;
      const o = findObjAt(e);
      if (!o) return;
      if (S._newAnnotTool) {
        e.preventDefault();
        e.stopImmediatePropagation();
        handleNewToolStart(e, o);
      } else if (S._annotSelectMode) {
        e.preventDefault();
        e.stopImmediatePropagation();
        const [px, py] = pointFromEvent(e, o);
        const hit = hitAnnot(o, px, py);
        if (hit) {
          S._selectedAnnotId = hit.id;
          dragState = { id: hit.id, startX: px, startY: py, origRect: hit.rect, curRect: hit.rect, moved: false };
        } else {
          S._selectedAnnotId = "";
          dragState = null;
        }
        renderCommentsPanel();
        redrawAll();
      }
    }, true);

    viewer.addEventListener("contextmenu", (e) => {
      if (!S._annotSelectMode) return;
      const o = findObjAt(e);
      if (!o) return;
      const [px, py] = pointFromEvent(e, o);
      const hit = hitAnnot(o, px, py);
      if (hit) {
        e.preventDefault();
        e.stopImmediatePropagation();
        S._selectedAnnotId = hit.id;
        renderCommentsPanel();
        redrawAll();
        showCtxMenu(e.clientX, e.clientY, hit);
      }
    }, true);
  }

  window.addEventListener("pointermove", (e) => {
    if (dragState) {
      const o = S.pageObjs.find((pg) => pg.pageNumber === (S.pdfAnnots.find((a) => a.id === dragState.id)?.page || S.currentPage));
      if (!o) return;
      const [px, py] = pointFromEvent(e, o);
      const dx = px - dragState.startX;
      const dy = py - dragState.startY;
      if (Math.abs(dx) > 0.5 || Math.abs(dy) > 0.5) dragState.moved = true;
      dragState.curRect = [dragState.origRect[0] + dx, dragState.origRect[1] + dy, dragState.origRect[2], dragState.origRect[3]];
      redrawAll();
    } else if (S._newAnnotTool && isDragTool(S._newAnnotTool)) {
      if (!e.buttons) return;
      const o = findObjAt(e);
      if (!o) return;
      const [px, py] = pointFromEvent(e, o);
      if (toolStart) {
        const x = Math.min(toolStart[0], px), y = Math.min(toolStart[1], py);
        draftRect = { page: o.pageNumber, rect: [x, y, Math.abs(px - toolStart[0]), Math.abs(py - toolStart[1])] };
        redrawAll();
      }
    }
  });

  window.addEventListener("pointerup", () => {
    if (!dragState) return;
    const ds = dragState;
    dragState = null;
    if (ds.moved && ds.curRect) {
      patchAnnot(ds.id, { rect: ds.curRect }, "已移动批注位置");
    } else {
      redrawAll();
    }
  });

  window.addEventListener("pointercancel", () => {
    if (!dragState) return;
    dragState = null;
    redrawAll();
  });

  let toolStart = null;
  const isDragTool = (t) => ["underline", "strikeout", "squiggly", "ellipse", "arrow"].includes(t);

  function handleNewToolStart(e, o) {
    const [px, py] = pointFromEvent(e, o);
    if (isDragTool(S._newAnnotTool)) {
      toolStart = [px, py];
      draftRect = { page: o.pageNumber, rect: [px, py, 1, 1] };
      const cleanupFinish = () => {
        window.removeEventListener("pointerup", finish, true);
        window.removeEventListener("pointercancel", cancelFinish, true);
      };
      const cancelFinish = () => {
        cleanupFinish();
        toolStart = null;
        draftRect = null;
        redrawAll();
      };
      const finish = (ev) => {
        cleanupFinish();
        const [ex, ey] = pointFromEvent(ev, o);
        const st = toolStart || [px, py];
        toolStart = null;
        draftRect = null;
        redrawAll();
        const x0 = Math.min(st[0], ex), y0 = Math.min(st[1], ey);
        const w = Math.max(8, Math.abs(ex - st[0]));
        const h = Math.max(8, Math.abs(ey - st[1]));
        const tool = S._newAnnotTool;
        const rect = [x0, y0, w, h];
        if (tool === "arrow") {
          addAnnot({ page: o.pageNumber, kind: "arrow", rect, points: [st, [ex, ey]], color: currentColor(), opacity: 1.0, text: "箭头批注" }, "已添加箭头批注");
        } else {
          addAnnot({ page: o.pageNumber, kind: tool, rect, color: currentColor(), opacity: tool === "underline" || tool === "strikeout" || tool === "squiggly" ? 1.0 : currentOpacity(), text: "" }, "已添加批注");
        }
        setMode(null);
      };
      window.addEventListener("pointerup", finish, true);
      window.addEventListener("pointercancel", cancelFinish, true);
      return;
    }
    const tool = S._newAnnotTool;
    setMode(null);
    if (tool === "note") {
      openModal({
        title: "添加便签批注",
        fields: [
          { key: "text", label: "便签内容", type: "textarea", required: true },
          { key: "author", label: "作者", type: "text", value: "审阅人" },
        ],
      }).then((r) => {
        if (!r || r.__extra || !r.text) return;
        addAnnot({ page: o.pageNumber, kind: "note", rect: [px - 4, py - 20, 22, 22], color: currentColor(), opacity: 1, text: String(r.text), title: String(r.author || "") }, "已添加便签");
      });
    } else if (tool === "stamp") {
      openModal({
        title: "添加图章",
        fields: [
          { key: "text", label: "印章文字", type: "text", value: "已审阅", required: true },
          { key: "color", label: "印章颜色", type: "color", value: "#d13438" },
          { key: "angle", label: "倾斜角度（度）", type: "number", value: -12 },
        ],
      }).then((r) => {
        if (!r || r.__extra || !r.text) return;
        addAnnot({
          page: o.pageNumber, kind: "stamp", rect: [px - 75, py - 26, 150, 56], color: hexToRgb01(r.color || "#d13438"),
          opacity: 0.92, text: String(r.text), angleDeg: Number(r.angle) || 0, fontSize: 22,
        }, "已添加图章");
      });
    }
  }

  function currentOpacity() {
    const o = document.getElementById("annot-opacity");
    return o ? Number(o.value) || 0.85 : 0.85;
  }

  // ------------------------------------------------------------------ context menu
  function hideCtxMenu() {
    if (ctxMenu) ctxMenu.style.display = "none";
  }
  function showCtxMenu(x, y, item) {
    if (!ctxMenu) {
      ctxMenu = document.createElement("div");
      ctxMenu.id = "annot-ctx-menu";
      document.body.appendChild(ctxMenu);
    }
    ctxMenu.innerHTML = "";
    const mk = (label, fn) => {
      const b = document.createElement("button");
      b.type = "button";
      b.textContent = label;
      b.onclick = (ev) => { ev.stopPropagation(); hideCtxMenu(); fn(); };
      ctxMenu.appendChild(b);
    };
    mk("修改外观与颜色…", async () => {
      const r = await openModal({
        title: "批注外观",
        fields: [
          { key: "color", label: "颜色", type: "color", value: "#" + item.color.map((v) => Math.round(v * 255).toString(16).padStart(2, "0")).join("") },
          { key: "opacity", label: "不透明度", type: "number", value: Number(item.opacity || 0.85), min: 0.05, max: 1 },
          { key: "lineWidth", label: "线宽 (pt)", type: "number", value: Number(item.lineWidth || 2), min: 0.5, max: 20 },
        ],
      });
      if (!r || r.__extra) return;
      await patchAnnot(item.id, { color: hexToRgb01(r.color), opacity: Number(r.opacity), lineWidth: Number(r.lineWidth) }, "批注外观已修改");
    });
    mk("编辑备注文字…", async () => {
      const r = await openModal({
        title: "编辑批注文字",
        fields: [{ key: "text", label: "内容", type: "textarea", value: item.contents || "" }],
      });
      if (!r || r.__extra || typeof r.text !== "string") return;
      await patchAnnot(item.id, { text: r.text }, "批注内容已更新");
    });
    mk("添加回复…", () => replyToAnnot(item.id));
    mk("标记为「已接受」", () => patchAnnot(item.id, { state: "已接受" }, "已标记为已接受"));
    mk("标记为「已解决」", () => patchAnnot(item.id, { state: "已解决" }, "已标记为已解决"));
    mk("删除批注", async () => {
      const c = await openConfirmModal({ title: "删除批注", message: "确定删除该批注吗？", buttons: [{ label: "删除", value: "yes", primary: true }, { label: "取消", value: null }] });
      if (c === "yes") deleteAnnotById(item.id);
    });
    ctxMenu.style.left = `${Math.min(window.innerWidth - 190, x)}px`;
    ctxMenu.style.top = `${Math.min(window.innerHeight - 260, y)}px`;
    ctxMenu.style.display = "block";
  }
  document.addEventListener("pointerdown", (e) => {
    if (ctxMenu && ctxMenu.style.display !== "none" && !ctxMenu.contains(e.target)) hideCtxMenu();
  }, true);

  // ------------------------------------------------------------------ comments review panel
  const filterState = { type: "all", state: "all", author: "all", q: "" };
  let lastFilterDocId = null;
  let filterBarEl = null;
  let lastTypeSig = "";
  let lastAuthorSig = "";

  function cardTextOf(div) {
    return [...div.querySelectorAll(".ctext")].map((el) => el.textContent || "").join(" ").toLowerCase();
  }

  function cardMatches(div) {
    if (filterState.author !== "all") return false;
    if (filterState.type !== "all" && (div.dataset.ftype || "") !== filterState.type) return false;
    const st = div.dataset.fstate || "";
    if (filterState.state === "none" && st) return false;
    if (filterState.state !== "all" && filterState.state !== "none" && st !== filterState.state) return false;
    const q = filterState.q.trim().toLowerCase();
    if (q && !cardTextOf(div).includes(q)) return false;
    return true;
  }

  function applyFilterToCards() {
    const box = document.getElementById("comments-list");
    if (!box) return;
    const pdfItems = Array.isArray(S.pdfAnnots) ? S.pdfAnnots : [];
    const byId = new Map(pdfItems.map((i) => [i.id, i]));
    const cards = [...box.querySelectorAll(".citem")];
    let shown = 0;
    for (const c of cards) {
      const pdfItem = c.dataset.annotId ? byId.get(c.dataset.annotId) : null;
      const ok = pdfItem ? itemMatchesFilter(pdfItem, pdfItems) : cardMatches(c);
      c.style.display = ok ? "" : "none";
      if (ok) shown++;
    }
    let noMatch = box.querySelector(".ar-no-match");
    if (cards.length > 0 && shown === 0) {
      if (!noMatch) {
        noMatch = document.createElement("div");
        noMatch.className = "pempty ar-no-match";
        noMatch.textContent = "没有符合当前筛选条件的批注";
        box.appendChild(noMatch);
      }
    } else if (noMatch) {
      noMatch.remove();
    }
    const cnt = filterBarEl && filterBarEl.querySelector(".ar-f-count");
    if (cnt) cnt.textContent = `显示 ${shown} / ${cards.length} 条`;
  }

  function ensureFilterBar() {
    if (filterBarEl) return filterBarEl;
    filterBarEl = document.createElement("div");
    filterBarEl.className = "ar-filter-bar";
    filterBarEl.innerHTML = `
      <div class="ar-f-row">
        <select class="ar-f-type" aria-label="按类型筛选批注"><option value="all">全部类型</option></select>
        <select class="ar-f-state" aria-label="按状态筛选批注">
          <option value="all">全部状态</option>
          <option value="none">未标记状态</option>
          <option value="已接受">已接受</option>
          <option value="已解决">已解决</option>
        </select>
      </div>
      <div class="ar-f-row">
        <select class="ar-f-author" aria-label="按作者筛选批注"><option value="all">全部作者</option></select>
      </div>
      <div class="ar-f-row ar-f-q-row">
        <input type="search" class="ar-f-q" placeholder="筛选批注内容、回复或作者…" aria-label="筛选批注内容" />
      </div>
      <div class="ar-f-meta">
        <span class="ar-f-count"></span>
        <button type="button" id="btn-annot-export-csv" class="ar-csv-btn" title="导出当前筛选结果为 CSV 表格">导出 CSV</button>
        <button type="button" id="btn-annot-export-xlsx" class="ar-csv-btn" title="导出当前筛选结果为 Excel (.xlsx) 工作簿（含样式表头，Excel 直接打开不乱码）">导出 Excel</button>
      </div>`;
    filterBarEl.querySelector(".ar-f-type").addEventListener("change", (e) => { filterState.type = e.target.value; applyFilterToCards(); });
    filterBarEl.querySelector(".ar-f-state").addEventListener("change", (e) => { filterState.state = e.target.value; applyFilterToCards(); });
    filterBarEl.querySelector(".ar-f-author").addEventListener("change", (e) => { filterState.author = e.target.value; applyFilterToCards(); });
    filterBarEl.querySelector(".ar-f-q").addEventListener("input", (e) => { filterState.q = e.target.value; applyFilterToCards(); });
    filterBarEl.querySelector("#btn-annot-export-csv").addEventListener("click", (e) => { e.stopPropagation(); reviewActions.exportCsv(); });
    filterBarEl.querySelector("#btn-annot-export-xlsx").addEventListener("click", (e) => { e.stopPropagation(); reviewActions.exportXlsx(); });
    return filterBarEl;
  }

  function syncAuthorOptions(pdfItems) {
    const sel = filterBarEl && filterBarEl.querySelector(".ar-f-author");
    if (!sel) return;
    const authors = [...new Set(pdfItems.filter((i) => !i.inReplyTo && (i.title || "").trim()).map((i) => i.title.trim()))];
    const sig = authors.join("|");
    if (sig === lastAuthorSig) return;
    lastAuthorSig = sig;
    const cur = filterState.author;
    sel.innerHTML = '<option value="all">全部作者</option>' + authors.map((a) => {
      const escA = a.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
      return `<option value="${escA}">${escA}</option>`;
    }).join("");
    sel.value = authors.includes(cur) ? cur : "all";
    filterState.author = sel.value;
  }

  function syncTypeOptions(pdfItems) {
    const sel = filterBarEl && filterBarEl.querySelector(".ar-f-type");
    if (!sel) return;
    const subs = [...new Set(pdfItems.map((i) => i.subtype).filter(Boolean))];
    const sig = subs.join("|");
    if (sig === lastTypeSig) return;
    lastTypeSig = sig;
    const cur = filterState.type;
    sel.innerHTML = '<option value="all">全部类型</option>' + subs.map((s) => `<option value="${s}">${KIND_CN[s] || s}</option>`).join("");
    sel.value = subs.includes(cur) ? cur : "all";
    filterState.type = sel.value;
  }

  function itemMatchesFilter(item, pdfItems) {
    if (filterState.author !== "all" && (item.title || "").trim() !== filterState.author) return false;
    if (filterState.type !== "all" && item.subtype !== filterState.type) return false;
    if (filterState.state === "none" && item.state) return false;
    if (filterState.state !== "all" && filterState.state !== "none" && (item.state || "") !== filterState.state) return false;
    const q = filterState.q.trim().toLowerCase();
    if (q) {
      const reps = pdfItems.filter((r) => r.inReplyTo === item.id).map((r) => r.contents || "").join(" ");
      const hay = `${item.contents || ""} ${item.title || ""} ${reps}`.toLowerCase();
      if (!hay.includes(q)) return false;
    }
    return true;
  }

  async function exportAnnotsCsv(savePathOpt) {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    const docId0 = S.docId;
    const pdfItems = Array.isArray(S.pdfAnnots) ? S.pdfAnnots : [];
    const activeFilter = filterState.type !== "all" || filterState.state !== "all" || filterState.author !== "all" || !!filterState.q.trim();
    const ids = activeFilter ? pdfItems.filter((i) => !i.inReplyTo && itemMatchesFilter(i, pdfItems)).map((i) => i.id) : null;
    if (activeFilter && ids.length === 0) {
      setStatus("当前筛选条件下没有已写入 PDF 的批注可导出");
      return 0;
    }
    const path = (typeof savePathOpt === "string" && savePathOpt) ? savePathOpt : await ctx.saveDialog({ defaultPath: "批注列表.csv", filters: [{ name: "CSV 表格 (Excel 可直接打开)", extensions: ["csv"] }] });
    if (!path) return;
    try {
      const n = await invoke("pdf_annot_export_csv", { docId: docId0, savePath: path, ids });
      const sessNote = (Array.isArray(S.annots) && S.annots.length) ? "（不含未转存的会话批注）" : "";
      setStatus(`已导出 ${n} 条批注到 CSV${activeFilter ? "（当前筛选结果）" : "（全部批注）"}${sessNote}`);
      return n;
    } catch (e) { setStatus("导出批注 CSV 失败: " + e); }
  }

  async function exportAnnotsXlsx(savePathOpt) {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    const docId0 = S.docId;
    const pdfItems = Array.isArray(S.pdfAnnots) ? S.pdfAnnots : [];
    const activeFilter = filterState.type !== "all" || filterState.state !== "all" || filterState.author !== "all" || !!filterState.q.trim();
    const ids = activeFilter ? pdfItems.filter((i) => !i.inReplyTo && itemMatchesFilter(i, pdfItems)).map((i) => i.id) : null;
    if (activeFilter && ids.length === 0) {
      setStatus("当前筛选条件下没有已写入 PDF 的批注可导出");
      return 0;
    }
    const path = (typeof savePathOpt === "string" && savePathOpt) ? savePathOpt : await ctx.saveDialog({ defaultPath: "批注列表.xlsx", filters: [{ name: "Excel 工作簿", extensions: ["xlsx"] }] });
    if (!path) return;
    try {
      const n = await invoke("pdf_annot_export_xlsx", { docId: docId0, savePath: path, ids });
      setStatus(`已导出 ${n} 条批注到 Excel (.xlsx)${activeFilter ? "（当前筛选结果）" : "（全部批注）"}`);
      return n;
    } catch (e) { setStatus("导出批注 Excel 失败: " + e); }
  }

  const reviewActions = {
    exportCsv: exportAnnotsCsv,
    exportXlsx: exportAnnotsXlsx,
    async commitSession() {
      if (!S.docId || !S.annots.length) { setStatus("当前没有待转存的会话批注"); return; }
      try {
        const res = await invoke("pdf_annots_commit_session", { docId: S.docId, annots: S.annots });
        if (res && res.base64) {
          S.annots = [];
          S.undoStack = [];
          S.redoStack = [];
          await applyResult(res, `已将 ${res.count} 条会话批注写入 PDF 文档批注`);
          redrawAll();
        }
      } catch (e) { setStatus("转存失败: " + e); }
    },
    async importXfdf() {
      if (!S.docId) { setStatus("请先打开 PDF"); return; }
      const path = await ctx.openDialog({ multiple: false, filters: [{ name: "XFDF 批注交换文件", extensions: ["xfdf", "xml"] }] });
      if (!path) return;
      try {
        const b64 = await invoke("read_file_base64", { path });
        const xml = decodeB64Text(b64);
        const res = await invoke("pdf_annots_import_xfdf", { docId: S.docId, xml });
        await applyResult(res, `已导入 ${res ? res.count : 0} 条批注`);
      } catch (e) { setStatus("导入 XFDF 失败: " + e); }
    },
    async exportXfdf() {
      if (!S.docId) return;
      const path = await ctx.saveDialog({ defaultPath: "annotations.xfdf", filters: [{ name: "XFDF", extensions: ["xfdf"] }] });
      if (!path) return;
      try {
        const res = await invoke("pdf_annots_export_xfdf", { docId: S.docId, path });
        setStatus(`已导出批注到 ${path.split(/[\\/]/).pop()}（${res ? res.count : 0} 条）`);
      } catch (e) { setStatus("导出 XFDF 失败: " + e); }
    },
    async exportSummary() {
      if (!S.docId) return;
      const path = await ctx.saveDialog({ defaultPath: "批注汇总报告.pdf", filters: [{ name: "PDF", extensions: ["pdf"] }] });
      if (!path) return;
      try {
        const res = await invoke("pdf_annots_export_summary", { docId: S.docId, path });
        setStatus(`已导出批注汇总报告（${res ? res.count : 0} 条）`);
      } catch (e) { setStatus("导出汇总失败: " + e); }
    },
    async flatten() {
      if (!S.docId) return;
      const c = await openConfirmModal({ title: "压平批注", message: "压平后批注将合并到页面内容中，不能再单独选中或编辑。确定继续吗？", buttons: [{ label: "压平", value: "yes", primary: true }, { label: "取消", value: null }] });
      if (c !== "yes") return;
      try {
        const res = await invoke("pdf_flatten_annots", { docId: S.docId });
        await applyResult(res, "批注已压平到页面内容");
      } catch (e) { setStatus("压平失败: " + e); }
    },
  };
  UI.annotReviewActions = reviewActions;

  function renderCommentsPanel() {
    const box = document.getElementById("comments-list");
    if (!box) return;
    box.innerHTML = "";
    const pdfItems = Array.isArray(S.pdfAnnots) ? S.pdfAnnots : [];
    const sess = Array.isArray(S.annots) ? S.annots : [];

    const bar = document.createElement("div");
    bar.className = "cm-toolbar";
    const barBtn = (label, title, fn) => {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "bm-tool-btn";
      b.textContent = label;
      b.title = title;
      b.onclick = (ev) => { ev.stopPropagation(); fn(); };
      bar.appendChild(b);
    };
    barBtn("转存会话批注", "把未保存的会话批注写入 PDF 标准批注", reviewActions.commitSession);
    barBtn("导入 XFDF", "从 XFDF 文件导入批注", reviewActions.importXfdf);
    barBtn("导出 XFDF", "导出文档批注为 XFDF", reviewActions.exportXfdf);
    barBtn("汇总 PDF", "导出批注审阅汇总报告 PDF", reviewActions.exportSummary);
    barBtn("压平", "将所有批注固化到页面内容（不可再单独编辑）", reviewActions.flatten);
    box.appendChild(bar);
    box.appendChild(ensureFilterBar());
    if (lastFilterDocId !== S.docId) {
      lastFilterDocId = S.docId;
      filterState.type = "all";
      filterState.state = "all";
      filterState.author = "all";
      filterState.q = "";
      filterBarEl.querySelector(".ar-f-type").value = "all";
      filterBarEl.querySelector(".ar-f-state").value = "all";
      filterBarEl.querySelector(".ar-f-author").value = "all";
      filterBarEl.querySelector(".ar-f-q").value = "";
    }
    syncTypeOptions(pdfItems);
    syncAuthorOptions(pdfItems);

    if (!pdfItems.length && !sess.length) {
      const staleNoMatch = box.querySelector(".ar-no-match");
      if (staleNoMatch) staleNoMatch.remove();
      const cnt = filterBarEl && filterBarEl.querySelector(".ar-f-count");
      if (cnt) cnt.textContent = "显示 0 / 0 条";
      const empty = document.createElement("div");
      empty.className = "pempty";
      empty.textContent = "暂无批注\n在「批注」选项卡中添加高亮、画笔或文字批注";
      empty.style.whiteSpace = "pre-line";
      box.appendChild(empty);
      return;
    }

    const roots = pdfItems.filter((a) => !a.inReplyTo);
    const repliesOf = (id) => pdfItems.filter((a) => a.inReplyTo === id);

    const addCardActions = (card, item) => {
      const acts = document.createElement("div");
      acts.className = "cactions";
      const mk = (label, fn) => {
        const b = document.createElement("button");
        b.type = "button";
        b.textContent = label;
        b.onclick = (e) => { e.stopPropagation(); fn(); };
        acts.appendChild(b);
      };
      mk("定位", () => {
        S._selectedAnnotId = item.id;
        redrawAll();
        if (ctx.scrollToPage) ctx.scrollToPage(item.page);
      });
      mk("回复", () => replyToAnnot(item.id));
      mk("编辑", async () => {
        const r = await openModal({ title: "编辑批注内容", fields: [{ key: "text", label: "内容", type: "textarea", value: item.contents || "" }] });
        if (!r || r.__extra || typeof r.text !== "string") return;
        await patchAnnot(item.id, { text: r.text }, "批注内容已更新");
      });
      mk("接受", () => patchAnnot(item.id, { state: "已接受" }, "已标记为已接受"));
      mk("解决", () => patchAnnot(item.id, { state: "已解决" }, "已标记为已解决"));
      mk("删除", async () => {
        const c = await openConfirmModal({ title: "删除批注", message: "删除该批注？（相关回复也会一并清理）", buttons: [{ label: "删除", value: "yes", primary: true }, { label: "取消", value: null }] });
        if (c === "yes") deleteAnnotById(item.id);
      });
      card.appendChild(acts);
    };

    const renderReply = (r) => {
      const d = document.createElement("div");
      d.className = "creply";
      const m = document.createElement("div");
      m.className = "creply-meta";
      m.textContent = r.title ? `${r.title} · 回复` : "回复";
      const t = document.createElement("div");
      t.textContent = r.contents || "";
      d.appendChild(m);
      d.appendChild(t);
      d.style.cursor = "pointer";
      d.title = "点击回复可修改";
      d.onclick = async (e) => {
        e.stopPropagation();
        const res = await openModal({ title: "修改回复", fields: [{ key: "text", label: "回复内容", type: "textarea", value: r.contents || "" }] });
        if (!res || res.__extra || typeof res.text !== "string") return;
        await patchAnnot(r.id, { text: res.text }, "回复已更新");
      };
      return d;
    };

    for (const item of roots) {
      const div = document.createElement("div");
      div.className = "citem" + (item.id === S._selectedAnnotId ? " selected-in-list" : "");
      div.dataset.annotId = item.id;
      div.dataset.ftype = item.subtype || "";
      div.dataset.fstate = item.state || "";
      const meta = document.createElement("div");
      meta.className = "cmeta";
      const dot = document.createElement("span");
      dot.className = "cm-dot";
      dot.style.background = `rgb(${item.color.map((v) => Math.round(v * 255)).join(",")})`;
      const mt = document.createElement("span");
      mt.textContent = `第 ${item.page} 页 · ${KIND_CN[item.subtype] || item.subtype}`;
      meta.appendChild(dot);
      meta.appendChild(mt);
      if (item.state) {
        const st = document.createElement("span");
        st.className = "cm-badge";
        st.textContent = item.state;
        meta.appendChild(st);
      }
      div.appendChild(meta);
      const txt = document.createElement("div");
      txt.className = "ctext";
      txt.textContent = item.contents || item.title || "（图形批注）";
      txt.title = "双击编辑批注文字";
      txt.ondblclick = async (e) => {
        e.stopPropagation();
        const r = await openModal({ title: "编辑批注内容", fields: [{ key: "text", label: "内容", type: "textarea", value: item.contents || "" }] });
        if (!r || r.__extra || typeof r.text !== "string") return;
        await patchAnnot(item.id, { text: r.text }, "批注内容已更新");
      };
      div.appendChild(txt);
      const reps = repliesOf(item.id);
      for (const r of reps) div.appendChild(renderReply(r));
      addCardActions(div, item);
      div.onclick = () => {
        S._selectedAnnotId = item.id;
        redrawAll();
        if (ctx.scrollToPage) ctx.scrollToPage(item.page);
      };
      box.appendChild(div);
    }

    for (const s of sess) {
      const div = document.createElement("div");
      div.className = "citem";
      div.dataset.ftype = s.kind || "";
      div.dataset.fstate = "";
      const meta = document.createElement("div");
      meta.className = "cmeta";
      meta.textContent = `第 ${s.page} 页 · ${KIND_CN[s.kind] || s.kind}`;
      const b = document.createElement("span");
      b.className = "cm-badge unsaved";
      b.textContent = "会话未保存";
      meta.appendChild(b);
      div.appendChild(meta);
      const t = document.createElement("div");
      t.className = "ctext";
      t.textContent = s.text || "（图形批注）";
      div.appendChild(t);
      div.onclick = () => { if (ctx.scrollToPage) ctx.scrollToPage(s.page); };
      box.appendChild(div);
    }
    applyFilterToCards();
  }

  UI._renderCommentsList = renderCommentsPanel;
  // Initial sync
  renderCommentsPanel();
  loadPdfAnnots();
}
