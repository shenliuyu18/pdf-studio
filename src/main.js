// PDF Studio frontend
// Rendering: pdf.js   |   Editing/IO: Rust core via Tauri `invoke`
// Annotations are kept in PDF user-space points so they survive zoom/re-render,
// and are "burned" into the PDF by the Rust core on save.

import * as pdfjsLib from "pdfjs-dist";
import workerUrl from "pdfjs-dist/build/pdf.worker.min.mjs?url";
import { invoke } from "@tauri-apps/api/core";
import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";

pdfjsLib.GlobalWorkerOptions.workerSrc = workerUrl;

const $ = (s) => document.querySelector(s);

const S = {
  docId: null,
  pdf: null,
  numPages: 0,
  viewScale: 1.0,
  pageObjs: [],
  annots: [], // {page, kind, color:[r,g,b], opacity, line_width, rect?, points?, text?, pos?, font_size?}
  undoStack: [],
  redoStack: [],
  tool: "none",
  color: [1, 0.85, 0.4],
  lineWidth: 2,
  opacity: 0.35,
  currentPage: 1,
  filePath: null,
  dirty: false,
  searchQuery: "",
  matches: [],
  searchIndex: 0,
  pdfiumReady: false,
  nativeRender: false,
};

let drag = null;
let inProgress = null;
let pendingText = null;

// ------------------------------------------------------------------ utils
function b64ToBytes(b64) {
  const bin = atob(b64);
  const len = bin.length;
  const bytes = new Uint8Array(len);
  for (let i = 0; i < len; i++) bytes[i] = bin.charCodeAt(i);
  return bytes;
}
function hexToRgb01(hex) {
  const n = parseInt(hex.slice(1), 16);
  return [((n >> 16) & 255) / 255, ((n >> 8) & 255) / 255, (n & 255) / 255];
}
function cssColor(c, alpha) {
  return `rgba(${Math.round(c[0] * 255)},${Math.round(c[1] * 255)},${Math.round(c[2] * 255)},${alpha})`;
}
function setStatus(t) {
  $("#status-text").textContent = t;
}
function markDirty(v) {
  S.dirty = v;
  document.title = "PDF Studio" + (v ? " •" : "");
}

// ------------------------------------------------------------------ modal
let modalResolve = null;
function openModal({ title, placeholder = "", value = "" }) {
  return new Promise((resolve) => {
    modalResolve = resolve;
    $(".modal-title").textContent = title;
    const ta = $("#text-input");
    ta.value = value;
    ta.placeholder = placeholder;
    $("#text-modal").classList.remove("hidden");
    ta.focus();
  });
}
$("#text-ok").onclick = () => {
  const v = $("#text-input").value;
  $("#text-modal").classList.add("hidden");
  const r = modalResolve;
  modalResolve = null;
  if (r) r(v);
};
$("#text-cancel").onclick = () => {
  $("#text-modal").classList.add("hidden");
  const r = modalResolve;
  modalResolve = null;
  if (r) r(null);
};

// ------------------------------------------------------------------ document open / render
async function openPath(path) {
  setStatus("正在打开…");
  try {
    const res = await invoke("open_document", { path });
    S.docId = res.doc_id;
    S.filePath = path;
    S.viewScale = 1.0;
    const info = res.info;
    try { S.pdfiumReady = await invoke("pdfium_ready"); } catch { S.pdfiumReady = false; }
    S.nativeRender = S.pdfiumReady;
    await loadDocument(res.base64, { reset: true });
    $("#doc-info").textContent = `${S.numPages} 页${info.title ? " · " + info.title : ""}${
      info.encrypted ? " · 已加密" : ""
    }`;
    markDirty(false);
    setStatus("已打开 " + path.split(/[\\/]/).pop() + (S.nativeRender ? "（PDFium 渲染）" : "（pdf.js 渲染）"));
  } catch (e) {
    setStatus("打开失败: " + e);
    console.error(e);
  }
}

async function openFile() {
  const path = await openDialog({
    multiple: false,
    filters: [{ name: "PDF", extensions: ["pdf"] }],
  });
  if (path) await openPath(path);
}

async function loadDocument(base64, { reset = false } = {}) {
  let pdf;
  try {
    pdf = await pdfjsLib.getDocument({ data: b64ToBytes(base64) }).promise;
  } catch (e) {
    if (e && e.name === "PasswordException") {
      const pw = await openModal({ title: "该 PDF 已加密，请输入打开密码", placeholder: "密码", value: "" });
      if (pw === null) throw e;
      pdf = await pdfjsLib.getDocument({ data: b64ToBytes(base64), password: pw }).promise;
    } else {
      throw e;
    }
  }
  S.pdf = pdf;
  S.numPages = pdf.numPages;
  const bsi = document.getElementById("bs-info");
  if (bsi) bsi.textContent = `${S.numPages} 页` + (S.filePath ? " · " + S.filePath.split(/[\\/]/).pop() : "");
  if (reset) {
    S.annots = [];
    S.undoStack = [];
    S.redoStack = [];
    S.searchQuery = "";
    S.matches = [];
    $("#search").value = "";
    $("#search-count").textContent = "";
  }
  await renderAll();
  await renderThumbs();
  updatePageLabel();
  updateUndoButtons();
}

async function renderPagePixels(o) {
  if (o.rendered) return;
  o.rendered = true;
  if (S.nativeRender && S.pdfiumReady && S.docId) {
    try {
      const b64 = await invoke("render_page_png", { docId: S.docId, pageIndex: o.pageNumber - 1, targetWidth: o.canvas.width, targetHeight: o.canvas.height });
      const img = new Image();
      await new Promise((res, rej) => { img.onload = res; img.onerror = rej; img.src = "data:image/png;base64," + b64; });
      o.ctx.drawImage(img, 0, 0, o.viewport.width, o.viewport.height);
      return;
    } catch (e) { /* fall through to pdf.js */ }
  }
  await o.page.render({ canvasContext: o.ctx, viewport: o.viewport }).promise;
}

async function renderPagesBatch(list) {
  const todo = list.filter((o) => o && !o.rendered);
  if (!todo.length) return;
  todo.forEach((o) => (o.rendered = true));
  if (S.nativeRender && S.pdfiumReady && S.docId) {
    try {
      const jobs = todo.map((o) => [o.pageNumber - 1, o.canvas.width, o.canvas.height]);
      const imgs = await invoke("render_pages_png", { docId: S.docId, jobs });
      await Promise.all(
        todo.map(async (o, i) => {
          const b64 = imgs[i];
          if (!b64) { await o.page.render({ canvasContext: o.ctx, viewport: o.viewport }).promise; return; }
          const img = new Image();
          await new Promise((res, rej) => { img.onload = res; img.onerror = rej; img.src = "data:image/png;base64," + b64; });
          o.ctx.drawImage(img, 0, 0, o.viewport.width, o.viewport.height);
        })
      );
      return;
    } catch (e) { /* fall through */ }
  }
  for (const o of todo) {
    await o.page.render({ canvasContext: o.ctx, viewport: o.viewport }).promise;
  }
}

function prewarmAround(cur) {
  if (!(S.numPages > 30)) return;
  const list = [];
  for (let p = Math.max(1, cur - 1); p <= Math.min(S.numPages, cur + 2); p++) {
    const o = S.pageObjs[p - 1];
    if (o && !o.rendered) list.push(o);
  }
  if (list.length) renderPagesBatch(list);
}

async function renderAll() {
  const viewer = $("#viewer");
  viewer.innerHTML = "";
  S.pageObjs = [];
  const dpr = window.devicePixelRatio || 1;
  const metas = [];

  // pass 1: build page skeleton
  for (let p = 1; p <= S.numPages; p++) {
    const page = await S.pdf.getPage(p);
    const viewport = page.getViewport({ scale: S.viewScale });
    const wrapper = document.createElement("div");
    wrapper.className = "page-wrapper";
    wrapper.dataset.page = p;
    const canvas = document.createElement("canvas");
    canvas.className = "page-canvas";
    canvas.width = Math.floor(viewport.width * dpr);
    canvas.height = Math.floor(viewport.height * dpr);
    canvas.style.width = viewport.width + "px";
    canvas.style.height = viewport.height + "px";
    const ctx = canvas.getContext("2d");
    ctx.scale(dpr, dpr);
    const annotCanvas = document.createElement("canvas");
    annotCanvas.className = "annot-canvas";
    annotCanvas.width = Math.floor(viewport.width * dpr);
    annotCanvas.height = Math.floor(viewport.height * dpr);
    annotCanvas.style.width = viewport.width + "px";
    annotCanvas.style.height = viewport.height + "px";
    wrapper.appendChild(canvas);
    wrapper.appendChild(annotCanvas);
    viewer.appendChild(wrapper);
    const obj = { pageNumber: p, wrapper, canvas, annotCanvas, viewport, page, dpr, ctx };
    S.pageObjs.push(obj);
    metas.push(obj);
  }

  // pass 2: render pixels (lazy for large docs; batch for small)
  const LAZY = S.numPages > 30;
  if (LAZY) {
    if (S._pageObs) { try { S._pageObs.disconnect(); } catch (e) {} }
    S._pageObs = new IntersectionObserver(
      (entries) => {
        const list = [];
        for (const en of entries) {
          if (en.isIntersecting) {
            const o = metas[Number(en.target.dataset._i)];
            if (o && !o.rendered) list.push(o);
            S._pageObs.unobserve(en.target);
          }
        }
        if (list.length) renderPagesBatch(list);
      },
      { root: $("#viewer-wrap"), rootMargin: "800px" }
    );
    metas.forEach((o, i) => { o.rendered = false; o.wrapper.dataset._i = String(i); S._pageObs.observe(o.wrapper); });
    renderPagesBatch(metas.slice(0, Math.min(3, metas.length)));
  } else if (S.nativeRender && S.pdfiumReady && S.docId) {
    try {
      const jobs = metas.map((o) => [o.pageNumber - 1, Math.floor(o.viewport.width * dpr), Math.floor(o.viewport.height * dpr)]);
      const imgs = await invoke("render_pages_png", { docId: S.docId, jobs });
      await Promise.all(
        metas.map(async (o, i) => {
          const b64 = imgs[i];
          if (!b64) { await o.page.render({ canvasContext: o.ctx, viewport: o.viewport }).promise; return; }
          const img = new Image();
          await new Promise((res, rej) => { img.onload = res; img.onerror = rej; img.src = "data:image/png;base64," + b64; });
          o.ctx.drawImage(img, 0, 0, o.viewport.width, o.viewport.height);
        })
      );
      metas.forEach((o) => (o.rendered = true));
    } catch (e) {
      for (const o of metas) { await o.page.render({ canvasContext: o.ctx, viewport: o.viewport }).promise; o.rendered = true; }
    }
  } else {
    for (const o of metas) { await o.page.render({ canvasContext: o.ctx, viewport: o.viewport }).promise; o.rendered = true; }
  }

  // pass 3: annotation layers
  for (const o of metas) {
    setupAnnotCanvas(o);
    redrawAnnots(o);
  }
  applyToolCursor();
  updatePageLabel();
  $("#viewer-wrap").scrollTop = 0;
}

async function renderThumbs() {
  const box = $("#thumbs");
  box.innerHTML = "";
  const targetW = 130;
  for (let p = 1; p <= S.numPages; p++) {
    const page = await S.pdf.getPage(p);
    const vp1 = page.getViewport({ scale: 1 });
    const scale = targetW / vp1.width;
    const viewport = page.getViewport({ scale });
    const canvas = document.createElement("canvas");
    canvas.width = Math.floor(viewport.width);
    canvas.height = Math.floor(viewport.height);
    const ctx = canvas.getContext("2d");
    if (S.nativeRender && S.pdfiumReady && S.docId) {
      try {
        const b64 = await invoke("render_thumb_png", { docId: S.docId, page: p - 1, w: Math.floor(viewport.width), h: Math.floor(viewport.height) });
        const img = new Image();
        await new Promise((res, rej) => { img.onload = res; img.onerror = rej; img.src = "data:image/png;base64," + b64; });
        ctx.drawImage(img, 0, 0, viewport.width, viewport.height);
      } catch (e) {
        await page.render({ canvasContext: ctx, viewport }).promise;
      }
    } else {
      await page.render({ canvasContext: ctx, viewport }).promise;
    }

    const div = document.createElement("div");
    div.className = "thumb";
    div.dataset.page = p;
    div.appendChild(canvas);
    const num = document.createElement("span");
    num.className = "tnum";
    num.textContent = p;
    div.appendChild(num);
    div.onclick = () => scrollToPage(p);
    box.appendChild(div);
  }
}

function scrollToPage(p) {
  const obj = S.pageObjs[p - 1];
  if (!obj) return;
  obj.wrapper.scrollIntoView({ block: "start", behavior: "smooth" });
  S.currentPage = p;
  updatePageLabel();
}

function updatePageLabel() {
  $("#page-label").textContent = S.numPages ? `${S.currentPage} / ${S.numPages}` : "-";
  document.querySelectorAll(".thumb").forEach((t) => {
    t.classList.toggle("active", Number(t.dataset.page) === S.currentPage);
  });
  document.querySelectorAll(".page-wrapper").forEach((w) => {
    w.classList.toggle("current", Number(w.dataset.page) === S.currentPage);
  });
}

// ------------------------------------------------------------------ annotation drawing
function drawAnnotation(ctx, viewport, a) {
  if (a.kind === "highlight" || a.kind === "rect") {
    if (!a.rect) return;
    const [x, y, w, h] = a.rect;
    const [vx1, vy1] = viewport.convertToViewportPoint(x, y + h); // top-left
    const [vx2, vy2] = viewport.convertToViewportPoint(x + w, y); // bottom-right
    const left = Math.min(vx1, vx2);
    const top = Math.min(vy1, vy2);
    const rw = Math.abs(vx2 - vx1);
    const rh = Math.abs(vy2 - vy1);
    if (a.kind === "highlight") {
      ctx.fillStyle = cssColor(a.color, Math.max(0.18, a.opacity));
      ctx.fillRect(left, top, rw, rh);
    } else {
      ctx.strokeStyle = cssColor(a.color, 1);
      ctx.lineWidth = a.line_width || 2;
      ctx.strokeRect(left, top, rw, rh);
    }
  } else if (a.kind === "ink") {
    if (!a.points || a.points.length < 2) return;
    ctx.strokeStyle = cssColor(a.color, a.opacity == null ? 1 : a.opacity);
    ctx.lineWidth = a.line_width || 2;
    ctx.lineJoin = "round";
    ctx.lineCap = "round";
    ctx.beginPath();
    a.points.forEach((pt, i) => {
      const [vx, vy] = viewport.convertToViewportPoint(pt[0], pt[1]);
      if (i === 0) ctx.moveTo(vx, vy);
      else ctx.lineTo(vx, vy);
    });
    ctx.stroke();
  } else if (a.kind === "line") {
    if (!a.line) return;
    const [x1, y1, x2, y2] = a.line;
    const [vx1, vy1] = viewport.convertToViewportPoint(x1, y1);
    const [vx2, vy2] = viewport.convertToViewportPoint(x2, y2);
    ctx.strokeStyle = cssColor(a.color, a.opacity == null ? 1 : a.opacity);
    ctx.lineWidth = a.line_width || 1.5;
    ctx.beginPath();
    ctx.moveTo(vx1, vy1);
    ctx.lineTo(vx2, vy2);
    ctx.stroke();
  } else if (a.kind === "text") {
    if (!a.text || !a.pos) return;
    const [vx, vy] = viewport.convertToViewportPoint(a.pos[0], a.pos[1]);
    const fs = (a.font_size || 12) * viewport.scale;
    ctx.fillStyle = cssColor(a.color, 1);
    ctx.font = `${fs}px "Segoe UI", sans-serif`;
    // baseline anchor: viewport y grows downward, baseline already at pos
    ctx.fillText(a.text, vx, vy);
  }
}

function drawSearchHighlights(obj, ctx) {
  if (!S.matches.length) return;
  for (const m of S.matches) {
    if (m.page !== obj.pageNumber) continue;
    const [x, y, w, h] = m.rect;
    const [vx1, vy1] = obj.viewport.convertToViewportPoint(x, y + h);
    const [vx2, vy2] = obj.viewport.convertToViewportPoint(x + w, y);
    ctx.fillStyle = "rgba(255, 210, 0, 0.45)";
    ctx.fillRect(
      Math.min(vx1, vx2),
      Math.min(vy1, vy2),
      Math.abs(vx2 - vx1),
      Math.abs(vy2 - vy1)
    );
  }
}

function redrawAnnots(obj) {
  const { annotCanvas, viewport, dpr } = obj;
  const ctx = annotCanvas.getContext("2d");
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, viewport.width, viewport.height);
  drawSearchHighlights(obj, ctx);
  for (const a of S.annots) {
    if (a.page === obj.pageNumber) drawAnnotation(ctx, viewport, a);
  }
  if (inProgress && inProgress.page === obj.pageNumber) {
    drawAnnotation(ctx, viewport, inProgress);
  }
}
function redrawAll() {
  for (const obj of S.pageObjs) redrawAnnots(obj);
}

// ------------------------------------------------------------------ annotation input
function localViewportPoint(e, obj) {
  const rect = obj.annotCanvas.getBoundingClientRect();
  const x = (e.clientX - rect.left) * (obj.viewport.width / rect.width);
  const y = (e.clientY - rect.top) * (obj.viewport.height / rect.height);
  return [x, y];
}

function setupAnnotCanvas(obj) {
  const c = obj.annotCanvas;
  c.addEventListener("pointerdown", (e) => onPointerDown(e, obj));
  c.addEventListener("pointermove", (e) => onPointerMove(e, obj));
  c.addEventListener("pointerup", (e) => onPointerUp(e, obj));
  c.addEventListener("pointercancel", (e) => onPointerUp(e, obj));
}

function onPointerDown(e, obj) {
  if (S.tool === "none") return;
  e.preventDefault();
  try {
    obj.annotCanvas.setPointerCapture(e.pointerId);
  } catch {}
  const [vx, vy] = localViewportPoint(e, obj);
  const [px, py] = obj.viewport.convertToPdfPoint(vx, vy);

  if (S.tool === "text") {
    pendingText = { obj, px, py };
    openModal({ title: "输入文字批注", placeholder: "在此输入…" }).then((t) => {
      if (t && t.trim()) {
        pushUndo();
        S.annots.push({
          page: obj.pageNumber,
          kind: "text",
          color: S.color,
          opacity: 1,
          line_width: S.lineWidth,
          text: t.trim(),
          pos: [px, py],
          font_size: 12,
        });
        redrawAnnots(obj);
        markDirty(true);
      }
    });
    return;
  }

  drag = { obj, start: [px, py] };
  if (S.tool === "ink") {
    inProgress = {
      page: obj.pageNumber,
      kind: "ink",
      color: S.color,
      opacity: S.opacity,
      line_width: S.lineWidth,
      points: [[px, py]],
    };
  } else if (S.tool === "measure") {
    inProgress = {
      page: obj.pageNumber,
      kind: "line",
      color: [0.85, 0.15, 0.15],
      opacity: 1,
      line_width: 1.5,
      line: [px, py, px, py],
    };
  } else {
    inProgress = {
      page: obj.pageNumber,
      kind: S.tool, // 'highlight' | 'rect'
      color: S.color,
      opacity: S.tool === "highlight" ? Math.max(0.25, S.opacity) : 1,
      line_width: S.lineWidth,
      rect: [px, py, 0, 0],
    };
  }
  redrawAnnots(obj);
}

function onPointerMove(e, obj) {
  if (!drag || drag.obj !== obj || !inProgress) return;
  const [vx, vy] = localViewportPoint(e, obj);
  const [px, py] = obj.viewport.convertToPdfPoint(vx, vy);
  if (inProgress.kind === "ink") {
    inProgress.points.push([px, py]);
  } else if (inProgress.kind === "line") {
    const [sx, sy] = drag.start;
    inProgress.line = [sx, sy, px, py];
  } else {
    const [sx, sy] = drag.start;
    inProgress.rect = [Math.min(sx, px), Math.min(sy, py), Math.abs(px - sx), Math.abs(py - sy)];
  }
  redrawAnnots(obj);
}

function onPointerUp(e, obj) {
  if (!drag || drag.obj !== obj) return;
  try {
    obj.annotCanvas.releasePointerCapture(e.pointerId);
  } catch {}
  if (inProgress) {
    let tiny = false;
    if (inProgress.kind === "ink") tiny = inProgress.points.length < 2;
    else if (inProgress.kind === "rect" || inProgress.kind === "highlight")
      tiny = inProgress.rect[2] < 1.5 || inProgress.rect[3] < 1.5;
    else if (inProgress.kind === "line") {
      const [x1, y1, x2, y2] = inProgress.line;
      tiny = Math.hypot(x2 - x1, y2 - y1) < 2;
    }
    if (!tiny) {
      pushUndo();
      const done = inProgress;
      S.annots.push(done);
      if (done.kind === "line") {
        const [x1, y1, x2, y2] = done.line;
        const len = Math.hypot(x2 - x1, y2 - y1);
        const mm = len * 0.352778;
        S.annots.push({
          page: done.page,
          kind: "text",
          color: [0.85, 0.15, 0.15],
          opacity: 1,
          line_width: 1,
          text: `${len.toFixed(1)} pt / ${mm.toFixed(1)} mm`,
          pos: [(x1 + x2) / 2, (y1 + y2) / 2],
          font_size: 10,
        });
      }
      markDirty(true);
    }
    inProgress = null;
  }
  drag = null;
  redrawAnnots(obj);
}

// undo / redo
function pushUndo() {
  S.undoStack.push(JSON.stringify(S.annots));
  S.redoStack = [];
  updateUndoButtons();
}
function undo() {
  if (!S.undoStack.length) return;
  S.redoStack.push(JSON.stringify(S.annots));
  S.annots = JSON.parse(S.undoStack.pop());
  redrawAll();
  updateUndoButtons();
  markDirty(true);
}
function redo() {
  if (!S.redoStack.length) return;
  S.undoStack.push(JSON.stringify(S.annots));
  S.annots = JSON.parse(S.redoStack.pop());
  redrawAll();
  updateUndoButtons();
  markDirty(true);
}
function updateUndoButtons() {
  $("#btn-undo").disabled = S.undoStack.length === 0;
  $("#btn-redo").disabled = S.redoStack.length === 0;
}

function applyToolCursor() {
  const active = S.tool !== "none";
  for (const obj of S.pageObjs) obj.wrapper.classList.toggle("annot-ready", active);
  document.querySelectorAll("#annotbar .tool").forEach((b) => {
    b.classList.toggle("active", b.dataset.tool === S.tool);
  });
}

// ------------------------------------------------------------------ structural page ops (Rust)
function remapAfterDelete(del) {
  const n = S.numPages; // before deletion
  S.annots = S.annots
    .filter((a) => a.page !== del)
    .map((a) => ({ ...a, page: a.page > del ? a.page - 1 : a.page }));
}
async function refreshBytes(base64) {
  const saved = S.annots;
  await loadDocument(base64, { reset: false });
  S.annots = saved;
  redrawAll();
  if (S.searchQuery) runSearch(S.searchQuery);
}

async function doRotate(delta) {
  if (!S.docId) return;
  try {
    const b64 = await invoke("rotate_pages", {
      docId: S.docId,
      pages: [S.currentPage],
      delta,
    });
    await refreshBytes(b64);
    setStatus("已旋转第 " + S.currentPage + " 页");
    markDirty(true);
  } catch (e) {
    setStatus("旋转失败: " + e);
  }
}

async function doDeletePage() {
  if (!S.docId) return;
  if (S.numPages <= 1) {
    setStatus("至少保留一页");
    return;
  }
  try {
    const b64 = await invoke("delete_pages", { docId: S.docId, pages: [S.currentPage] });
    remapAfterDelete(S.currentPage);
    S.currentPage = Math.min(S.currentPage, S.numPages - 1) || 1;
    await refreshBytes(b64);
    updatePageLabel();
    setStatus("已删除页面");
    markDirty(true);
  } catch (e) {
    setStatus("删除失败: " + e);
  }
}

async function doMove(dir) {
  if (!S.docId) return;
  const from = S.currentPage;
  const to = from + dir;
  if (to < 1 || to > S.numPages) return;
  const order = [];
  for (let i = 1; i <= S.numPages; i++) order.push(i);
  [order[from - 1], order[to - 1]] = [order[to - 1], order[from - 1]];
  try {
    const b64 = await invoke("reorder_pages", { docId: S.docId, order });
    // remap annotations through the permutation
    S.annots = S.annots.map((a) => {
      const newIdx = order.indexOf(a.page) + 1;
      return { ...a, page: newIdx };
    });
    S.currentPage = to;
    await refreshBytes(b64);
    updatePageLabel();
    setStatus("已移动页面");
    markDirty(true);
  } catch (e) {
    setStatus("移动失败: " + e);
  }
}

async function doMerge() {
  if (!S.docId) return;
  const path = await openDialog({
    multiple: false,
    filters: [{ name: "PDF", extensions: ["pdf"] }],
  });
  if (!path) return;
  try {
    const b64 = await invoke("merge_document", { docId: S.docId, otherPath: path });
    await refreshBytes(b64);
    setStatus("已合并: " + path.split(/[\\/]/).pop());
    markDirty(true);
  } catch (e) {
    setStatus("合并失败: " + e);
  }
}

function parsePageRange(str, n) {
  const out = new Set();
  for (const part of str.split(",")) {
    const s = part.trim();
    if (!s) continue;
    const m = s.match(/^(\d+)\s*-\s*(\d+)$/);
    if (m) {
      let a = parseInt(m[1], 10);
      let b = parseInt(m[2], 10);
      if (a > b) [a, b] = [b, a];
      for (let i = a; i <= b; i++) if (i >= 1 && i <= n) out.add(i);
    } else if (/^\d+$/.test(s)) {
      const v = parseInt(s, 10);
      if (v >= 1 && v <= n) out.add(v);
    }
  }
  return [...out].sort((a, b) => a - b);
}

async function doExtract() {
  if (!S.docId) return;
  const input = await openModal({
    title: `导出哪些页为新 PDF（共 ${S.numPages} 页，如 1-3,5）`,
    placeholder: "1-3,5",
    value: "",
  });
  if (input == null) return;
  const keep = parsePageRange(input, S.numPages);
  if (!keep.length) {
    setStatus("页码无效");
    return;
  }
  const path = await saveDialog({
    defaultPath: "extracted.pdf",
    filters: [{ name: "PDF", extensions: ["pdf"] }],
  });
  if (!path) return;
  try {
    await invoke("extract_pages_to", { docId: S.docId, keep, savePath: path });
    setStatus(`已导出 ${keep.length} 页 → ${path.split(/[\\/]/).pop()}`);
  } catch (e) {
    setStatus("导出失败: " + e);
  }
}

// ------------------------------------------------------------------ save (burn annotations)
async function doSave(saveAs) {
  if (!S.docId) {
    setStatus("请先打开 PDF");
    return;
  }
  let path = S.filePath;
  if (saveAs || !path) {
    path = await saveDialog({
      defaultPath: path || "document.pdf",
      filters: [{ name: "PDF", extensions: ["pdf"] }],
    });
    if (!path) return;
  }
  const flatten = $("#save-mode").value === "flatten";
  try {
    await invoke("save_document_ex", { docId: S.docId, opts: { path, annots: S.annots, flatten } });
    S.filePath = path;
    markDirty(false);
    setStatus(
      `已保存 → ${path.split(/[\\/]/).pop()}（${S.annots.length} 条批注 · ${flatten ? "烧录" : "标准注释"}）`
    );
  } catch (e) {
    setStatus("保存失败: " + e);
  }
}

// ------------------------------------------------------------ professional tools
async function afterOp(b64, msg) {
  await refreshBytes(b64);
  markDirty(true);
  if (msg) setStatus(msg);
}
function parseRanges(str) {
  return str
    .split(",")
    .map((s) => s.trim())
    .map((s) => {
      const m = s.match(/^(\d+)\s*-\s*(\d+)$/);
      if (m) return [parseInt(m[1], 10), parseInt(m[2], 10)];
      if (/^\d+$/.test(s)) {
        const n = parseInt(s, 10);
        return [n, n];
      }
      return null;
    })
    .filter(Boolean);
}
function needDoc() {
  if (!S.docId) {
    setStatus("请先打开 PDF");
    return false;
  }
  return true;
}

$("#btn-watermark").onclick = async () => {
  if (!needDoc()) return;
  const t = await openModal({ title: "水印文字", placeholder: "CONFIDENTIAL" });
  if (!t) return;
  try {
    const b64 = await invoke("watermark", { docId: S.docId, text: t, opacity: 0.15, fontSize: 48, gray: 0.5 });
    await afterOp(b64, "已添加水印");
  } catch (e) {
    setStatus("水印失败: " + e);
  }
};

$("#btn-crop").onclick = async () => {
  if (!needDoc()) return;
  const v = await openModal({ title: "裁剪当前页边距：上,下,左,右 (pt)", placeholder: "20,20,20,20" });
  if (!v) return;
  const p = v.split(",").map((x) => Number(x.trim()));
  if (p.length < 4 || p.some((x) => isNaN(x))) {
    setStatus("参数错误");
    return;
  }
  try {
    const b64 = await invoke("crop_pages", {
      docId: S.docId,
      pages: [S.currentPage],
      left: p[2],
      bottom: p[1],
      right: p[3],
      top: p[0],
    });
    await afterOp(b64, "已裁剪当前页");
  } catch (e) {
    setStatus("裁剪失败: " + e);
  }
};

$("#btn-optimize").onclick = async () => {
  if (!needDoc()) return;
  try {
    const b64 = await invoke("optimize", { docId: S.docId });
    await afterOp(b64, "已优化压缩");
  } catch (e) {
    setStatus("优化失败: " + e);
  }
};

$("#btn-insert").onclick = async () => {
  if (!needDoc()) return;
  const path = await openDialog({ multiple: false, filters: [{ name: "PDF", extensions: ["pdf"] }] });
  if (!path) return;
  const posStr = await openModal({
    title: `插入到第几页之前 (1-${S.numPages}，留空=末尾)`,
    placeholder: "",
    value: "",
  });
  if (posStr === null) return;
  let pos = S.numPages;
  if (posStr.trim() !== "") {
    const n = parseInt(posStr, 10);
    if (!isNaN(n)) pos = Math.max(0, Math.min(S.numPages, n - 1));
  }
  try {
    const b64 = await invoke("insert_document", { docId: S.docId, otherPath: path, position: pos });
    await afterOp(b64, "已插入页面");
  } catch (e) {
    setStatus("插入失败: " + e);
  }
};

$("#btn-split").onclick = async () => {
  if (!needDoc()) return;
  const v = await openModal({ title: "拆分范围（逗号分隔），如 1-2,3-5", placeholder: "1-2,3-5" });
  if (!v) return;
  const ranges = parseRanges(v);
  if (!ranges.length) {
    setStatus("范围无效");
    return;
  }
  const dir = await openDialog({ directory: true });
  if (!dir) return;
  try {
    const paths = await invoke("split_to", { docId: S.docId, ranges, dir, prefix: "part" });
    setStatus(`已拆分 ${paths.length} 个文件到 ${dir}`);
  } catch (e) {
    setStatus("拆分失败: " + e);
  }
};

$("#btn-redact").onclick = async () => {
  if (!needDoc()) return;
  const v = await openModal({
    title: `涂黑区域 x,y,w,h（PDF点，当前第 ${S.currentPage} 页），多行分隔`,
    placeholder: "50,500,200,40",
  });
  if (!v) return;
  const rects = v
    .split("\n")
    .map((l) => l.split(",").map((x) => Number(x.trim())))
    .filter((a) => a.length >= 4 && !a.some((x) => isNaN(x)))
    .map((a) => [a[0], a[1], a[2], a[3]]);
  if (!rects.length) {
    setStatus("参数错误");
    return;
  }
  try {
    const b64 = await invoke("redact_content", { docId: S.docId, page: S.currentPage, rects });
    await afterOp(b64, "已内容级脱敏（文字已删除+黑框遮盖）");
  } catch (e) {
    setStatus("涂黑失败: " + e);
  }
};

$("#btn-meta").onclick = async () => {
  if (!needDoc()) return;
  const v = await openModal({ title: "元数据：标题|作者|主题|关键词", placeholder: "标题|作者|主题|关键词" });
  if (!v) return;
  const parts = v.split("|");
  try {
    const b64 = await invoke("set_metadata_xmp", {
      docId: S.docId,
      title: (parts[0] || "").trim(),
      author: (parts[1] || "").trim(),
      subject: (parts[2] || "").trim(),
      keywords: (parts[3] || "").trim(),
    });
    await afterOp(b64, "已写入 XMP 元数据");
  } catch (e) {
    setStatus("元数据失败: " + e);
  }
};

$("#btn-outline").onclick = async () => {
  if (!needDoc()) return;
  const v = await openModal({ title: "书签：每行「标题@页码」", placeholder: "第一章@1\n第二章@2" });
  if (!v) return;
  const items = v
    .split("\n")
    .map((l) => l.split("@"))
    .filter((a) => a.length >= 2)
    .map((a) => [a[0].trim(), parseInt(a[1], 10)])
    .filter((a) => a[0] && !isNaN(a[1]));
  if (!items.length) {
    setStatus("格式无效");
    return;
  }
  try {
    const b64 = await invoke("add_outline", { docId: S.docId, items });
    await afterOp(b64, "已添加书签大纲");
  } catch (e) {
    setStatus("书签失败: " + e);
  }
};

$("#btn-form").onclick = async () => {
  if (!needDoc()) return;
  const v = await openModal({ title: "表单填充：字段=值，每行一个", placeholder: "name=Alice\ncity=Beijing" });
  if (!v) return;
  const values = {};
  v.split("\n").forEach((l) => {
    const i = l.indexOf("=");
    if (i > 0) values[l.slice(0, i).trim()] = l.slice(i + 1).trim();
  });
  if (!Object.keys(values).length) {
    setStatus("格式无效");
    return;
  }
  try {
    const b64 = await invoke("fill_form", { docId: S.docId, values });
    await afterOp(b64, "已填充表单字段");
  } catch (e) {
    setStatus("表单失败: " + e);
  }
};

$("#btn-encrypt-save").onclick = async () => {
  if (!needDoc()) return;
  const path = await saveDialog({
    defaultPath: "protected.pdf",
    filters: [{ name: "PDF", extensions: ["pdf"] }],
  });
  if (!path) return;
  const user = await openModal({ title: "设置打开密码（用户密码，留空=无密码打开）", placeholder: "打开密码" });
  if (user === null) return;
  const owner = await openModal({ title: "设置权限密码（所有者密码，可留空）", placeholder: "所有者密码" });
  try {
    await invoke("save_document_ex", {
      docId: S.docId,
      opts: {
        path,
        annots: S.annots,
        flatten: $("#save-mode").value === "flatten",
        encrypt: {
          owner_password: owner || "",
          user_password: user || "",
          allow_print: true,
          allow_modify: true,
          allow_copy: true,
          allow_annotate: true,
          allow_fill_forms: true,
          allow_assemble: true,
        },
      },
    });
    setStatus("已加密保存(AES-256) → " + path.split(/[\\/]/).pop());
  } catch (e) {
    setStatus("加密保存失败: " + e);
  }
};

$("#btn-ocr").onclick = async () => {
  if (!needDoc()) return;
  setStatus("OCR 识别中…");
  try {
    const page = await S.pdf.getPage(S.currentPage);
    const vp = page.getViewport({ scale: 2 });
    const c = document.createElement("canvas");
    c.width = Math.floor(vp.width);
    c.height = Math.floor(vp.height);
    await page.render({ canvasContext: c.getContext("2d"), viewport: vp }).promise;
    const b64 = c.toDataURL("image/png").split(",")[1];
    const out = await invoke("ocr_page", {
      docId: S.docId,
      page: S.currentPage,
      pngBase64: b64,
      imgW: c.width,
      imgH: c.height,
    });
    await afterOp(out, `已为第 ${S.currentPage} 页生成可搜索 OCR 文字层`);
  } catch (e) {
    setStatus("OCR 失败: " + e);
  }
};

$("#btn-stamp").onclick = async () => {
  if (!needDoc()) return;
  const path = await openDialog({
    multiple: false,
    filters: [{ name: "图片", extensions: ["png", "jpg", "jpeg"] }],
  });
  if (!path) return;
  try {
    const b64 = await invoke("read_file_base64", { path });
    const vp = await S.pdf.getPage(S.currentPage).getViewport({ scale: 1 });
    const w = Math.min(220, vp.width * 0.45);
    const h = w;
    const x = (vp.width - w) / 2;
    const y = (vp.height - h) / 2;
    const out = await invoke("add_image_stamp", {
      docId: S.docId,
      page: S.currentPage,
      imageBase64: b64,
      x,
      y,
      w,
      h,
    });
    await afterOp(out, "已添加图片印章");
  } catch (e) {
    setStatus("图片印章失败: " + e);
  }
};

$("#btn-pdfa").onclick = async () => {
  if (!needDoc()) return;
  try {
    const out = await invoke("prep_pdfa", { docId: S.docId, title: S.filePath ? S.filePath.split(/[\\/]/).pop() : "Document" });
    await afterOp(out, "已做 PDF/A 预处理（非认证，建议另存）");
  } catch (e) {
    setStatus("PDF/A 处理失败: " + e);
  }
};

$("#btn-sign").onclick = async () => {
  if (!needDoc()) return;
  const sigPath = await saveDialog({ defaultPath: "document.pdf.sig", filters: [{ name: "签名文件", extensions: ["sig"] }] });
  if (!sigPath) return;
  const signer = await openModal({ title: "签署人姓名", placeholder: "姓名", value: "" });
  if (signer === null) return;
  try {
    const info = await invoke("sign_document", { docId: S.docId, sigPath, signer: signer || "未署名" });
    setStatus(`已签署（${info.signer}）· SHA256 ${info.doc_sha256.slice(0, 12)}… → ${sigPath.split(/[\\/]/).pop()}`);
  } catch (e) {
    setStatus("签署失败: " + e);
  }
};

$("#btn-verify").onclick = async () => {
  if (!needDoc()) return;
  const sigPath = await openDialog({ multiple: false, filters: [{ name: "签名文件", extensions: ["sig"] }] });
  if (!sigPath) return;
  try {
    const info = await invoke("verify_document", { docId: S.docId, sigPath });
    setStatus(`[通过] 签署人：${info.signer} · SHA256 ${info.doc_sha256.slice(0, 12)}…`);
  } catch (e) {
    setStatus("[失败] 验签未通过: " + e);
  }
};

// ------------------------------------------------------------------ search
let searchTimer = null;
async function runSearch(q) {
  S.searchQuery = q;
  S.matches = [];
  if (!q || !S.pdf) {
    $("#search-count").textContent = "";
    redrawAll();
    return;
  }
  const Util = pdfjsLib.Util;
  try {
    for (let p = 1; p <= S.numPages; p++) {
      const page = await S.pdf.getPage(p);
      const tc = await page.getTextContent();
      const vp1 = page.getViewport({ scale: 1 });
      const ql = q.toLowerCase();
      for (const item of tc.items) {
        if (!item.str) continue;
        if (item.str.toLowerCase().indexOf(ql) < 0) continue;
        let rect;
        if (Util && item.transform) {
          const tx = Util.transform(vp1.transform, item.transform);
          const x = tx[4];
          const y = tx[5];
          const fh = Math.hypot(tx[2], tx[3]) || item.height || 10;
          const w = (item.width != null ? item.width : item.str.length * fh * 0.5) * vp1.scale;
          const [px1, py1] = vp1.convertToPdfPoint(x, y);
          const [px2, py2] = vp1.convertToPdfPoint(x + w, y + fh);
          rect = [Math.min(px1, px2), Math.min(py1, py2), Math.abs(px2 - px1), Math.abs(py2 - py1)];
        } else {
          continue;
        }
        S.matches.push({ page: p, rect });
      }
    }
  } catch (e) {
    console.error(e);
  }
  $("#search-count").textContent = S.matches.length ? `${S.matches.length} 处` : "无结果";
  redrawAll();
  if (S.matches.length) {
    S.searchIndex = 0;
    jumpToMatch(0);
  }
  if (S.pdfiumReady && S.docId) {
    try {
      const pages = await invoke("pdfium_find", { docId: S.docId, query: q });
      if (pages.length) {
        $("#search-count").textContent =
          (S.matches.length ? `${S.matches.length} 处` : "命中") + ` · PDFium页:${pages.join(",")}`;
        if (!S.matches.length) scrollToPage(pages[0]);
      }
    } catch (e) {}
  }
}
function jumpToMatch(i) {
  if (!S.matches.length) return;
  S.searchIndex = (i + S.matches.length) % S.matches.length;
  const m = S.matches[S.searchIndex];
  scrollToPage(m.page);
  $("#search-count").textContent = `${S.searchIndex + 1}/${S.matches.length} 处`;
}

// ------------------------------------------------------------------ zoom
async function setScale(newScale) {
  S.viewScale = Math.max(0.2, Math.min(6, newScale));
  $("#zoom-label").textContent = Math.round(S.viewScale * 100) + "%";
  const zslider = document.getElementById("zoom-slider");
  if (zslider) zslider.value = Math.round(S.viewScale * 100);
  if (S.pdf) {
    await renderAll();
    redrawAll();
  }
}
async function fitWidth() {
  if (!S.pdf) return;
  const page = await S.pdf.getPage(1);
  const vp = page.getViewport({ scale: 1 });
  const avail = $("#viewer-wrap").clientWidth - 48;
  setScale(avail / vp.width);
}

// ------------------------------------------------------------------ wiring
$("#btn-open").onclick = openFile;
$("#btn-save").onclick = () => doSave(false);
$("#btn-save-as").onclick = () => doSave(true);
$("#btn-zoom-in").onclick = () => setScale(S.viewScale * 1.15);
$("#btn-zoom-out").onclick = () => setScale(S.viewScale / 1.15);
$("#btn-fit").onclick = fitWidth;
$("#btn-prev").onclick = () => scrollToPage(Math.max(1, S.currentPage - 1));
$("#btn-next").onclick = () => scrollToPage(Math.min(S.numPages, S.currentPage + 1));
$("#btn-rot-ccw").onclick = () => doRotate(-90);
$("#btn-rot-cw").onclick = () => doRotate(90);
$("#btn-del-page").onclick = doDeletePage;
$("#btn-move-up").onclick = () => doMove(-1);
$("#btn-move-down").onclick = () => doMove(1);
$("#btn-merge").onclick = doMerge;
$("#btn-extract").onclick = doExtract;
$("#btn-undo").onclick = undo;
$("#btn-redo").onclick = redo;
$("#btn-clear-annots").onclick = () => {
  if (!S.annots.length) return;
  pushUndo();
  S.annots = [];
  redrawAll();
  markDirty(true);
};

document.querySelectorAll("#annotbar .tool").forEach((btn) => {
  btn.onclick = () => {
    S.tool = btn.dataset.tool;
    applyToolCursor();
  };
});
$("#annot-color").oninput = (e) => (S.color = hexToRgb01(e.target.value));
$("#annot-width").oninput = (e) => (S.lineWidth = Number(e.target.value));
$("#annot-opacity").oninput = (e) => (S.opacity = Number(e.target.value) / 100);

$("#search").oninput = (e) => {
  const q = e.target.value.trim();
  clearTimeout(searchTimer);
  searchTimer = setTimeout(() => runSearch(q), 300);
};
$("#search").onkeydown = (e) => {
  if (e.key === "Enter") {
    if (S.matches.length) jumpToMatch(S.searchIndex + (e.shiftKey ? -1 : 1));
  }
};

// track current page on scroll
$("#viewer-wrap").addEventListener("scroll", () => {
  const wrap = $("#viewer-wrap");
  const top = wrap.getBoundingClientRect().top + 30;
  let cur = S.currentPage;
  for (const obj of S.pageObjs) {
    const r = obj.wrapper.getBoundingClientRect();
    if (r.top <= top && r.bottom > top) {
      cur = obj.pageNumber;
      break;
    }
  }
  if (cur !== S.currentPage) {
    S.currentPage = cur;
    updatePageLabel();
    prewarmAround(cur);
  }
});

window.addEventListener("beforeunload", (e) => {
  if (S.dirty) {
    e.preventDefault();
    e.returnValue = "";
  }
});

updateUndoButtons();
setStatus("就绪 — 点击「打开」选择 PDF");

// Auto-open a file passed on the command line (e.g. `pdf-studio file.pdf`).
invoke("startup_file")
  .then((f) => {
    if (f) openPath(f);
  })
  .catch(() => {});

/* ============================================================
   Office-style ribbon / backstage / navigation panels / view modes
   ============================================================ */
async function exportText() {
  if (!S.docId) { setStatus("请先打开 PDF"); return; }
  const path = await saveDialog({ defaultPath: "document.txt", filters: [{ name: "文本", extensions: ["txt"] }] });
  if (!path) return;
  try {
    await invoke("export_text", { docId: S.docId, path });
    setStatus("已导出文本 → " + path.split(/[\\/]/).pop());
  } catch (e) {
    setStatus("导出文本失败: " + e);
  }
}

function refreshComments() {
  const box = document.getElementById("comments-list");
  if (!box) return;
  box.innerHTML = "";
  if (!S.annots.length) {
    box.innerHTML = '<div class="pempty">暂无批注<br>在「批注」选项卡中添加高亮、画笔或文字批注</div>';
    return;
  }
  const kindMap = { highlight: "高亮", rect: "矩形", ellipse: "椭圆", line: "直线", ink: "画笔", text: "文字" };
  S.annots.forEach((a) => {
    const div = document.createElement("div");
    div.className = "citem";
    const meta = document.createElement("div");
    meta.className = "cmeta";
    meta.textContent = `第 ${a.page} 页 · ${kindMap[a.kind] || a.kind}`;
    const txt = document.createElement("div");
    txt.className = "ctext";
    txt.textContent = a.text || "（图形批注）";
    div.appendChild(meta);
    div.appendChild(txt);
    div.onclick = () => scrollToPage(a.page);
    box.appendChild(div);
  });
}

function refreshBookmarks() {
  const box = document.getElementById("bookmarks-list");
  if (!box) return;
  box.innerHTML = '<div class="pempty">书签（大纲）<br>在「编辑 → 书签」按「标题@页码」批量添加</div>';
}

(function officeUI() {
  const q = (s) => document.querySelector(s);

  const rtabInd = () => {
    const bar = document.getElementById("ribbon-tabs");
    const ind = document.getElementById("rtab-indicator");
    const act = document.querySelector(".rtab.active");
    if (!bar || !ind) return;
    if (!act) { ind.style.width = "0px"; return; }
    const br = bar.getBoundingClientRect();
    const r = act.getBoundingClientRect();
    ind.style.left = (r.left - br.left) + "px";
    ind.style.width = r.width + "px";
  };
  const activateTab = (name) => {
    document.querySelectorAll(".rtab").forEach((t) => t.classList.toggle("active", t.dataset.tab === name));
    document.querySelectorAll(".rpanel").forEach((p) => p.classList.toggle("active", p.dataset.panel === name));
    requestAnimationFrame(rtabInd);
  };
  const bs = document.getElementById("backstage");
  const openBackstage = () => bs.classList.add("open");
  const closeBackstage = () => bs.classList.remove("open");

  document.querySelectorAll(".rtab").forEach((t) => {
    t.onclick = () => {
      if (t.dataset.tab === "file") openBackstage();
      else { closeBackstage(); activateTab(t.dataset.tab); }
    };
  });
  activateTab("home");
  requestAnimationFrame(rtabInd);
  window.addEventListener("resize", () => requestAnimationFrame(rtabInd));

  const tabsBar = document.getElementById("ribbon-tabs");
  let ribbonCollapsed = false;
  document.getElementById("ribbon-toggle").onclick = () => {
    const body = document.getElementById("ribbon-body");
    if (!body) return;
    body.style.overflow = "hidden";
    if (!ribbonCollapsed) {
      body.style.maxHeight = body.scrollHeight + "px";
      requestAnimationFrame(() => { body.style.maxHeight = "0px"; body.style.opacity = "0"; });
      ribbonCollapsed = true;
    } else {
      body.style.maxHeight = body.scrollHeight + "px";
      body.style.opacity = "1";
      ribbonCollapsed = false;
      setTimeout(() => { if (!ribbonCollapsed) body.style.maxHeight = ""; }, 220);
    }
  };

  document.getElementById("fb-close").onclick = closeBackstage;
  document.getElementById("fb-open").onclick = () => { closeBackstage(); openFile(); };
  document.getElementById("fb-save").onclick = () => { closeBackstage(); doSave(false); };
  document.getElementById("fb-saveas").onclick = () => { closeBackstage(); doSave(true); };
  document.getElementById("fb-encrypt").onclick = () => { closeBackstage(); document.getElementById("btn-encrypt-save").click(); };
  document.getElementById("fb-export-text").onclick = () => { closeBackstage(); exportText(); };

  const switchPanel = (name) => {
    document.querySelectorAll(".pnav").forEach((x) => x.classList.toggle("active", x.dataset.panel === name));
    const map = { thumbs: "thumbs", bookmarks: "bookmarks-list", comments: "comments-list" };
    Object.entries(map).forEach(([k, id]) => {
      const el = document.getElementById(id);
      if (el) el.style.display = k === name ? "" : "none";
    });
    const shown = document.getElementById(map[name]);
    if (shown) { shown.style.animation = "none"; void shown.offsetWidth; shown.style.animation = ""; }
    if (name === "comments") refreshComments();
    if (name === "bookmarks") refreshBookmarks();
  };
  document.querySelectorAll(".pnav").forEach((b) => { b.onclick = () => switchPanel(b.dataset.panel); });
  document.getElementById("btn-panel-thumbs").onclick = () => switchPanel("thumbs");
  document.getElementById("btn-panel-bookmarks").onclick = () => switchPanel("bookmarks");
  document.getElementById("btn-panel-comments").onclick = () => switchPanel("comments");

  const fitPage = () => {
    if (!S.pdf) return;
    S.pdf.getPage(1).then((p) => {
      const vp = p.getViewport({ scale: 1 });
      const availW = q("#viewer-wrap").clientWidth - 48;
      const availH = q("#viewer-wrap").clientHeight - 48;
      setScale(Math.min(availW / vp.width, availH / vp.height));
    });
  };
  const setMode = (mode) => {
    S.viewMode = mode;
    q("#viewer").classList.toggle("single", mode === "single");
    if (mode === "single") scrollToPage(S.currentPage);
    updatePageLabel();
  };
  document.getElementById("btn-view-single").onclick = () => setMode("single");
  document.getElementById("btn-view-continuous").onclick = () => setMode("continuous");
  document.getElementById("btn-view-fitpage").onclick = fitPage;
  document.getElementById("btn-view-single-home").onclick = () => setMode("single");
  document.getElementById("btn-view-fitpage-home").onclick = fitPage;

  const zslider = document.getElementById("zoom-slider");
  zslider.addEventListener("input", () => setScale(Number(zslider.value) / 100));
  document.getElementById("zoom-inc").onclick = () => setScale(S.viewScale * 1.15);
  document.getElementById("zoom-dec").onclick = () => setScale(S.viewScale / 1.15);

  document.getElementById("btn-insert-blank").onclick = async () => {
    if (!needDoc()) return;
    const v = await openModal({ title: `在第几页后插入空白页（1-${S.numPages}，留空=当前页）`, placeholder: "", value: "" });
    if (v === null) return;
    let pos = S.currentPage;
    if (v.trim() !== "") { const n = parseInt(v, 10); if (!isNaN(n)) pos = Math.max(1, Math.min(S.numPages, n)); }
    try {
      const vp = await S.pdf.getPage(S.currentPage).getViewport({ scale: 1 });
      const b64 = await invoke("insert_blank_page", { docId: S.docId, position: pos, width: vp.width, height: vp.height });
      await afterOp(b64, "已插入空白页");
    } catch (e) {
      setStatus("插入空白页失败: " + e);
    }
  };

  document.getElementById("btn-export-text").onclick = () => exportText();
})();

/* ---- print / attachment / compare ---- */
async function printDocument() {
  if (!S.pdf) { setStatus("请先打开 PDF"); return; }
  setStatus("正在准备打印…");
  const root = document.createElement("div");
  root.id = "print-root";
  for (let p = 1; p <= S.numPages; p++) {
    const page = await S.pdf.getPage(p);
    const vp = page.getViewport({ scale: 2 });
    const c = document.createElement("canvas");
    c.width = Math.floor(vp.width);
    c.height = Math.floor(vp.height);
    await page.render({ canvasContext: c.getContext("2d"), viewport: vp }).promise;
    const img = document.createElement("img");
    img.src = c.toDataURL("image/png");
    root.appendChild(img);
  }
  document.body.appendChild(root);
  document.body.classList.add("printing");
  setStatus("已生成打印预览");
  setTimeout(() => {
    try { window.print(); } catch (e) { setStatus("当前环境不支持打印对话框: " + e); }
    setTimeout(() => {
      document.body.classList.remove("printing");
      root.remove();
      setStatus("打印结束");
    }, 500);
  }, 200);
}

async function attachFile() {
  if (!S.docId) { setStatus("请先打开 PDF"); return; }
  const path = await openDialog({ multiple: false });
  if (!path) return;
  try {
    const b64 = await invoke("read_file_base64", { path });
    const name = path.split(/[\\/]/).pop();
    const out = await invoke("add_attachment", { docId: S.docId, name, dataBase64: b64 });
    await afterOp(out, "已添加附件: " + name);
  } catch (e) {
    setStatus("添加附件失败: " + e);
  }
}

async function compareDocs() {
  if (!S.docId) { setStatus("请先打开 PDF"); return; }
  const path = await openDialog({ multiple: false, filters: [{ name: "PDF", extensions: ["pdf"] }] });
  if (!path) return;
  setStatus("正在比对…");
  try {
    const r = await invoke("compare_documents", { docId: S.docId, otherPath: path });
    const lines = [];
    lines.push(`比对结果：A=${r.pages_a}页，B=${r.pages_b}页，${r.identical ? "内容一致" : "存在差异"}`);
    for (const d of r.diffs) {
      if (d.added.length || d.removed.length) {
        lines.push(`第 ${d.page} 页 · 相似度 ${(d.similarity * 100).toFixed(0)}% · 新增 ${d.added.length} 行 / 删除 ${d.removed.length} 行`);
        d.removed.slice(0, 6).forEach((x) => lines.push("  - " + x));
        d.added.slice(0, 6).forEach((x) => lines.push("  + " + x));
      }
    }
    if (lines.length === 1) lines.push("（各页文本均一致）");
    setStatus("比对完成");
    openModal({ title: "文档对比结果（可全选复制）", value: lines.join("\n") });
  } catch (e) {
    setStatus("对比失败: " + e);
  }
}

document.getElementById("btn-print").onclick = printDocument;
document.getElementById("fb-print").onclick = () => { document.getElementById("backstage").classList.remove("open"); printDocument(); };
document.getElementById("btn-attachment").onclick = attachFile;
document.getElementById("btn-compare").onclick = compareDocs;

/* ---- form field designer ---- */
async function addField(kind) {
  if (!needDoc()) return;
  const def = kind === "checkbox" ? "72,640,16,16" : "72,700,200,24";
  const name = await openModal({ title: `新增${kind === "checkbox" ? "复选框" : "文本域"}：字段名`, placeholder: "field_name", value: "" });
  if (name === null) return;
  if (!name.trim()) { setStatus("字段名不能为空"); return; }
  const rectStr = await openModal({ title: "位置 x,y,w,h（PDF 点）", placeholder: def, value: def });
  if (rectStr === null) return;
  const p = rectStr.split(",").map((x) => Number(x.trim()));
  if (p.length < 4 || p.some((v) => isNaN(v))) { setStatus("坐标格式错误"); return; }
  const value = kind === "checkbox" ? "1" : "";
  try {
    const out = await invoke("add_form_field", {
      docId: S.docId, page: S.currentPage, name: name.trim(), kind,
      x: p[0], y: p[1], w: p[2], h: p[3], value,
    });
    await afterOp(out, `已添加${kind === "checkbox" ? "复选框" : "文本域"}：${name}`);
  } catch (e) {
    setStatus("新增字段失败: " + e);
  }
}
document.getElementById("btn-field-text").onclick = () => addField("text");
document.getElementById("btn-field-check").onclick = () => addField("checkbox");

/* ---- layer & batch ---- */
document.getElementById("btn-add-layer").onclick = async () => {
  if (!needDoc()) return;
  const v = await openModal({ title: "新建图层：名称|文字(可选)|灰度0-1", placeholder: "水印层|CONFIDENTIAL|0.4", value: "" });
  if (v === null) return;
  const parts = v.split("|");
  const name = (parts[0] || "").trim();
  const text = (parts[1] || "").trim();
  const gray = parseFloat(parts[2]);
  if (!name) { setStatus("图层名不能为空"); return; }
  try {
    let out;
    if (text) {
      out = await invoke("add_layer_text", {
        docId: S.docId, page: S.currentPage, text, name,
        fontSize: 48, gray: isNaN(gray) ? 0.4 : gray,
      });
    } else {
      out = await invoke("add_layer", { docId: S.docId, name, visible: true });
    }
    await afterOp(out, "已新建图层: " + name);
  } catch (e) {
    setStatus("新建图层失败: " + e);
  }
};

document.getElementById("btn-batch").onclick = async () => {
  const files = await openDialog({ multiple: true, filters: [{ name: "PDF", extensions: ["pdf"] }] });
  if (!files) return;
  const arr = Array.isArray(files) ? files : [files];
  if (!arr.length) return;
  const op = await openModal({ title: "批量操作：optimize / watermark / rotate90 / rotate180", placeholder: "optimize", value: "optimize" });
  if (op === null) return;
  let text = "";
  if (op.trim() === "watermark") {
    const t = await openModal({ title: "水印文字", value: "CONFIDENTIAL" });
    if (t === null) return;
    text = t;
  }
  const dir = await openDialog({ directory: true });
  if (!dir) return;
  setStatus("批量处理中…");
  try {
    const outs = await invoke("batch_process", { files: arr, op: op.trim(), outDir: dir, text, delta: 90 });
    setStatus(`批量完成：${outs.length} 个文件 → ${dir}`);
  } catch (e) {
    setStatus("批量处理失败: " + e);
  }
};

/* ---- header/footer & portfolio ---- */
document.getElementById("btn-headerfooter").onclick = async () => {
  if (!needDoc()) return;
  const v = await openModal({ title: "页眉|页脚|页码(0/1)", placeholder: "公司机密|第 X 页|1", value: "" });
  if (v === null) return;
  const parts = v.split("|");
  try {
    const out = await invoke("add_header_footer", {
      docId: S.docId,
      header: (parts[0] || "").trim(),
      footer: (parts[1] || "").trim(),
      pageNumbers: (parts[2] || "").trim() === "1",
    });
    await afterOp(out, "已添加页眉页脚");
  } catch (e) {
    setStatus("页眉页脚失败: " + e);
  }
};

document.getElementById("btn-portfolio").onclick = async () => {
  if (!needDoc()) return;
  try {
    const out = await invoke("enable_portfolio", { docId: S.docId, title: S.filePath ? S.filePath.split(/[\\/]/).pop() : "" });
    await afterOp(out, "已设为 PDF 包（建议再添加附件）");
  } catch (e) {
    setStatus("PDF 包失败: " + e);
  }
};

/* ---- content editing / pdfa check / visible sign ---- */
function parse4(s) { return String(s).split(",").map((x) => Number(x.trim())); }

document.getElementById("btn-edit-text").onclick = async () => {
  if (!needDoc()) return;
  const v = await openModal({ title: "编辑文字：x,y,w,h|新文字|字号|灰度", value: "72,700,200,24|新文字|12|0" });
  if (v === null) return;
  const [rect, text, size, gray] = v.split("|");
  const p = parse4(rect || "");
  if (p.length < 4 || p.some(isNaN) || !text) { setStatus("格式：x,y,w,h|文字"); return; }
  try {
    const out = await invoke("edit_text", { docId: S.docId, page: S.currentPage, x: p[0], y: p[1], w: p[2], h: p[3], text: text.trim(), fontSize: parseFloat(size) || 12, gray: isNaN(parseFloat(gray)) ? 0 : parseFloat(gray) });
    await afterOp(out, "已编辑文字");
  } catch (e) { setStatus("编辑文字失败: " + e); }
};

document.getElementById("btn-add-text").onclick = async () => {
  if (!needDoc()) return;
  const v = await openModal({ title: "插入文字：x,y|文字|字号|灰度", value: "72,600|新文字|12|0" });
  if (v === null) return;
  const [pos, text, size, gray] = v.split("|");
  const p = parse4(pos || "");
  if (p.length < 2 || p.some(isNaN) || !text) { setStatus("格式：x,y|文字"); return; }
  try {
    const out = await invoke("add_text_content", { docId: S.docId, page: S.currentPage, x: p[0], y: p[1], text: text.trim(), fontSize: parseFloat(size) || 12, gray: isNaN(parseFloat(gray)) ? 0 : parseFloat(gray) });
    await afterOp(out, "已插入文字");
  } catch (e) { setStatus("插入文字失败: " + e); }
};

document.getElementById("btn-whiteout").onclick = async () => {
  if (!needDoc()) return;
  const v = await openModal({ title: "白块遮盖：x,y,w,h|灰度", value: "72,700,200,24|1" });
  if (v === null) return;
  const [rect, gray] = v.split("|");
  const p = parse4(rect || "");
  if (p.length < 4 || p.some(isNaN)) { setStatus("格式：x,y,w,h"); return; }
  try {
    const out = await invoke("whiteout", { docId: S.docId, page: S.currentPage, x: p[0], y: p[1], w: p[2], h: p[3], gray: isNaN(parseFloat(gray)) ? 1 : parseFloat(gray) });
    await afterOp(out, "已添加白块");
  } catch (e) { setStatus("白块失败: " + e); }
};

document.getElementById("btn-pdfa-check").onclick = async () => {
  if (!needDoc()) return;
  try {
    const r = await invoke("pdfa_check", { docId: S.docId });
    const lines = [
      `XMP:${r.has_xmp ? "有" : "无"}  OutputIntent:${r.has_output_intent ? "有" : "无"}  加密:${r.encrypted ? "是" : "否"}  pdfaid:${r.pdfa_part || "-"}`,
      `结论：${r.ok ? "基本符合 PDF/A 结构" : "存在不符合项"}`,
    ];
    if (r.issues.length) { lines.push("问题："); r.issues.forEach((x) => lines.push(" - " + x)); }
    openModal({ title: "PDF/A 合规自检", value: lines.join("\n") });
    setStatus("PDF/A 自检完成");
  } catch (e) { setStatus("自检失败: " + e); }
};

document.getElementById("btn-visiblesign").onclick = async () => {
  if (!needDoc()) return;
  const name = await openModal({ title: "可见签名：输入签名文字", value: "" });
  if (name === null || !name.trim()) return;
  try {
    const vp = await S.pdf.getPage(S.currentPage).getViewport({ scale: 1 });
    const out = await invoke("add_text_content", { docId: S.docId, page: S.currentPage, x: vp.width * 0.55, y: 80, text: name.trim(), fontSize: 18, gray: 0.1 });
    await afterOp(out, "已添加可见签名: " + name);
  } catch (e) { setStatus("签名失败: " + e); }
};

/* ---- theme / keyboard shortcuts / context menu ---- */
(function themeShortcutsCtx() {
  const body = document.body;
  if (localStorage.getItem("pdfstudio-theme") === "dark") body.classList.add("dark");
  document.getElementById("btn-theme").onclick = () => {
    body.classList.toggle("dark");
    localStorage.setItem("pdfstudio-theme", body.classList.contains("dark") ? "dark" : "light");
  };

  window.addEventListener("keydown", (e) => {
    if (S.ribbonNav) return;
    const meta = e.ctrlKey || e.metaKey;
    if (meta && e.key.toLowerCase() === "o") { e.preventDefault(); openFile(); }
    else if (meta && e.key.toLowerCase() === "s") { e.preventDefault(); doSave(e.shiftKey); }
    else if (meta && e.key.toLowerCase() === "p") { e.preventDefault(); printDocument(); }
    else if (meta && e.key.toLowerCase() === "f") { e.preventDefault(); document.getElementById("search").focus(); }
    else if (e.key === "+" || e.key === "=") { setScale(S.viewScale * 1.15); }
    else if (e.key === "-") { setScale(S.viewScale / 1.15); }
    else if (e.key === "ArrowRight" || e.key === "PageDown") { if (S.pdf) scrollToPage(Math.min(S.numPages, S.currentPage + 1)); }
    else if (e.key === "ArrowLeft" || e.key === "PageUp") { if (S.pdf) scrollToPage(Math.max(1, S.currentPage - 1)); }
  });

  const menu = document.getElementById("ctxmenu");
  const hideMenu = () => menu.classList.remove("open");
  document.addEventListener("click", hideMenu);
  const mkItem = (label, fn) => {
    const b = document.createElement("button");
    b.textContent = label;
    b.onclick = (ev) => { ev.stopPropagation(); hideMenu(); fn(); };
    return b;
  };
  document.getElementById("viewer-wrap").addEventListener("contextmenu", (e) => {
    if (!S.pdf) return;
    e.preventDefault();
    menu.innerHTML = "";
    menu.appendChild(mkItem("向右旋转 90°", () => doRotate(90)));
    menu.appendChild(mkItem("向左旋转 90°", () => doRotate(-90)));
    const s1 = document.createElement("div"); s1.className = "sep"; menu.appendChild(s1);
    menu.appendChild(mkItem("删除本页", () => doDeletePage()));
    menu.appendChild(mkItem("提取本页为新文件", () => doExtract()));
    const s2 = document.createElement("div"); s2.className = "sep"; menu.appendChild(s2);
    menu.appendChild(mkItem("另存为…", () => doSave(true)));
    menu.appendChild(mkItem("打印…", () => printDocument()));
    menu.style.left = e.clientX + "px";
    menu.style.top = e.clientY + "px";
    menu.classList.add("open");
  });
})();

/* ---- true text content editing ---- */
async function enterTextEdit() {
  if (!needDoc()) return;
  document.querySelectorAll(".textedit-layer").forEach((e) => e.remove());
  const obj = S.pageObjs[S.currentPage - 1];
  if (!obj) { setStatus("请等待当前页渲染完成"); return; }
  let runs = [];
  try {
    runs = await invoke("analyze_text_runs", { docId: S.docId, page: S.currentPage });
  } catch (e) {
    setStatus("分析文本失败: " + e);
    return;
  }
  if (!runs.length) { setStatus("本页未检测到可编辑文本"); return; }
  const vp = obj.viewport;
  const scale = vp.scale;
  const layer = document.createElement("div");
  layer.className = "textedit-layer";
  runs.forEach((r) => {
    const [vx, vy] = vp.convertToViewportPoint(r.x, r.y);
    const w = Math.max(16, (r.text ? r.text.length : 2) * (r.size || 10) * 0.55 * scale);
    const h = Math.max(10, (r.size || 10) * 1.3 * scale);
    const d = document.createElement("div");
    d.className = "textedit-hit";
    d.title = r.text || "(空)";
    d.style.left = vx + "px";
    d.style.top = vy - h + "px";
    d.style.width = w + "px";
    d.style.height = h + "px";
    d.onclick = async (ev) => {
      ev.stopPropagation();
      const nv = await openModal({ title: `编辑文本（原：“${r.text}”）`, value: r.text });
      if (nv === null) return;
      try {
        const b64 = await invoke("edit_text_run_reflow", { docId: S.docId, page: S.currentPage, runIndex: r.index, newText: nv, reflow: true });
        await refreshBytes(b64);
        markDirty(true);
        setStatus("已原地替换文本（尝试同段落重排）");
        setTimeout(() => enterTextEdit(), 350);
      } catch (e) {
        setStatus("替换失败: " + e);
      }
    };
    layer.appendChild(d);
  });
  obj.wrapper.appendChild(layer);
  setStatus(`文本编辑模式：点击虚线框改写原文（共 ${runs.length} 段；仅替换文字、不做重排）`);
}
document.getElementById("btn-textedit").onclick = enterTextEdit;

/* ---- true image editing (replace / move) ---- */
async function enterImageEdit() {
  if (!needDoc()) return;
  document.querySelectorAll(".textedit-layer").forEach((e) => e.remove());
  const obj = S.pageObjs[S.currentPage - 1];
  if (!obj) { setStatus("请等待当前页渲染完成"); return; }
  let imgs = [];
  try {
    imgs = await invoke("analyze_images", { docId: S.docId, page: S.currentPage });
  } catch (e) { setStatus("分析图片失败: " + e); return; }
  if (!imgs.length) { setStatus("本页未检测到图片对象"); return; }
  const vp = obj.viewport;
  const scale = vp.scale;
  const layer = document.createElement("div");
  layer.className = "textedit-layer";
  imgs.forEach((im) => {
    const [vx, vy] = vp.convertToViewportPoint(im.x, im.y + im.h);
    const w = Math.max(12, im.w * scale);
    const h = Math.max(12, im.h * scale);
    const d = document.createElement("div");
    d.className = "textedit-hit";
    d.style.borderColor = "#2b8a3e";
    d.style.background = "rgba(80,200,120,.12)";
    d.title = "图片 " + im.name;
    d.style.left = vx + "px";
    d.style.top = vy + "px";
    d.style.width = w + "px";
    d.style.height = h + "px";
    d.onclick = async (ev) => {
      ev.stopPropagation();
      const path = await openDialog({ multiple: false, filters: [{ name: "图片", extensions: ["png", "jpg", "jpeg"] }] });
      try {
        if (path) {
          const b64 = await invoke("read_file_base64", { path });
          const out = await invoke("replace_image", { docId: S.docId, page: S.currentPage, index: im.index, imageBase64: b64 });
          await refreshBytes(out);
          markDirty(true);
          setStatus("已替换图片: " + im.name);
        } else {
          const mv = await openModal({ title: `移动图片 ${im.name}：输入 dx,dy`, value: "10,10" });
          if (mv === null) return;
          const p = mv.split(",").map((x) => Number(x.trim()));
          if (p.length < 2 || p.some(isNaN)) { setStatus("格式 dx,dy"); return; }
          const out = await invoke("move_image", { docId: S.docId, page: S.currentPage, index: im.index, dx: p[0], dy: p[1] });
          await refreshBytes(out);
          markDirty(true);
          setStatus("已移动图片");
        }
        setTimeout(() => enterImageEdit(), 350);
      } catch (e) { setStatus("图片编辑失败: " + e); }
    };
    layer.appendChild(d);
  });
  obj.wrapper.appendChild(layer);
  setStatus(`图片编辑模式：点击绿框可替换（选图）或移动（取消后输入 dx,dy），共 ${imgs.length} 个`);
}
document.getElementById("btn-imageedit").onclick = enterImageEdit;

/* ---- shape / vector / table editing ---- */
async function enterShapeEdit() {
  if (!needDoc()) return;
  document.querySelectorAll(".textedit-layer").forEach((e) => e.remove());
  const obj = S.pageObjs[S.currentPage - 1];
  if (!obj) { setStatus("请等待当前页渲染完成"); return; }
  let shapes = [];
  try {
    shapes = await invoke("analyze_shapes", { docId: S.docId, page: S.currentPage });
  } catch (e) { setStatus("分析矢量失败: " + e); return; }
  if (!shapes.length) { setStatus("本页未检测到矢量/表格图形"); return; }
  const vp = obj.viewport;
  const scale = vp.scale;
  const layer = document.createElement("div");
  layer.className = "textedit-layer";
  shapes.forEach((sh) => {
    const [vx, vy] = vp.convertToViewportPoint(sh.x, sh.y + sh.h);
    const w = Math.max(8, sh.w * scale);
    const h = Math.max(8, sh.h * scale);
    const d = document.createElement("div");
    d.className = "textedit-hit";
    d.style.borderColor = "#7048e8";
    d.style.background = "rgba(112,72,232,.10)";
    d.title = `${sh.kind} (${Math.round(sh.w)}x${Math.round(sh.h)})`;
    d.style.left = vx + "px";
    d.style.top = vy + "px";
    d.style.width = w + "px";
    d.style.height = h + "px";
    d.onclick = async (ev) => {
      ev.stopPropagation();
      const cmd = await openModal({
        title: `图形操作（${sh.kind}）：delete | recolor r,g,b | move dx,dy`,
        value: "delete",
      });
      if (cmd === null) return;
      const c = cmd.trim();
      try {
        let out;
        if (c === "delete") {
          out = await invoke("delete_shape", { docId: S.docId, page: S.currentPage, index: sh.index });
        } else if (c.startsWith("recolor")) {
          const nums = c.replace("recolor", "").split(",").map((x) => Number(x.trim()));
          if (nums.length < 3 || nums.some((v) => isNaN(v))) { setStatus("recolor r,g,b"); return; }
          out = await invoke("recolor_shape", { docId: S.docId, page: S.currentPage, index: sh.index, r: nums[0], g: nums[1], b: nums[2] });
        } else if (c.startsWith("move")) {
          const nums = c.replace("move", "").split(",").map((x) => Number(x.trim()));
          if (nums.length < 2 || nums.some((v) => isNaN(v))) { setStatus("move dx,dy"); return; }
          out = await invoke("move_shape", { docId: S.docId, page: S.currentPage, index: sh.index, dx: nums[0], dy: nums[1] });
        } else { setStatus("未知操作"); return; }
        await afterOp(out, "已修改图形");
        setTimeout(() => enterShapeEdit(), 350);
      } catch (e) { setStatus("图形操作失败: " + e); }
    };
    layer.appendChild(d);
  });
  obj.wrapper.appendChild(layer);
  setStatus(`形状编辑模式：点击框执行 delete/recolor/move，共 ${shapes.length} 个`);
}
document.getElementById("btn-shapeedit").onclick = enterShapeEdit;

/* ---- paragraph reflow (rewrap by column width) ---- */
async function enterReflow() {
  if (!needDoc()) return;
  document.querySelectorAll(".textedit-layer").forEach((e) => e.remove());
  const obj = S.pageObjs[S.currentPage - 1];
  if (!obj) { setStatus("请等待当前页渲染完成"); return; }
  let runs = [];
  try { runs = await invoke("analyze_text_runs", { docId: S.docId, page: S.currentPage }); }
  catch (e) { setStatus("分析文本失败: " + e); return; }
  if (!runs.length) { setStatus("本页未检测到文本"); return; }
  const vp = obj.viewport;
  const scale = vp.scale;
  const cw = Math.max(60, vp.width - 144);
  const layer = document.createElement("div");
  layer.className = "textedit-layer";
  runs.forEach((r) => {
    const [vx, vy] = vp.convertToViewportPoint(r.x, r.y);
    const w = Math.max(16, (r.text ? r.text.length : 2) * (r.size || 10) * 0.55 * scale);
    const h = Math.max(10, (r.size || 10) * 1.3 * scale);
    const d = document.createElement("div");
    d.className = "textedit-hit";
    d.style.borderColor = "#c92a2a";
    d.style.background = "rgba(201,42,42,.08)";
    d.title = r.text;
    d.style.left = vx + "px";
    d.style.top = vy - h + "px";
    d.style.width = w + "px";
    d.style.height = h + "px";
    d.onclick = async (ev) => {
      ev.stopPropagation();
      const nv = await openModal({ title: `段落重排（原：“${r.text}”）`, value: r.text });
      if (nv === null) return;
      try {
        const b64 = await invoke("reflow_edit_run", { docId: S.docId, page: S.currentPage, runIndex: r.index, newText: nv, columnWidth: cw });
        await refreshBytes(b64);
        markDirty(true);
        setStatus("已重排该行（按列宽自动换行）");
        setTimeout(() => enterReflow(), 350);
      } catch (e) { setStatus("重排失败: " + e); }
    };
    layer.appendChild(d);
  });
  obj.wrapper.appendChild(layer);
  setStatus(`段落重排模式：点击框改写并按列宽重排（共 ${runs.length} 段）`);
}
document.getElementById("btn-reflow").onclick = enterReflow;

/* ---- PDFium native rendering toggle ---- */
invoke("pdfium_ready")
  .then((ok) => {
    S.pdfiumReady = !!ok;
    const b = document.getElementById("btn-native");
    if (b) { b.classList.toggle("active", !!ok); b.title = ok ? "PDFium 原生渲染（已启用）" : "PDFium 不可用（缺少 pdfium.dll）"; }
  })
  .catch(() => {});
document.getElementById("btn-native").onclick = () => {
  if (!S.pdfiumReady) { setStatus("PDFium 不可用（缺少 pdfium.dll）"); return; }
  S.nativeRender = !S.nativeRender;
  document.getElementById("btn-native").classList.toggle("active", S.nativeRender);
  setStatus(S.nativeRender ? "已切换到 PDFium 原生渲染" : "已切换到 pdf.js 渲染");
  if (S.pdf) setScale(S.viewScale);
};

/* ---- PDFium copy current page text ---- */
document.getElementById("btn-copytext").onclick = async () => {
  if (!needDoc()) return;
  try {
    const t = await invoke("pdfium_page_text", { docId: S.docId, pageIndex: S.currentPage - 1 });
    if (!t || !t.trim()) { setStatus("本页无可提取文本"); return; }
    try { await navigator.clipboard.writeText(t); } catch (e) {}
    setStatus("已复制第 " + S.currentPage + " 页文本（PDFium）");
  } catch (e) {
    setStatus("复制失败: " + e);
  }
};

/* ---- Fluent 2 delayed tooltip ---- */
(function fxTooltip() {
  const tip = document.getElementById("fx-tip");
  if (!tip) return;
  let timer = null;
  let cur = null;
  const show = (el) => {
    const t = el.getAttribute("title");
    if (!t) return;
    el.dataset._tip = t;
    el.removeAttribute("title");
    cur = el;
    timer = setTimeout(() => {
      tip.textContent = t;
      const r = el.getBoundingClientRect();
      let left = Math.max(8, r.left);
      left = Math.min(left, window.innerWidth - 290);
      tip.style.left = left + "px";
      tip.style.top = r.bottom + 6 + "px";
      tip.classList.add("show");
    }, 450);
  };
  const hide = () => {
    clearTimeout(timer);
    tip.classList.remove("show");
    if (cur && cur.dataset._tip) {
      cur.setAttribute("title", cur.dataset._tip);
      delete cur.dataset._tip;
    }
    cur = null;
  };
  document.addEventListener("mouseover", (e) => {
    const el = e.target.closest && e.target.closest("[title]");
    if (el && el !== cur) { hide(); show(el); }
  });
  document.addEventListener("mouseout", (e) => {
    if (cur && (e.target === cur || cur.contains(e.target))) {
      const rt = e.relatedTarget;
      if (!rt || !cur.contains(rt)) hide();
    }
  });
  document.addEventListener("mousedown", hide, true);
  window.addEventListener("blur", hide);
})();

/* ---- Word-like interactions: ctrl+wheel zoom, pan, Alt ribbon nav ---- */
(function fxInteract() {
  const wrap = document.getElementById("viewer-wrap");

  // Ctrl + wheel zoom
  wrap.addEventListener(
    "wheel",
    (e) => {
      if (!e.ctrlKey) return;
      e.preventDefault();
      const f = e.deltaY < 0 ? 1.1 : 1 / 1.1;
      setScale(S.viewScale * f);
    },
    { passive: false }
  );

  // Pan: hold Space or middle-drag
  let pan = null;
  const canPan = (e) => S._spacePan || e.button === 1;
  wrap.addEventListener("mousedown", (e) => {
    if (!canPan(e)) return;
    pan = { x: e.clientX, y: e.clientY, l: wrap.scrollLeft, t: wrap.scrollTop };
    wrap.classList.add("panning");
    e.preventDefault();
  });
  window.addEventListener("mousemove", (e) => {
    if (!pan) return;
    wrap.scrollLeft = pan.l - (e.clientX - pan.x);
    wrap.scrollTop = pan.t - (e.clientY - pan.y);
  });
  window.addEventListener("mouseup", () => {
    if (pan) { pan = null; wrap.classList.remove("panning"); }
  });
  window.addEventListener("keydown", (e) => {
    if (e.code === "Space" && !/INPUT|TEXTAREA|SELECT/.test(document.activeElement.tagName)) {
      S._spacePan = true;
      wrap.classList.add("pannable");
      e.preventDefault();
    }
  });
  window.addEventListener("keyup", (e) => {
    if (e.code === "Space") { S._spacePan = false; wrap.classList.remove("pannable"); }
  });

  // Alt ribbon keyboard navigation
  window.addEventListener("keydown", (e) => {
    if (e.key === "Alt" && !e.ctrlKey && !e.metaKey && !e.repeat) {
      S.ribbonNav = true;
      const t = document.querySelector(".rtab");
      if (t) t.focus();
      e.preventDefault();
      return;
    }
    if (S.ribbonNav) {
      const tabs = [...document.querySelectorAll(".rtab")];
      const idx = tabs.indexOf(document.activeElement);
      if (e.key === "ArrowRight") { e.preventDefault(); tabs[(Math.max(0, idx) + 1) % tabs.length].focus(); }
      else if (e.key === "ArrowLeft") { e.preventDefault(); tabs[(idx - 1 + tabs.length) % tabs.length].focus(); }
      else if (e.key === "Enter") { e.preventDefault(); if (document.activeElement) document.activeElement.click(); S.ribbonNav = false; }
      else if (e.key === "Escape") { S.ribbonNav = false; if (document.activeElement && document.activeElement.blur) document.activeElement.blur(); }
    }
  });
})();

