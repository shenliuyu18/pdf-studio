// PDF Studio frontend
// Rendering: pdf.js   |   Editing/IO: Rust core via Tauri `invoke`
// Annotations are kept in PDF user-space points so they survive zoom/re-render,
// and are "burned" into the PDF by the Rust core on save.

import * as pdfjsLib from "pdfjs-dist";
import workerUrl from "pdfjs-dist/build/pdf.worker.min.mjs?url";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { initProStateBridge } from "./modules/proStateBridge.js";
import { initTextLayer } from "./modules/textLayer.js";
import { initBookmarksPanel } from "./modules/bookmarksPanel.js";
import { initAnnotReview } from "./modules/annotReview.js";
import { initProEditTools } from "./modules/proEditTools.js";
import { initFormStudio } from "./modules/formStudio.js";
import { initLayersAttachPanels } from "./modules/layersAttachPanels.js";
import { initViewModes } from "./modules/viewModes.js";
import { initPageOrganizer } from "./modules/pageOrganizer.js";
import { initProCompareMeasure } from "./modules/proCompareMeasure.js";
import { initProOptimizeOcr } from "./modules/proOptimizeOcr.js";
import { initConvertStudio } from "./modules/convertStudio.js";
import { initProSignTools } from "./modules/proSign.js";
import { initActionWizard } from "./modules/actionWizard.js";
import { initRibbonProExtras } from "./modules/ribbonProExtras.js";
import { initDocTabs } from "./modules/docTabs.js";
import { initProProductivity } from "./modules/proProductivity.js";
import { initReflowView } from "./modules/reflowView.js";
import { initProLinksInspect } from "./modules/proLinksInspect.js";
import { initReadOutLoud } from "./modules/readOutLoud.js";
import { initM13Tools } from "./modules/m13Tools.js";
import { initCustomShortcuts } from "./modules/customShortcuts.js";
import { initLinearizeWeb } from "./modules/linearizeWeb.js";
import { initLatexStudio } from "./modules/latexStudio.js";
import "./modules/uiMotionPolish.js";
import "./styles/officePolish.css";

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
  _base64: null,
  _docViewEpoch: 0,
  dirty: false,
  searchQuery: "",
  matches: [],
  searchIndex: 0,
  pdfiumReady: false,
  nativeRender: false,
  docRev: 0,
  structUndoLen: 0,
  structRedoLen: 0,
  sourceEncrypted: false,
  _sessionUnlocked: false,
  _renderSeq: 0,
};
const UI = {};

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
function motionReduced() {
  return document.body.classList.contains("no-motion") || !!(window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches);
}
function setStatus(t) {
  const el = $("#status-text");
  el.textContent = t;
  if (!motionReduced()) {
    el.classList.remove("sb-fade");
    void el.offsetWidth;
    el.classList.add("sb-fade");
  }
}
function markDirty(v) {
  S.dirty = v;
  refreshTitleBar();
  try { if (UI.docTabs && UI.docTabs.noteDirty) UI.docTabs.noteDirty(!!v); } catch {}
}
function refreshTitleBar() {
  const name = S.filePath ? S.filePath.split(/[\\/]/).pop() : "";
  const main = document.getElementById("doc-title-main");
  if (main) main.textContent = name ? `${S.dirty ? "• " : ""}${name} - PDF Studio` : "PDF Studio";
  document.title = name ? `${name}${S.dirty ? " •" : ""} - PDF Studio` : "PDF Studio";
  const st = document.getElementById("doc-save-state");
  if (st) st.textContent = S.filePath ? (S.dirty ? "有未保存更改" : "已保存到本地") : (S.dirty ? "未保存的新文档" : "未命名文档");
  const bsTitle = document.getElementById("bs-doc-title");
  if (bsTitle) bsTitle.textContent = name ? `${name} - PDF Studio` : "PDF Studio";
  const sbEng = document.getElementById("sb-engine");
  if (sbEng) sbEng.textContent = S.nativeRender && S.pdfiumReady ? "PDFium" : "pdf.js";
}

// ------------------------------------------------------------------ modal
let modalResolve = null;
let modalFieldsSpec = null;
let modalValidateFn = null;
let modalCollectValues = null;

function closeTextModalInternal(result) {
  document.getElementById("text-modal").classList.add("hidden");
  const r = modalResolve;
  modalResolve = null;
  modalFieldsSpec = null;
  modalValidateFn = null;
  modalCollectValues = null;
  if (r) r(result);
}

function hexToRgbHexNorm(h) {
  const s2 = String(h || "").trim();
  if (/^#[0-9a-fA-F]{6}$/.test(s2)) return s2;
  if (/^#[0-9a-fA-F]{3}$/.test(s2)) return "#" + s2.slice(1).split("").map((c) => c + c).join("");
  return "#1f5fb8";
}

function hideTransientOverlays() {
  document.getElementById("fx-tip")?.classList.remove("show");
  document.getElementById("office-screentip")?.classList.remove("open");
  document.getElementById("ctxmenu")?.classList.remove("open");
}
function openModal({ title, placeholder = "", value = "", fields = null, validate = null, extraButtons = null, okText = "确定" }) {
  hideTransientOverlays();
  if (modalResolve) closeTextModalInternal(null);
  return new Promise((resolve) => {
    modalResolve = resolve;
    modalFieldsSpec = Array.isArray(fields) && fields.length ? fields : null;
    modalValidateFn = typeof validate === "function" ? validate : null;
    const modalCard = document.querySelector("#text-modal .modal-card");
    modalCard.classList.toggle("modal-wide", !!(modalFieldsSpec && modalFieldsSpec.length >= 4));
    document.querySelector(".modal-title").textContent = title;
    document.getElementById("text-ok").textContent = okText || "确定";

    const errBox = document.getElementById("modal-error");
    errBox.style.display = "none";
    errBox.textContent = "";
    const ta = document.getElementById("text-input");
    const fWrap = document.getElementById("modal-fields");
    const extraBox = document.getElementById("modal-extra-actions");
    fWrap.innerHTML = "";
    extraBox.innerHTML = "";

    const showErr = (msg) => {
      if (msg) { errBox.textContent = msg; errBox.style.display = ""; }
      else { errBox.textContent = ""; errBox.style.display = "none"; }
    };

    const collectValues = (checkValid) => {
      const vals = {};
      if (!modalFieldsSpec) return { ok: true, vals };
      let firstBad = null;
      for (const f of modalFieldsSpec) {
        const wrap = fWrap.querySelector(`[data-mf-wrap="${CSS.escape(f.key)}"]`);
        const visible = !wrap || wrap.style.display !== "none";
        if (!visible) continue;
        const input = document.getElementById(`mf-${f.key}`);
        if (!input) continue;
        const type = f.type || "text";
        if (type === "checkbox") vals[f.key] = !!input.checked;
        else if (type === "number" || type === "range") {
          const num = parseFloat(input.value);
          vals[f.key] = input.value.trim() === "" || isNaN(num) ? NaN : num;
          if (checkValid && (f.required || f.min != null || f.max != null) && isNaN(vals[f.key])) { if (!firstBad) firstBad = { f, msg: `请填写有效的「${f.label}」` }; }
          if (!isNaN(vals[f.key])) {
            if (f.min != null && vals[f.key] < f.min) { if (!firstBad) firstBad = { f, msg: `「${f.label}」不能小于 ${f.min}` }; }
            if (f.max != null && vals[f.key] > f.max) { if (!firstBad) firstBad = { f, msg: `「${f.label}」不能大于 ${f.max}` }; }
          }
        } else {
          vals[f.key] = String(input.value || "");
          if (checkValid && f.required && !vals[f.key].trim()) { if (!firstBad) firstBad = { f, msg: `请填写「${f.label}」` }; }
        }
      }
      if (checkValid && !firstBad && modalValidateFn) {
        const custom = modalValidateFn(vals);
        if (custom) firstBad = { f: null, msg: custom };
      }
      return { ok: !firstBad, vals, firstBad };
    };
    modalCollectValues = collectValues;

    const syncVisible = () => {
      if (!modalFieldsSpec) return;
      const cur = collectValues(false).vals;
      modalFieldsSpec.forEach((f) => {
        const wrap = fWrap.querySelector(`[data-mf-wrap="${CSS.escape(f.key)}"]`);
        if (wrap && typeof f.visibleIf === "function") wrap.style.display = f.visibleIf(cur) ? "" : "none";
      });
    };

    if (modalFieldsSpec) {
      ta.style.display = "none";
      fWrap.style.display = "grid";
      modalFieldsSpec.forEach((f) => {
        const type = f.type || "text";
        const item = document.createElement("div");
        item.className = "mf-item" + ((f.span === 2 || type === "textarea") ? " mf-span2" : "");
        item.dataset.mfWrap = f.key;

        if (type === "checkbox") {
          const lbl = document.createElement("label");
          lbl.className = "mf-check-row";
          const cb = document.createElement("input");
          cb.type = "checkbox"; cb.id = `mf-${f.key}`; cb.checked = !!f.value;
          const sp = document.createElement("span"); sp.textContent = f.label;
          lbl.appendChild(cb); lbl.appendChild(sp);
          item.appendChild(lbl);
          if (f.hint) { const h = document.createElement("div"); h.className = "mf-hint"; h.textContent = f.hint; item.appendChild(h); }
          cb.addEventListener("change", syncVisible);
          fWrap.appendChild(item);
          return;
        }

        const lbl = document.createElement("div");
        lbl.className = "mf-label";
        const lt = document.createElement("span"); lt.textContent = f.label;
        lbl.appendChild(lt);
        if (f.required) { const rq = document.createElement("span"); rq.className = "mf-req"; rq.textContent = "*"; lbl.appendChild(rq); }
        item.appendChild(lbl);

        const ctrl = document.createElement("div");
        ctrl.className = "mf-ctrl";

        if (type === "textarea") {
          const t = document.createElement("textarea");
          t.className = "mf-textarea"; t.id = `mf-${f.key}`; t.rows = f.rows || 2;
          t.placeholder = placeholder || f.placeholder || ""; t.value = f.value ?? "";
          ctrl.appendChild(t);
        } else if (type === "select") {
          const sel = document.createElement("select");
          sel.className = "mf-select"; sel.id = `mf-${f.key}`;
          (f.options || []).forEach((opt) => {
            const v = typeof opt === "object" && !Array.isArray(opt) ? opt.value : (Array.isArray(opt) ? opt[0] : opt);
            const l = typeof opt === "object" && !Array.isArray(opt) ? opt.label : (Array.isArray(opt) ? opt[1] : opt);
            const o = document.createElement("option"); o.value = v; o.textContent = l;
            sel.appendChild(o);
          });
          sel.value = f.value != null ? String(f.value) : "";
          ctrl.appendChild(sel);
        } else if (type === "range") {
          const rw = document.createElement("div"); rw.className = "mf-range-wrap";
          const rg = document.createElement("input"); rg.type = "range"; rg.id = `mf-${f.key}`;
          if (f.min != null) rg.min = f.min; if (f.max != null) rg.max = f.max; if (f.step != null) rg.step = f.step;
          rg.value = f.value ?? f.min ?? 0;
          const rv = document.createElement("span"); rv.className = "mf-range-val";
          const fmtVal = () => { rv.textContent = f.showVal ? f.showVal(parseFloat(rg.value)) : `${rg.value}${f.unit || ""}`; };
          fmtVal();
          rg.addEventListener("input", () => { fmtVal(); });
          rw.appendChild(rg); rw.appendChild(rv);
          ctrl.appendChild(rw);
        } else if (type === "color") {
          const cw = document.createElement("div"); cw.className = "mf-color-wrap";
          const ci = document.createElement("input"); ci.type = "color"; ci.id = `mf-${f.key}-picker`;
          ci.value = hexToRgbHexNorm(f.value || "#1f5fb8");
          const hi = document.createElement("input"); hi.type = "text"; hi.className = "mf-input"; hi.id = `mf-${f.key}`;
          hi.value = ci.value; hi.maxLength = 7;
          ci.addEventListener("input", () => { hi.value = ci.value; });
          hi.addEventListener("input", () => { if (/^#[0-9a-fA-F]{6}$/.test(hi.value)) ci.value = hi.value; });
          cw.appendChild(ci); cw.appendChild(hi);
          ctrl.appendChild(cw);
        } else {
          const pw = type === "password";
          const host = pw ? document.createElement("div") : ctrl;
          if (pw) { host.className = "mf-pw-wrap"; ctrl.appendChild(host); }
          const inp = document.createElement("input");
          inp.type = type === "password" ? "password" : (type === "number" ? "number" : "text");
          inp.className = "mf-input"; inp.id = `mf-${f.key}`;
          inp.placeholder = placeholder || f.placeholder || "";
          inp.value = f.value ?? "";
          if (f.min != null) inp.min = f.min; if (f.max != null) inp.max = f.max; if (f.step != null) inp.step = f.step;
          host.appendChild(inp);
          if (pw) {
            const eye = document.createElement("button");
            eye.type = "button"; eye.className = "mf-pw-eye"; eye.tabIndex = -1;
            eye.title = "显示或隐藏密码";
            eye.innerHTML = '<svg class="ic" viewBox="0 0 24 24" style="fill:none;stroke:currentColor;stroke-width:1.6"><path d="M2 12s3.5-6 10-6 10 6 10 6-3.5 6-10 6-10-6-10-6z"/><circle cx="12" cy="12" r="2.8"/></svg>';
            eye.onclick = () => { inp.type = inp.type === "password" ? "text" : "password"; eye.style.color = inp.type === "text" ? "var(--accent-text)" : ""; inp.focus(); };
            host.appendChild(eye);
          }
          if (f.unit) { const u = document.createElement("span"); u.className = "mf-unit"; u.textContent = f.unit; ctrl.appendChild(u); }
        }
        item.appendChild(ctrl);
        if (f.hint) { const h = document.createElement("div"); h.className = "mf-hint"; h.textContent = f.hint; item.appendChild(h); }
        fWrap.appendChild(item);
      });
      fWrap.querySelectorAll("input, select, textarea").forEach((el) => {
        el.addEventListener("input", () => { syncVisible(); showErr(""); });
        el.addEventListener("change", syncVisible);
      });
      syncVisible();
    } else {
      fWrap.style.display = "none";
      ta.style.display = "";
      ta.value = value;
      ta.placeholder = placeholder;
      ta.rows = value.includes("\n") || /每行|对比|自检|详情|标题@/.test(title) || value.length > 70 ? 8 : 2;
    }

    (extraButtons || []).forEach((b) => {
      const eb = document.createElement("button");
      eb.type = "button"; eb.className = "office-secondary-btn mf-extra-btn";
      eb.textContent = b.label;
      eb.onclick = () => {
        const vals = modalCollectValues ? modalCollectValues(false).vals : {};
        closeTextModalInternal({ ...vals, __extra: b.action || b.label });
      };
      extraBox.appendChild(eb);
    });

    document.getElementById("text-modal").classList.remove("hidden");
    requestAnimationFrame(() => {
      const firstIn = modalFieldsSpec
        ? (fWrap.querySelector('input:not([type="checkbox"]):not([style*="display: none"]), select, textarea') || fWrap.querySelector("input"))
        : ta;
      if (firstIn) {
        firstIn.focus();
        if (!modalFieldsSpec && value && firstIn.select) firstIn.select();
      }
    });
  });
}

$("#text-ok").onclick = () => {
  if (modalFieldsSpec && modalCollectValues) {
    const res = modalCollectValues(true);
    if (!res.ok) {
      const errBox = document.getElementById("modal-error");
      errBox.textContent = res.firstBad.msg;
      errBox.style.display = "";
      if (res.firstBad.f) {
        const target = document.getElementById(`mf-${res.firstBad.f.key}`);
        if (target) target.focus();
      }
      return;
    }
    closeTextModalInternal(res.vals);
    return;
  }
  closeTextModalInternal(document.getElementById("text-input").value);
};
$("#text-cancel").onclick = () => closeTextModalInternal(null);

/* ---- Generic Fluent confirm/choice dialog (used for close-with-unsaved-changes etc.) ---- */
let confirmResolve = null;
function closeConfirmModal(val) {
  const m = document.getElementById("confirm-modal");
  if (!m || m.classList.contains("hidden")) return;
  m.classList.add("hidden");
  const r = confirmResolve;
  confirmResolve = null;
  if (r) r(val);
}
function openConfirmModal({ title, message, buttons }) {
  hideTransientOverlays();
  return new Promise((resolve) => {
    if (confirmResolve) { const prev = confirmResolve; confirmResolve = null; prev(null); }
    confirmResolve = resolve;
    document.getElementById("cf-title").textContent = title || "确认";
    document.getElementById("cf-message").textContent = message || "";
    const box = document.getElementById("cf-actions");
    box.innerHTML = "";
    const orderedButtons = (buttons || []).map((b, i) => ({ b, i })).sort((a, z) => {
      const rank = (x) => x.b.primary ? 0 : (x.b.value === null || x.b.value === "cancel" || x.b.label === "取消" ? 2 : 1);
      return rank(a) - rank(z) || a.i - z.i;
    }).map((x) => x.b);
    orderedButtons.forEach((b) => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = b.primary ? "office-primary-btn" : "office-secondary-btn";
      btn.textContent = b.label;
      btn.dataset.cfValue = b.value;
      btn.onclick = (ev) => { ev.stopPropagation(); closeConfirmModal(b.value); };
      box.appendChild(btn);
    });
    document.getElementById("confirm-modal").classList.remove("hidden");
    requestAnimationFrame(() => {
      const prim = box.querySelector(".office-primary-btn") || box.querySelector("button");
      if (prim) prim.focus();
    });
  });
}
document.getElementById("cf-close").onclick = () => closeConfirmModal(null);
document.getElementById("confirm-modal").addEventListener("mousedown", (e) => {
  if (e.target && e.target.id === "confirm-modal") closeConfirmModal(null);
});
window.addEventListener("keydown", (e) => {
  const m = document.getElementById("confirm-modal");
  if (!m || m.classList.contains("hidden")) return;
  if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); closeConfirmModal(null); }
  else if (e.key === "Enter" && !(document.activeElement && document.activeElement.tagName === "BUTTON")) {
    const prim = document.querySelector("#cf-actions .office-primary-btn");
    if (prim) { e.preventDefault(); e.stopPropagation(); prim.click(); }
  }
}, true);

// ------------------------------------------------------------------ document open / render
async function openPath(path, opts = {}) {
  if (typeof path !== "string" || !path) return null;
  if (!opts.forceNew && UI.docTabs && UI.docTabs.findByPath) {
    const existingId = UI.docTabs.findByPath(path);
    if (existingId != null) {
      await UI.docTabs.switchTab(existingId);
      setStatus(`已切换到已打开的 ${path.split(/[\\/]/).pop()}`);
      return S.docId;
    }
  }
  window.dispatchEvent(new CustomEvent("pdfstudio:doc-context-change"));
  const openEpoch = ++S._docViewEpoch;
  if (UI.docTabs) UI.docTabs.beforeOpenNew();
  setStatus("正在打开…");
  const isOfdFile = typeof path === "string" && /\.ofd$/i.test(path);
  try {
    let res = await invoke(isOfdFile ? "open_ofd_as_pdf" : "open_document", { path, password: null });
    if (openEpoch !== S._docViewEpoch) return;
    S.sourceEncrypted = !!res.source_encrypted;
    S._sessionUnlocked = !!(res.source_encrypted && res.unlocked);
    S.docRev = 0;
    S.structUndoLen = 0;
    S.structRedoLen = 0;
    if (res.source_encrypted === true && !res.unlocked) {
      let pwTitle = "该 PDF 受密码保护，请输入密码以完整编辑";
      while (true) {
        const pw = await openModal({ title: pwTitle, placeholder: "打开密码", value: "" });
        if (pw === null) break;
        try {
          const ures = await invoke("unlock_document", { docId: res.doc_id, password: pw });
          res = { ...res, base64: ures.base64, info: ures.info, unlocked: true };
          S._sessionUnlocked = true;
          break;
        } catch (err) {
          pwTitle = `密码错误（${String(err).slice(0, 48)}），请重新输入`;
          setStatus("密码错误，请重试");
        }
      }
    }
    S.docId = res.doc_id;
    S.filePath = isOfdFile ? null : path;
    S._ofdSourcePath = isOfdFile ? path : null;
    S.viewScale = 1.0;
    const info = res.info;
    S.docInfo = info;
    try { const pReady = await invoke("pdfium_ready"); if (openEpoch !== S._docViewEpoch) return; S.pdfiumReady = pReady; } catch { S.pdfiumReady = false; }
    S.nativeRender = S.pdfiumReady;
    await loadDocument(res.base64, { reset: true });
    if (openEpoch !== S._docViewEpoch) return;
    await syncDocState();
    if (openEpoch !== S._docViewEpoch) return;
    $("#doc-info").textContent = `${S.numPages} 页${info.title ? " · " + info.title : ""}${
      info.encrypted ? " · 已加密" : ""
    }`;
    markDirty(false);
    recordRecent(path);
    renderRecents();
    if (isOfdFile) setStatus("OFD 已离线转换为 PDF 工作副本（请另存为 .pdf 保存，不会覆盖原 OFD）"); else setStatus("已打开 " + path.split(/[\\/]/).pop() + (res.unlocked && res.source_encrypted ? "（已解锁密码保护）" : S.nativeRender ? "（PDFium 渲染）" : "（pdf.js 渲染）"));
    if (res.source_encrypted && res.unlocked && UI.showInfoBar) {
      UI.showInfoBar("已解锁密码保护文档，可正常编辑（保存到原位置将去除原密码；如需重设密码请用「加密保存」）。", { kind: "info" });
    } else if ((info.encrypted || res.source_encrypted) && UI.showInfoBar) {
      UI.showInfoBar("此 PDF 已加密：预览与批注可用，部分结构编辑功能需要先解除密码保护。", { kind: "warn" });
    } else if (UI.hideInfoBar) {
      UI.hideInfoBar();
    }
    if (UI.docTabs) UI.docTabs.onDocumentOpened(path, res);
  } catch (e) {
    setStatus("打开失败: " + e);
    console.error(e);
  }
}

initTextLayer({
  S,
  UI,
  invoke,
  setStatus: (m) => setStatus(m),
  redrawAll: () => redrawAll(),
  jumpToMatch: (i) => jumpToMatch(i),
});

async function openFile() {
  const path = await openDialog({
    multiple: false,
    filters: [{ name: "PDF", extensions: ["pdf"] }, { name: "OFD 文档", extensions: ["ofd"] }],
  });
  if (path) await openPath(path);
}

async function loadPdfDocBytes(base64) {
  try {
    return await pdfjsLib.getDocument({ data: b64ToBytes(base64) }).promise;
  } catch (e) {
    if (e && e.name === "PasswordException") {
      const pw = await openModal({ title: "该 PDF 已加密，请输入打开密码", placeholder: "密码", value: "" });
      if (pw === null) throw e;
      return await pdfjsLib.getDocument({ data: b64ToBytes(base64), password: pw }).promise;
    }
    throw e;
  }
}

async function loadDocument(base64, { reset = false } = {}) {
  const epoch = S._docViewEpoch;
  S._base64 = base64;
  const pdf = await loadPdfDocBytes(base64);
  if (epoch !== S._docViewEpoch) { try { pdf.destroy(); } catch {} return false; }
  return applyLoadedPdf(pdf, { reset, epoch });
}

async function applyLoadedPdf(pdf, { reset = false, epoch = null } = {}) {
  S.pdf = pdf;
  S.numPages = pdf.numPages;
  renderDocInfoPanel();
  if (reset) {
    S.annots = [];
    S.undoStack = [];
    S.redoStack = [];
    S.searchQuery = "";
    S.matches = [];
    $("#search").value = "";
    $("#search-count").textContent = "";
    S.structUndoLen = 0;
    S.structRedoLen = 0;
  }
  await renderAll();
  await renderThumbs();
  if (epoch !== null && epoch !== S._docViewEpoch) return false;
  updatePageLabel();
  updateUndoButtons();
  try { if (UI.refreshPdfAnnots) UI.refreshPdfAnnots(); refreshBookmarks(); } catch {}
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
  try { if (UI._proJsCheckScripts) setTimeout(() => UI._proJsCheckScripts(), 200); } catch {}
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
  obj.wrapper.scrollIntoView({ block: "start", behavior: motionReduced() ? "auto" : "smooth" });
  S.currentPage = p;
  updatePageLabel();
}

function updatePageLabel() {
  $("#page-label").textContent = S.numPages ? `第 ${S.currentPage} 页，共 ${S.numPages} 页` : "-";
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
  if (UI._drawAnnotSelection) UI._drawAnnotSelection(obj, ctx);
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
async function undo() {
  if (S.undoStack.length) {
    S.redoStack.push(JSON.stringify(S.annots));
    S.annots = JSON.parse(S.undoStack.pop());
    redrawAll();
    updateUndoButtons();
    markDirty(true);
    return;
  }
  if (S.structUndoLen > 0 && S.docId) {
    const docId0 = S.docId;
    try {
      const b64 = await invoke("undo_document", { docId: docId0 });
      if (S.docId !== docId0) {
        UI.docTabs?.noteBackgroundUpdate?.(docId0, b64, true);
        setStatus("已在原标签完成撤销（当前标签未受影响）");
        return;
      }
      await refreshBytes(b64);
      if (S.docId === docId0) { markDirty(true); setStatus("已撤销上一步文档修改"); }
    } catch (e) {
      setStatus("撤销失败: " + e);
    }
  }
}
async function redo() {
  if (S.redoStack.length) {
    S.undoStack.push(JSON.stringify(S.annots));
    S.annots = JSON.parse(S.redoStack.pop());
    redrawAll();
    updateUndoButtons();
    markDirty(true);
    return;
  }
  if (S.structRedoLen > 0 && S.docId) {
    const docId0 = S.docId;
    try {
      const b64 = await invoke("redo_document", { docId: docId0 });
      if (S.docId !== docId0) {
        UI.docTabs?.noteBackgroundUpdate?.(docId0, b64, true);
        setStatus("已在原标签完成重做（当前标签未受影响）");
        return;
      }
      await refreshBytes(b64);
      if (S.docId === docId0) { markDirty(true); setStatus("已重做文档修改"); }
    } catch (e) {
      setStatus("重做失败: " + e);
    }
  }
}
function updateUndoButtons() {
  $("#btn-undo").disabled = S.undoStack.length === 0 && !(S.structUndoLen > 0);
  $("#btn-redo").disabled = S.redoStack.length === 0 && !(S.structRedoLen > 0);
}

async function syncDocState() {
  if (!S.docId) return;
  try {
    const st = await invoke("get_document_state", { docId: S.docId });
    if (st && typeof st.rev === "number") {
      S.docRev = st.rev;
      S.structUndoLen = st.undo_len || 0;
      S.structRedoLen = st.redo_len || 0;
      updateUndoButtons();
    }
  } catch { /* mock or older backend without state command */ }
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
  const seq = ++S._renderSeq;
  const epoch = S._docViewEpoch;
  const docId0 = S.docId;
  const saved = S.annots;
  const nextPdf = await loadPdfDocBytes(base64);
  if (seq !== S._renderSeq || epoch !== S._docViewEpoch || S.docId !== docId0) { try { nextPdf.destroy(); } catch {} return false; }
  await applyLoadedPdf(nextPdf, { reset: false, epoch });
  if (epoch !== S._docViewEpoch || S.docId !== docId0) return false;
  S._base64 = base64;
  S.annots = saved;
  redrawAll();
  await syncDocState();
  if (epoch !== S._docViewEpoch || S.docId !== docId0) return false;
  try { if (UI.refreshPdfAnnots) await UI.refreshPdfAnnots(); refreshBookmarks(); } catch {}
  if (S.searchQuery) runSearch(S.searchQuery);
  return true;
}

async function doRotate(delta) {
  if (!S.docId) return;
  try {
    const b64 = await invoke("rotate_pages", {
      docId: S.docId,
      pages: [S.currentPage],
      delta,
    });
    if (await refreshBytes(b64)) {
      setStatus("已旋转第 " + S.currentPage + " 页");
      markDirty(true);
    }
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
    if (await refreshBytes(b64)) {
      updatePageLabel();
      setStatus("已删除页面");
      markDirty(true);
    }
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
    if (await refreshBytes(b64)) {
      updatePageLabel();
      setStatus("已移动页面");
      markDirty(true);
    }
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
    if (await refreshBytes(b64)) {
      setStatus("已合并: " + path.split(/[\\/]/).pop());
      markDirty(true);
    }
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
  const inputRes = await openModal({
    title: "提取页面为新 PDF",
    okText: "下一步：另存文件",
    fields: [{
      key: "pages", label: `页码范围（共 ${S.numPages} 页）`, type: "text", span: 2, value: `1-${S.numPages}`, placeholder: "如 1-3,5", required: true,
      hint: "支持单个页码和连字符范围，用逗号分隔，如 1-3,5。",
    }],
    validate: (vals) => (parsePageRange(vals.pages, S.numPages).length ? null : "页码超出范围或格式不正确"),
  });
  if (inputRes == null || inputRes.__extra) return;
  const keep = parsePageRange(inputRes.pages, S.numPages);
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
async function doSave(saveAs, explicitPath = null, allowSignedRewrite = false) {
  if (!S.docId) {
    setStatus("请先打开 PDF");
    return false;
  }
  let path = explicitPath || S.filePath;
  if (!explicitPath && (saveAs || !path)) {
    path = await saveDialog({
      defaultPath: path || "document.pdf",
      filters: [{ name: "PDF", extensions: ["pdf"] }],
    });
    if (!path) return false;
  }
  const docId0 = S.docId;
  const annots0 = S.annots;
  if (S.docId !== docId0) return false;
  const flatten = $("#save-mode").value === "flatten";
  try {
    await invoke("save_document_ex", { docId: docId0, opts: { path, annots: annots0, flatten, allowSignedRewrite } });
    if (S.docId !== docId0) {
      UI.docTabs?.noteBackgroundSaved?.(docId0, path);
      setStatus(`已保存原标签文档 → ${path.split(/[\\/]/).pop()}`);
      return true;
    }
    S.filePath = path;
    markDirty(false);
    recordRecent(path);
    renderRecents();
    setStatus(
      `已保存 → ${path.split(/[\\/]/).pop()}（${S.annots.length} 条批注 · ${flatten ? "烧录" : "标准注释"}）`
    );
    return true;
  } catch (e) {
    if (String(e).includes("已保护数字签名") && !allowSignedRewrite) {
      const choice = await openConfirmModal({
        title: "文档含数字签名 — 确认是否使签名失效",
        message: String(e) + "\n\n选择「仍要修改保存」将继续当前保存（原签名摘要校验将失败）；选择「取消」可改用另存为新文件。",
        buttons: [{ label: "仍要修改保存", value: "rewrite", primary: true }, { label: "取消", value: "cancel" }],
      });
      if (choice === "rewrite") return doSave(saveAs, path, true);
    }
    setStatus("保存失败: " + e);
    return false;
  }
}

function openSaveAsBackstage() {
  if (!S.docId) { setStatus("请先打开要另存的 PDF"); return; }
  if (UI.openBackstagePage) UI.openBackstagePage("saveas");
}

function openPrintBackstage() {
  if (!S.pdf) { setStatus("请先打开要打印的 PDF"); return; }
  if (UI.openBackstagePage) UI.openBackstagePage("print");
}

function saveAsSuggestedPath(filename) {
  let name = (filename || "").trim() || "document.pdf";
  if (!/\.pdf$/i.test(name)) name += ".pdf";
  if (/^[a-zA-Z]:[\\/]/.test(name) || name.startsWith("\\\\")) return name;
  if (name.includes("/") || name.includes("\\")) return name;
  if (S.filePath) {
    const m = S.filePath.match(/^(.*)[\\/][^\\/]+$/);
    return m ? `${m[1]}/${name}` : name;
  }
  return null;
}

function prepareSaveAsPage() {
  const cur = S.filePath ? S.filePath.split(/[\\/]/).pop() : "document.pdf";
  const fInput = document.getElementById("sa-filename");
  fInput.value = cur;
  const dir = S.filePath ? S.filePath.replace(/[\\/][^\\/]+$/, "") : "默认位置（保存到当前目录或点击浏览选择）";
  document.getElementById("sa-location").textContent = dir;
  document.getElementById("sa-mode").value = $("#save-mode").value || "standard";
  const rows = [
    ["文档页数", S.numPages ? `${S.numPages} 页` : "-"],
    ["批注数量", `${S.annots.length} 条`],
    ["当前状态", S.dirty ? "有未保存更改" : "已保存"],
    ["原文件", S.filePath || "尚未落盘"],
  ];
  const summaryBox = document.getElementById("sa-doc-summary");
  summaryBox.innerHTML = "";
  rows.forEach(([k, v]) => {
    const row = document.createElement("div");
    const s = document.createElement("span"); s.textContent = k;
    const st = document.createElement("strong"); st.textContent = String(v);
    row.append(s, st);
    summaryBox.appendChild(row);
  });
}

// ------------------------------------------------------------ professional tools
async function afterOp(b64, msg) {
  if (await refreshBytes(b64)) {
    markDirty(true);
    if (msg) setStatus(msg);
  }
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

async function applyCropMargins(pageNo, left, bottom, right, top) {
  try {
    const b64 = await invoke("crop_pages", { docId: S.docId, pages: [pageNo], left, bottom, right, top });
    await afterOp(b64, "已裁剪页面");
  } catch (e) {
    setStatus("裁剪失败: " + e);
  }
}
async function openCropMarginsDialog(initial = null) {
  if (!needDoc()) return;
  const v = initial || { top: 20, bottom: 20, left: 20, right: 20 };
  const res = await openModal({
    title: "裁剪页面边距",
    okText: "应用裁剪",
    fields: [
      { key: "top", label: "上边距", type: "number", value: v.top, min: 0, unit: "pt", required: true },
      { key: "bottom", label: "下边距", type: "number", value: v.bottom, min: 0, unit: "pt", required: true },
      { key: "left", label: "左边距", type: "number", value: v.left, min: 0, unit: "pt", required: true },
      { key: "right", label: "右边距", type: "number", value: v.right, min: 0, unit: "pt", required: true },
    ],
  });
  if (!res || res.__extra) return;
  await applyCropMargins(S.currentPage, res.left, res.bottom, res.right, res.top);
}
async function cropByCanvas() {
  if (!needDoc()) return;
  const picked = await pickRegion({
    title: "框选要保留的页面区域",
    hint: "按住鼠标左键拖动框选保留区域，Esc 取消",
    mode: "rect",
    multi: false,
    showOk: false,
    extraLabel: "输入边距数值",
    formatLive: (rect, pageNo) => {
      const obj = S.pageObjs.find((o) => o.pageNumber === pageNo);
      if (!obj) return `${Math.round(rect[2])} × ${Math.round(rect[3])} pt`;
      const m = marginsFromRect(obj, rect);
      return `左 ${m.left} · 下 ${m.bottom} · 右 ${m.right} · 上 ${m.top} pt`;
    },
    onExtra: () => openCropMarginsDialog(),
  });
  if (!picked || !picked.rects || !picked.rects.length) return;
  const obj = S.pageObjs.find((o) => o.pageNumber === picked.page) || S.pageObjs[picked.page - 1];
  const m = marginsFromRect(obj, picked.rects[0]);
  await applyCropMargins(picked.page, m.left, m.bottom, m.right, m.top);
}
$("#btn-crop").onclick = cropByCanvas;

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
  const posRes = await openModal({
    title: "插入页面位置",
    fields: [{ key: "beforePage", label: `插入到第几页之前（${S.numPages + 1} = 末尾）`, type: "number", value: S.numPages + 1, min: 1, max: S.numPages + 1, required: true }],
  });
  if (posRes === null || posRes.__extra) return;
  const n = parseInt(posRes.beforePage, 10);
  let pos = S.numPages;
  if (!isNaN(n)) pos = Math.max(0, Math.min(S.numPages, n - 1));
  try {
    const b64 = await invoke("insert_document", { docId: S.docId, otherPath: path, position: pos });
    await afterOp(b64, "已插入页面");
  } catch (e) {
    setStatus("插入失败: " + e);
  }
};

$("#btn-split").onclick = async () => {
  if (!needDoc()) return;
  const v = await openModal({
    title: "拆分 PDF 文档",
    okText: "下一步：选择输出目录",
    fields: [{
      key: "ranges", label: "拆分范围", type: "text", span: 2, value: "", placeholder: `例如 1-2,3-5（当前共 ${S.numPages} 页）`, required: true,
      hint: "多个范围用英文逗号分隔；每个范围输出为一个独立 PDF 文件。",
    }],
    validate: (vals) => (parseRanges(vals.ranges).length ? null : "页码范围格式无效，请使用如 1-2,3-5 的格式"),
  });
  if (!v || v.__extra) return;
  const ranges = parseRanges(v.ranges);
  const dir = await openDialog({ directory: true });
  if (!dir) return;
  try {
    const paths = await invoke("split_to", { docId: S.docId, ranges, dir, prefix: "part" });
    setStatus(`已拆分 ${paths.length} 个文件到 ${dir}`);
  } catch (e) {
    setStatus("拆分失败: " + e);
  }
};

async function executeRedactRects(pageNo, rects) {
  try {
    const b64 = await invoke("redact_content", { docId: S.docId, page: pageNo, rects });
    await afterOp(b64, `已内容级脱敏（${rects.length} 处文字已删除+黑框遮盖）`);
  } catch (e) {
    setStatus("涂黑失败: " + e);
  }
}
function parseRectLines(text) {
  return String(text || "")
    .split("\n")
    .map((l) => l.split(",").map((x) => Number(x.trim())))
    .filter((a) => a.length >= 4 && !a.some((x) => isNaN(x)) && a[2] > 0 && a[3] > 0)
    .map((a) => [a[0], a[1], a[2], a[3]]);
}
async function openManualRedactDialog() {
  if (!needDoc()) return;
  const v = await openModal({
    title: "手动输入涂黑区域坐标",
    fields: [{
      key: "rects", label: "区域列表 (x, y, w, h，每行一个)", type: "textarea", span: 2, rows: 3,
      value: "72,620,200,28", placeholder: "50,500,200,40", required: true,
      hint: "PDF 点坐标，原点在页面左下角；当前页将涂黑所选全部区域。",
    }],
    validate: (vals) => (parseRectLines(vals.rects).length ? null : "未识别到有效的 x,y,w,h 坐标"),
  });
  if (!v || v.__extra) return;
  await executeRedactRects(S.currentPage, parseRectLines(v.rects));
}
async function redactByCanvas() {
  if (!needDoc()) return;
  const res = await pickRegion({
    title: "框选涂黑（内容级脱敏）",
    hint: "拖动框选区域；可连续框选多处，全部完成后点「确认涂黑」",
    mode: "rect",
    multi: true,
    showOk: true,
    okLabel: "确认涂黑",
    extraLabel: "手动输入坐标",
    onExtra: openManualRedactDialog,
  });
  if (!res || !res.rects || !res.rects.length) return;
  await executeRedactRects(res.page, res.rects);
}
$("#btn-redact").onclick = redactByCanvas;

$("#btn-meta").onclick = async () => {
  if (!needDoc()) return;
  const info = S.docInfo || {};
  const v = await openModal({
    title: "文档元数据属性",
    okText: "保存元数据",
    fields: [
      { key: "title", label: "标题", type: "text", span: 2, value: info.title || "", placeholder: "文档标题" },
      { key: "author", label: "作者", type: "text", span: 2, value: info.author || "", placeholder: "作者姓名" },
      { key: "subject", label: "主题", type: "text", value: info.subject || "", placeholder: "主题" },
      { key: "keywords", label: "关键词", type: "text", value: info.keywords || "", placeholder: "多个关键词用逗号分隔" },
    ],
  });
  if (!v || v.__extra) return;
  try {
    const b64 = await invoke("set_metadata_xmp", {
      docId: S.docId,
      title: (v.title || "").trim(),
      author: (v.author || "").trim(),
      subject: (v.subject || "").trim(),
      keywords: (v.keywords || "").trim(),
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
  const v = await openModal({
    title: "加密文档（AES-256 密码与权限）",
    okText: "下一步：选择保存位置",
    fields: [
      { key: "user", label: "打开密码（用户密码）", type: "password", value: "", placeholder: "留空 = 打开无需密码" },
      { key: "user2", label: "确认打开密码", type: "password", value: "", placeholder: "再次输入打开密码" },
      { key: "owner", label: "权限密码（所有者密码）", type: "password", span: 2, value: "", placeholder: "可留空" },
      { key: "allowPrint", label: "允许打印", type: "checkbox", value: true },
      { key: "allowCopy", label: "允许复制内容", type: "checkbox", value: true },
      { key: "allowModify", label: "允许修改内容", type: "checkbox", value: true },
      { key: "allowAnnotate", label: "允许批注", type: "checkbox", value: true },
      { key: "allowFillForms", label: "允许填写表单", type: "checkbox", value: true },
      { key: "allowAssemble", label: "允许组装页面", type: "checkbox", value: true },
    ],
    validate: (vals) => {
      if (vals.user && vals.user !== vals.user2) return "两次输入的打开密码不一致";
      return null;
    },
  });
  if (!v || v.__extra) return;
  const path = await saveDialog({
    defaultPath: "protected.pdf",
    filters: [{ name: "PDF", extensions: ["pdf"] }],
  });
  if (!path) return;
  try {
    await invoke("save_document_ex", {
      docId: S.docId,
      opts: {
        path,
        annots: S.annots,
        flatten: $("#save-mode").value === "flatten",
        encrypt: {
          owner_password: v.owner || "",
          user_password: v.user || "",
          allow_print: !!v.allowPrint,
          allow_modify: !!v.allowModify,
          allow_copy: !!v.allowCopy,
          allow_annotate: !!v.allowAnnotate,
          allow_fill_forms: !!v.allowFillForms,
          allow_assemble: !!v.allowAssemble,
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

async function runStampDefaultCenter(path) {
  try {
    const b64 = await invoke("read_file_base64", { path });
    const vp = (await S.pdf.getPage(S.currentPage)).getViewport({ scale: 1 });
    const w = Math.min(220, vp.width * 0.45);
    const h = w;
    const x = (vp.width - w) / 2;
    const y = (vp.height - h) / 2;
    const out = await invoke("add_image_stamp", { docId: S.docId, page: S.currentPage, imageBase64: b64, x, y, w, h });
    await afterOp(out, "已添加图片印章");
  } catch (e) {
    setStatus("图片印章失败: " + e);
  }
}
$("#btn-stamp").onclick = async () => {
  if (!needDoc()) return;
  const path = await openDialog({
    multiple: false,
    filters: [{ name: "图片", extensions: ["png", "jpg", "jpeg"] }],
  });
  if (!path) return;
  const res = await pickRegion({
    title: "框选图片印章的位置与大小",
    hint: "在页面上拖动框出印章区域（宽 × 高 实时显示）",
    mode: "rect",
    extraLabel: "默认大小居中",
    onExtra: () => runStampDefaultCenter(path),
  });
  if (!res || !res.rects || !res.rects.length) return;
  const r = res.rects[0];
  try {
    const b64 = await invoke("read_file_base64", { path });
    const out = await invoke("add_image_stamp", { docId: S.docId, page: res.page, imageBase64: b64, x: r[0], y: r[1], w: r[2], h: r[3] });
    await afterOp(out, "已添加图片印章");
  } catch (e) {
    setStatus("图片印章失败: " + e);
  }
};

$("#btn-pdfa").onclick = async () => {
  if (!needDoc()) return;
  try {
    const out = await invoke("prep_pdfa", { docId: S.docId, title: S.filePath ? S.filePath.split(/[\\/]/).pop() : "Document" });
    await afterOp(out, "已做 PDF/A-2b 规则转换（含 sRGB ICC，非 ISO 认证，建议另存）");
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
  if (UI._preciseSearch && await UI._preciseSearch(q)) return;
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
$("#btn-save-as").onclick = openSaveAsBackstage;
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
initProStateBridge({ S, setStatus, openConfirmModal, refreshBytes, markDirty, invoke });
const proPanelCtx = { S, UI, invoke, $, setStatus, openModal, openConfirmModal, openDialog, saveDialog, refreshBytes, redrawAll, markDirty, scrollToPage };
initBookmarksPanel(proPanelCtx);
initAnnotReview(proPanelCtx);
initProEditTools({ ...proPanelCtx, pickRegion, openDialog, saveDialog });
initFormStudio(proPanelCtx);
initLayersAttachPanels(proPanelCtx);
initViewModes(proPanelCtx);
initPageOrganizer({ ...proPanelCtx, pickRegion });
initProCompareMeasure({ ...proPanelCtx, pickRegion });
initProOptimizeOcr({ ...proPanelCtx, pickRegion });
initConvertStudio({ ...proPanelCtx, pickRegion });
initProSignTools({ ...proPanelCtx, pickRegion });
initActionWizard({ ...proPanelCtx, pickRegion });
initRibbonProExtras({ ...proPanelCtx, switchPanel: (p) => { if (UI.switchPanel) UI.switchPanel(p); } });
async function openResultAsNewDoc(res, fallbackName = "剪贴板图片.pdf") {
  if (!res || !res.doc_id || !res.base64) return false;
  window.dispatchEvent(new CustomEvent("pdfstudio:doc-context-change"));
  const openEpoch = ++S._docViewEpoch;
  if (UI.docTabs) UI.docTabs.beforeOpenNew();
  try {
    S.sourceEncrypted = false;
    S._sessionUnlocked = false;
    S.docRev = 0;
    S.structUndoLen = 0;
    S.structRedoLen = 0;
    S.docId = res.doc_id;
    S.filePath = null;
    S._ofdSourcePath = null;
    S.viewScale = 1.0;
    S.docInfo = res.info;
    try { const pReady = await invoke("pdfium_ready"); if (openEpoch !== S._docViewEpoch) return false; S.pdfiumReady = pReady; } catch { S.pdfiumReady = false; }
    S.nativeRender = S.pdfiumReady;
    await loadDocument(res.base64, { reset: true });
    if (openEpoch !== S._docViewEpoch) return false;
    await syncDocState();
    if (openEpoch !== S._docViewEpoch) return false;
    $("#doc-info").textContent = `${S.numPages} 页`;
    markDirty(true);
    if (UI.docTabs) UI.docTabs.onDocumentOpened(fallbackName, res);
    setStatus(`已新建 PDF 文档标签（${fallbackName}，尚未保存到本地，可 Ctrl+Shift+S 另存）`);
    return true;
  } catch (e) {
    setStatus("新建 PDF 文档失败: " + e);
    return false;
  }
}
const docTabsCtl = initDocTabs({
  ...proPanelCtx,
  openPath,
  loadPdfBytes: (() => {
    let loadSeq = 0;
    return async (b64) => {
      const seq = ++loadSeq;
      const epoch = S._docViewEpoch;
      const pdf = await loadPdfDocBytes(b64);
      if (seq !== loadSeq || epoch !== S._docViewEpoch) { try { pdf.destroy(); } catch {} return false; }
      S._base64 = b64;
      const ok = await applyLoadedPdf(pdf, { reset: false, epoch });
      return ok !== false;
    };
  })(),
  updatePageLabel,
  updateUndoButtons,
  syncDocState,
  renderDocInfoPanel,
  updatePageInfoText: () => {
    const el = document.getElementById("doc-info");
    if (el) el.textContent = `${S.numPages} 页${S.docInfo && S.docInfo.title ? " · " + S.docInfo.title : ""}`;
  },
  refreshAllPanels: () => {
    try { if (UI.refreshPdfAnnots) UI.refreshPdfAnnots(); } catch {}
    try { refreshBookmarks(); } catch {}
    try { if (UI.refreshLayersPanel) UI.refreshLayersPanel(); } catch {}
    try { if (UI.refreshAttachPanel) UI.refreshAttachPanel(); } catch {}
    try { if (UI.formFillControl && UI.formFillControl.refreshFields) UI.formFillControl.refreshFields(); } catch {}
  },
  saveCurrent: () => doSave(false),
  resetWorkspaceToEmpty: () => { if (UI.resetWorkspaceToEmpty) UI.resetWorkspaceToEmpty(); },
});
if (window.__pdfStudioDebug) {
  window.__pdfStudioDebug.docTabs = docTabsCtl;
  window.__pdfStudioDebug.exportAnnotsCsv = (p) => UI.annotReviewActions?.exportCsv(p);
}
initProProductivity({ ...proPanelCtx, refreshBookmarks });
const reflowViewCtl = initReflowView({ S, invoke, setStatus });
UI.reflowView = reflowViewCtl;
const linksInspectCtl = initProLinksInspect({ ...proPanelCtx, pickRegion });
if (window.__pdfStudioDebug) {
  window.__pdfStudioDebug.exportAnnotsXlsx = (p) => UI.annotReviewActions?.exportXlsx(p);
  window.__pdfStudioDebug.reflowView = reflowViewCtl;
  window.__pdfStudioDebug.proLinks = linksInspectCtl;
}
const ttsCtl = initReadOutLoud({ S, invoke, setStatus });
UI.tts = ttsCtl;
const m13Ctl = initM13Tools({ ...proPanelCtx, openResultAsNewDoc });
initLinearizeWeb(proPanelCtx);
initLatexStudio({ ...proPanelCtx, pickRegion, afterOp, openPath });
initCustomShortcuts({
  ...proPanelCtx,
  openFile, doSave, openSaveAsBackstage, printDocument, undo, redo,
  closeActiveTab: () => docTabsCtl?.closeTab?.(S.docId),
});
if (window.__pdfStudioDebug) {
  window.__pdfStudioDebug.tts = ttsCtl;
  window.__pdfStudioDebug.m13 = m13Ctl;
}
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
  if (S.dirty || (UI.docTabs && UI.docTabs.hasAnyDirty && UI.docTabs.hasAnyDirty())) {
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

// Forward double-click / Open With invocations from a second process into this running window.
let pendingOpenForward = Promise.resolve();
listen("open-pdf-files", (event) => {
  const paths = Array.isArray(event.payload) ? event.payload.filter((x) => typeof x === "string" && x.length) : [];
  if (!paths.length) return;
  pendingOpenForward = pendingOpenForward.then(async () => {
    if (UI.docTabs) {
      for (const p of paths) { try { await openPath(p); } catch (e) { console.error("open forwarded file failed", e); } }
      if (paths.length > 1) setStatus(`已在文档标签栏中打开/切换到 ${paths.length} 个文件`);
      return;
    }
    const primary = paths[0];
    if (S.dirty) {
      const ok = await openConfirmModal({
        title: "当前文档有未保存更改",
        message: `双击打开「${primary.split(/[\\/]/).pop()}」将替换当前窗口中的文档，未保存的更改会丢失。可先取消并使用「另存为」。是否继续打开？`,
        buttons: [
          { label: "继续打开（放弃未保存更改）", value: "yes", primary: true },
          { label: "取消", value: null },
        ],
      });
      if (ok !== "yes") { setStatus("已取消打开外部文件，保留当前未保存文档"); return; }
    }
    await openPath(primary);
    if (paths.length > 1) {
      setStatus(`已打开 ${primary.split(/[\\/]/).pop()}（当前窗口为单文档视图，其余 ${paths.length - 1} 个文件请另行打开）`);
    }
  }).catch((e) => console.error("open-pdf-files handler failed", e));
}).catch(() => {});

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
  if (UI._renderCommentsList) { UI._renderCommentsList(); return; }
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
  if (UI._renderBookmarksTree) { UI._renderBookmarksTree(); return; }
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
    ind.style.left = (r.left - br.left + 13) + "px";
    ind.style.width = Math.max(10, r.width - 26) + "px";
  };
  const activateTab = (name) => {
    document.querySelectorAll(".rtab").forEach((t) => t.classList.toggle("active", t.dataset.tab === name));
    document.querySelectorAll(".rpanel").forEach((p) => p.classList.toggle("active", p.dataset.panel === name));
    requestAnimationFrame(rtabInd);
  };
  const bs = document.getElementById("backstage");
  const openBackstage = () => { hideTransientOverlays(); bs.classList.add("open"); document.querySelector(".rtab.file")?.classList.add("open"); };
  const closeBackstage = () => { bs.classList.remove("open"); document.querySelector(".rtab.file")?.classList.remove("open"); };
  Object.assign(UI, { activateTab, openBackstage, closeBackstage });

  document.querySelectorAll(".rtab").forEach((t) => {
    t.onclick = () => {
      if (t.dataset.tab === "file") openBackstage();
      else {
        const wasActive = t.classList.contains("active");
        const wasPeek = tabsBar.classList.contains("peek");
        closeBackstage();
        activateTab(t.dataset.tab);
        if (t.dataset.tab !== "annotfmt") UI.lastMainTab = t.dataset.tab;
        if (tabsBar.classList.contains("collapsed") && UI.showPeek) UI.showPeek(!(wasActive && wasPeek));
      }
    };
  });
  activateTab("home");
  requestAnimationFrame(rtabInd);
  window.addEventListener("resize", () => requestAnimationFrame(rtabInd));

  const tabsBar = document.getElementById("ribbon-tabs");
  document.getElementById("ribbon-toggle").onclick = () => { if (UI.toggleRibbon) UI.toggleRibbon(); };

  document.getElementById("fb-close").onclick = closeBackstage;
  document.getElementById("fb-open").onclick = () => { closeBackstage(); openFile(); };
  document.getElementById("fb-save").onclick = () => { closeBackstage(); doSave(false); };
  document.getElementById("fb-saveas").onclick = () => { closeBackstage(); doSave(true); };
  document.getElementById("fb-encrypt").onclick = () => { closeBackstage(); document.getElementById("btn-encrypt-save").click(); };
  document.getElementById("fb-export-text").onclick = () => { closeBackstage(); exportText(); };

  const switchPanel = (name) => {
    const lp = document.getElementById("leftpanel");
    if (lp) lp.classList.remove("closed");
    const sp = document.getElementById("btn-show-panel");
    if (sp) sp.style.display = "none";
    document.querySelectorAll(".pnav").forEach((x) => x.classList.toggle("active", x.dataset.panel === name));
    const map = { thumbs: "thumbs", bookmarks: "bookmarks-list", comments: "comments-list", layers: "layers-list", attach: "attach-list" };
    Object.entries(map).forEach(([k, id]) => {
      const el = document.getElementById(id);
      if (el) el.style.display = k === name ? "" : "none";
    });
    const shown = document.getElementById(map[name]);
    if (shown) { shown.style.animation = "none"; void shown.offsetWidth; shown.style.animation = ""; }
    if (name === "comments") refreshComments();
    if (name === "bookmarks") refreshBookmarks();
    if (name === "layers" && UI.refreshLayersPanel) UI.refreshLayersPanel();
    if (name === "attach" && UI.refreshAttachPanel) UI.refreshAttachPanel();
    const pt = document.querySelector("#leftpanel .phead-title");
    if (pt) pt.textContent = ({ thumbs: "页面", bookmarks: "书签", comments: "批注", layers: "图层", attach: "附件" })[name] || "导航";
  };
  document.querySelectorAll(".pnav").forEach((b) => { b.onclick = () => switchPanel(b.dataset.panel); });
  document.getElementById("btn-panel-thumbs").onclick = () => switchPanel("thumbs");
  document.getElementById("btn-panel-bookmarks").onclick = () => switchPanel("bookmarks");
  document.getElementById("btn-panel-comments").onclick = () => switchPanel("comments");
  UI.switchPanel = switchPanel;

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
    document.getElementById("btn-view-single")?.classList.toggle("active", mode === "single");
    document.getElementById("btn-view-continuous")?.classList.toggle("active", mode !== "single");
    document.getElementById("sb-view-single")?.classList.toggle("active", mode === "single");
    document.getElementById("sb-view-cont")?.classList.toggle("active", mode !== "single");
    if (mode === "single") scrollToPage(S.currentPage);
    updatePageLabel();
  };
  document.getElementById("btn-view-single").onclick = () => setMode("single");
  document.getElementById("btn-view-continuous").onclick = () => setMode("continuous");
  document.getElementById("btn-view-fitpage").onclick = fitPage;
  document.getElementById("btn-view-single-home").onclick = () => setMode("single");
  document.getElementById("btn-view-fitpage-home").onclick = fitPage;
  Object.assign(UI, { switchPanel, setMode, fitPage });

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
      const vp = (await S.pdf.getPage(S.currentPage)).getViewport({ scale: 1 });
      const b64 = await invoke("insert_blank_page", { docId: S.docId, position: pos, width: vp.width, height: vp.height });
      await afterOp(b64, "已插入空白页");
    } catch (e) {
      setStatus("插入空白页失败: " + e);
    }
  };

  document.getElementById("btn-export-text").onclick = () => exportText();
})();

/* ---- print / attachment / compare ---- */
function printDocument() {
  // Office 2024 behavior: Ctrl+P / Print button opens Backstage Print with preview & settings.
  openPrintBackstage();
}

async function executePrintJob(pageList = null, copies = 1) {
  if (!S.pdf) { setStatus("请先打开 PDF"); return false; }
  const pagesToRender = pageList && pageList.length
    ? pageList
    : Array.from({ length: S.numPages }, (_, i) => i + 1);
  const nCopies = Math.max(1, Math.min(99, Math.floor(Number(copies) || 1)));
  setStatus(`正在准备打印 ${pagesToRender.length} 页 × ${nCopies} 份…`);
  const root = document.createElement("div");
  root.id = "print-root";
  const dataUrls = [];
  for (const p of pagesToRender) {
    if (p < 1 || p > S.numPages) continue;
    const page = await S.pdf.getPage(p);
    const vp = page.getViewport({ scale: 2 });
    const c = document.createElement("canvas");
    c.width = Math.floor(vp.width);
    c.height = Math.floor(vp.height);
    await page.render({ canvasContext: c.getContext("2d"), viewport: vp }).promise;
    dataUrls.push(c.toDataURL("image/png"));
  }
  for (let n = 0; n < nCopies; n++) {
    for (const src of dataUrls) {
      const img = document.createElement("img");
      img.src = src;
      root.appendChild(img);
    }
  }
  document.body.appendChild(root);
  document.body.classList.add("printing");
  setStatus("已生成打印内容，打开系统打印对话框…");
  setTimeout(() => {
    try { window.print(); } catch (e) { setStatus("当前环境不支持打印对话框: " + e); }
    setTimeout(() => {
      document.body.classList.remove("printing");
      root.remove();
      setStatus("打印流程已结束");
    }, 500);
  }, 120);
  return true;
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
  if (UI.openProCompare) return UI.openProCompare();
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

document.getElementById("btn-print").onclick = () => printDocument();
document.getElementById("btn-attachment").onclick = attachFile;
document.getElementById("btn-compare").onclick = compareDocs;

/* ---- form field designer ---- */
async function addField(kind, presetRect = null) {
  if (!needDoc()) return;
  const defRect = presetRect || (kind === "checkbox" ? [72, 640, 16, 16] : [72, 660, 200, 24]);
  const v = await openModal({
    title: `新增${kind === "checkbox" ? "复选框" : "文本域"}表单域`,
    okText: "创建表单域",
    fields: [
      { key: "name", label: "字段名称", type: "text", span: 2, value: "", placeholder: "field_name", required: true },
      { key: "x", label: "左下角 X (pt)", type: "number", value: defRect[0], required: true },
      { key: "y", label: "左下角 Y (pt)", type: "number", value: defRect[1], required: true },
      { key: "w", label: "宽度 (pt)", type: "number", value: defRect[2], min: 4, required: true },
      { key: "h", label: "高度 (pt)", type: "number", value: defRect[3], min: 4, required: true },
    ],
    extraButtons: [{ label: "在画布上框选位置…", action: "pick" }],
  });
  if (v === null) return;
  if (v.__extra === "pick") {
    const picked = await pickRegion({ title: `框选${kind === "checkbox" ? "复选框" : "文本域"}位置与大小`, hint: "拖动框选字段区域，松开自动填入坐标", mode: "rect", extraLabel: "返回手动填写" });
    const rect = picked && picked.rects && picked.rects[0] ? picked.rects[0] : defRect;
    return addField(kind, rect);
  }
  if (!v.name || !v.name.trim()) { setStatus("字段名不能为空"); return; }
  const value = kind === "checkbox" ? "1" : "";
  try {
    const out = await invoke("add_form_field", {
      docId: S.docId, page: S.currentPage, name: v.name.trim(), kind,
      x: v.x, y: v.y, w: v.w, h: v.h, value,
    });
    await afterOp(out, `已添加${kind === "checkbox" ? "复选框" : "文本域"}：${v.name.trim()}`);
  } catch (e) {
    setStatus("新增字段失败: " + e);
  }
}
document.getElementById("btn-field-text").onclick = () => addField("text");
document.getElementById("btn-field-check").onclick = () => addField("checkbox");

/* ---- layer & batch ---- */
document.getElementById("btn-add-layer").onclick = async () => {
  if (!needDoc()) return;
  const v = await openModal({
    title: "新建图层 (OCG)",
    okText: "创建图层",
    fields: [
      { key: "name", label: "图层名称", type: "text", span: 2, value: "", placeholder: "如：水印层", required: true },
      { key: "text", label: "图层文字（可选）", type: "text", span: 2, value: "", placeholder: "留空则仅创建空图层；填写则写入图层文字" },
      { key: "gray", label: "文字灰度（0=黑，1=白）", type: "range", span: 2, value: 0.4, min: 0, max: 1, step: 0.05 },
    ],
  });
  if (!v || v.__extra) return;
  const name = (v.name || "").trim();
  const text = (v.text || "").trim();
  if (!name) { setStatus("图层名不能为空"); return; }
  try {
    let out;
    if (text) {
      out = await invoke("add_layer_text", {
        docId: S.docId, page: S.currentPage, text, name,
        fontSize: 48, gray: v.gray,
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
  const v = await openModal({
    title: `批量处理（已选 ${arr.length} 个文件）`,
    okText: "下一步：选择输出目录",
    fields: [
      { key: "op", label: "批量操作", type: "select", span: 2, value: "optimize", options: [
        { value: "optimize", label: "优化压缩 (optimize)" },
        { value: "watermark", label: "添加文字水印 (watermark)" },
        { value: "rotate90", label: "顺时针旋转 90° (rotate90)" },
        { value: "rotate180", label: "旋转 180° (rotate180)" },
      ] },
      { key: "text", label: "水印文字", type: "text", span: 2, value: "CONFIDENTIAL", required: true, visibleIf: (vals) => vals.op === "watermark" },
    ],
    validate: (vals) => (vals.op === "watermark" && !vals.text.trim()) ? "批量添加水印时必须填写水印文字" : null,
  });
  if (!v || v.__extra) return;
  const op = v.op;
  const text = op === "watermark" ? v.text.trim() : "";
  const dir = await openDialog({ directory: true });
  if (!dir) return;
  setStatus("批量处理中…");
  try {
    const outs = await invoke("batch_process", { files: arr, op, outDir: dir, text, delta: 90 });
    setStatus(`批量完成：${outs.length} 个文件 → ${dir}`);
  } catch (e) {
    setStatus("批量处理失败: " + e);
  }
};

/* ---- header/footer & portfolio ---- */
document.getElementById("btn-headerfooter").onclick = async () => {
  if (!needDoc()) return;
  const v = await openModal({
    title: "页眉、页脚与页码",
    okText: "应用到全部页面",
    fields: [
      { key: "header", label: "页眉文字", type: "text", span: 2, value: "", placeholder: "公司机密（可留空）" },
      { key: "footer", label: "页脚文字", type: "text", span: 2, value: "", placeholder: "第 X 页（可留空）" },
      { key: "pageNumbers", label: "添加自动页码编号", type: "checkbox", value: true },
    ],
  });
  if (!v || v.__extra) return;
  try {
    const out = await invoke("add_header_footer", {
      docId: S.docId,
      header: (v.header || "").trim(),
      footer: (v.footer || "").trim(),
      pageNumbers: !!v.pageNumbers,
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
  openEditTextForm({ x: 72, y: 700, w: 200, h: 24, text: "新文字", size: 12, gray: 0 });
};
async function openEditTextForm(def) {
  const v = await openModal({
    title: "编辑文字（覆盖写入）",
    okText: "写入文字",
    fields: [
      { key: "x", label: "X (pt)", type: "number", value: def.x, required: true },
      { key: "y", label: "Y (pt)", type: "number", value: def.y, required: true },
      { key: "w", label: "宽度 (pt)", type: "number", value: def.w, min: 4, required: true },
      { key: "h", label: "高度 (pt)", type: "number", value: def.h, min: 4, required: true },
      { key: "text", label: "新文字内容", type: "textarea", span: 2, value: def.text, required: true },
      { key: "size", label: "字号", type: "number", value: def.size, min: 4, max: 200, required: true },
      { key: "gray", label: "颜色灰度（0 黑 ~ 1 白）", type: "range", value: def.gray, min: 0, max: 1, step: 0.05 },
    ],
    extraButtons: [{ label: "在画布上框选区域…", action: "pick" }],
  });
  if (v === null) return;
  if (v.__extra === "pick") {
    const picked = await pickRegion({ title: "框选要覆盖写入文字的矩形区域", hint: "框选区域后可继续微调坐标与文字", mode: "rect", extraLabel: "返回编辑文字" });
    const r = picked && picked.rects && picked.rects[0] ? picked.rects[0] : [def.x, def.y, def.w, def.h];
    return openEditTextForm({ ...def, x: r[0], y: r[1], w: r[2], h: r[3], text: v.text || def.text, size: v.size || def.size, gray: isNaN(v.gray) ? def.gray : v.gray });
  }
  if (!v.text || !v.text.trim()) { setStatus("文字不能为空"); return; }
  try {
    const out = await invoke("edit_text", { docId: S.docId, page: S.currentPage, x: v.x, y: v.y, w: v.w, h: v.h, text: v.text.trim(), fontSize: v.size || 12, gray: v.gray });
    await afterOp(out, "已编辑文字");
  } catch (e) { setStatus("编辑文字失败: " + e); }
}

document.getElementById("btn-add-text").onclick = async () => {
  if (!needDoc()) return;
  openAddTextForm({ x: 72, y: 600, text: "", size: 12, gray: 0 });
};
async function openAddTextForm(def) {
  const v = await openModal({
    title: "在页面上插入文字",
    okText: "插入文字",
    fields: [
      { key: "text", label: "文字内容", type: "textarea", span: 2, value: def.text, placeholder: "输入要插入的文字", required: true },
      { key: "size", label: "字号 (pt)", type: "number", value: def.size, min: 4, max: 200, required: true },
      { key: "gray", label: "颜色灰度（0 黑 ~ 1 白）", type: "range", value: def.gray, min: 0, max: 1, step: 0.05 },
      { key: "x", label: "位置 X (pt，左下原点)", type: "number", value: def.x, required: true },
      { key: "y", label: "位置 Y (pt，向上为正)", type: "number", value: def.y, required: true },
    ],
    extraButtons: [{ label: "在画布上点选位置…", action: "point" }],
  });
  if (v === null) return;
  if (v.__extra === "point") {
    const picked = await pickRegion({ title: "在页面上点击插入位置", hint: "单击页面任意位置作为文字起点（左下角），Esc 取消", mode: "point" });
    const pt = picked && picked.point ? picked.point : [def.x, def.y];
    return openAddTextForm({ ...def, x: pt[0], y: pt[1], text: v.text, size: v.size || 12, gray: isNaN(v.gray) ? 0 : v.gray });
  }
  try {
    const out = await invoke("add_text_content", { docId: S.docId, page: S.currentPage, x: v.x, y: v.y, text: v.text.trim(), fontSize: v.size || 12, gray: v.gray });
    await afterOp(out, "已插入文字");
  } catch (e) { setStatus("插入文字失败: " + e); }
}

document.getElementById("btn-whiteout").onclick = async () => {
  if (!needDoc()) return;
  openWhiteoutForm({ x: 72, y: 700, w: 200, h: 24, gray: 1 });
};
async function openWhiteoutForm(def) {
  const v = await openModal({
    title: "白块遮盖区域",
    okText: "应用遮盖",
    fields: [
      { key: "x", label: "X (pt)", type: "number", value: def.x, required: true },
      { key: "y", label: "Y (pt)", type: "number", value: def.y, required: true },
      { key: "w", label: "宽度 (pt)", type: "number", value: def.w, min: 1, required: true },
      { key: "h", label: "高度 (pt)", type: "number", value: def.h, min: 1, required: true },
      { key: "gray", label: "遮盖灰度（1 纯白 ~ 0 纯黑）", type: "range", span: 2, value: def.gray, min: 0, max: 1, step: 0.05 },
    ],
    extraButtons: [{ label: "在画布上框选区域…", action: "pick" }],
  });
  if (v === null) return;
  if (v.__extra === "pick") {
    const picked = await pickRegion({ title: "框选要遮盖的区域", hint: "松开鼠标后自动填入遮盖区域", mode: "rect", extraLabel: "返回手动填写" });
    const r = picked && picked.rects && picked.rects[0] ? picked.rects[0] : [def.x, def.y, def.w, def.h];
    return openWhiteoutForm({ ...def, x: r[0], y: r[1], w: r[2], h: r[3], gray: isNaN(v.gray) ? 1 : v.gray });
  }
  try {
    const out = await invoke("whiteout", { docId: S.docId, page: S.currentPage, x: v.x, y: v.y, w: v.w, h: v.h, gray: v.gray });
    await afterOp(out, "已添加遮盖块");
  } catch (e) { setStatus("白块失败: " + e); }
}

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
  openVisibleSignForm({ text: "", x: null, y: 80, size: 18 });
};
async function openVisibleSignForm(def) {
  const vp1 = (await S.pdf.getPage(S.currentPage)).getViewport({ scale: 1 });
  const dx = def.x != null ? def.x : Math.round(vp1.width * 0.55);
  const v = await openModal({
    title: "添加可见签名",
    okText: "写入签名",
    fields: [
      { key: "text", label: "签名文字", type: "text", span: 2, value: def.text, placeholder: "输入签名或姓名", required: true },
      { key: "size", label: "签名文字字号", type: "number", value: def.size, min: 6, max: 72, required: true },
      { key: "x", label: "位置 X (pt)", type: "number", value: dx, required: true },
      { key: "y", label: "位置 Y (pt)", type: "number", value: def.y, required: true },
    ],
    extraButtons: [{ label: "在画布上点选签名位置…", action: "point" }],
  });
  if (v === null) return;
  if (v.__extra === "point") {
    const picked = await pickRegion({ title: "点击选择签名放置位置", hint: "单击页面任意位置放置签名，Esc 取消", mode: "point" });
    const pt = picked && picked.point ? picked.point : [dx, def.y];
    return openVisibleSignForm({ ...def, text: v.text, size: v.size || 18, x: pt[0], y: pt[1] });
  }
  if (!v.text || !v.text.trim()) return;
  try {
    const out = await invoke("add_text_content", { docId: S.docId, page: S.currentPage, x: v.x, y: v.y, text: v.text.trim(), fontSize: v.size || 18, gray: 0.1 });
    await afterOp(out, "已添加可见签名: " + v.text.trim());
  } catch (e) { setStatus("签名失败: " + e); }
};

/* ---- theme / keyboard shortcuts / context menu ---- */
(function themeShortcutsCtx() {
  applyOfficeTheme(getSavedOfficeTheme());
  document.getElementById("btn-theme").onclick = () => cycleOfficeTheme();

  window.addEventListener("keydown", (e) => {
    const meta = e.ctrlKey || e.metaKey;
    const tag = (document.activeElement && document.activeElement.tagName) || "";
    const inField = /^(INPUT|TEXTAREA|SELECT)$/.test(tag) || (document.activeElement && document.activeElement.isContentEditable);
    const modalOpen = !document.getElementById("text-modal").classList.contains("hidden");
    const confirmOpen = !document.getElementById("confirm-modal").classList.contains("hidden");
    const frOpen = !!document.getElementById("fr-preview-modal");
    const otherModalOpen = !!document.querySelector(".pcm-modal:not(.hidden), .awm-modal:not(.hidden), .ocrm-modal:not(.hidden), .psm-modal:not(.hidden), #page-organizer-modal:not(.hidden), #fd-detect-modal, #hotfolder-modal, #link-manager-modal");
    const anyDialogOpen = modalOpen || confirmOpen || frOpen || otherModalOpen;
    const bsOpen = document.getElementById("backstage").classList.contains("open");

    if (meta && e.key === "F1") { e.preventDefault(); if (UI.toggleRibbon) UI.toggleRibbon(); return; }
    if (meta && e.key.toLowerCase() === "o") { e.preventDefault(); if (!anyDialogOpen) openFile(); return; }
    if (meta && e.key.toLowerCase() === "s") { e.preventDefault(); if (!anyDialogOpen) { if (e.shiftKey) openSaveAsBackstage(); else doSave(false); } return; }
    if (e.key === "F12" && !anyDialogOpen) { e.preventDefault(); openSaveAsBackstage(); return; }
    if (meta && e.key.toLowerCase() === "p") { e.preventDefault(); if (!anyDialogOpen) printDocument(); return; }
    if (meta && e.key.toLowerCase() === "f") {
      e.preventDefault();
      if (anyDialogOpen) return;
      if (UI.ensureFullRibbon) UI.ensureFullRibbon();
      if (UI.activateTab) UI.activateTab("home");
      const s = document.getElementById("search");
      s.focus();
      s.select();
      return;
    }

    if (e.key === "Escape") {
      if (UI.handleEscape && UI.handleEscape()) { e.preventDefault(); return; }
      if (modalOpen) { e.preventDefault(); document.getElementById("text-cancel").click(); return; }
      if (bsOpen) { e.preventDefault(); closeBackstageHelper(); return; }
      if (S.tool !== "none" || document.querySelector(".textedit-layer")) {
        e.preventDefault();
        document.querySelector('#annotbar .tool[data-tool="none"]')?.click();
        document.querySelectorAll(".textedit-layer").forEach((el) => el.remove());
        setStatus("已退出编辑工具，返回选择模式");
      }
      return;
    }

    if (meta && !anyDialogOpen && !inField && !bsOpen) {
      const k = e.key.toLowerCase();
      if (k === "z" && !e.shiftKey) { e.preventDefault(); undo(); return; }
      if ((k === "z" && e.shiftKey) || k === "y") { e.preventDefault(); redo(); return; }
    }

    if (inField || anyDialogOpen || bsOpen || e.altKey || meta) return;
    if (e.key === "+" || e.key === "=") { setScale(S.viewScale * 1.15); }
    else if (e.key === "-") { setScale(S.viewScale / 1.15); }
    else if (e.key === "ArrowRight" || e.key === "PageDown") { if (S.pdf) scrollToPage(Math.min(S.numPages, S.currentPage + 1)); }
    else if (e.key === "ArrowLeft" || e.key === "PageUp") { if (S.pdf) scrollToPage(Math.max(1, S.currentPage - 1)); }
  });

  const menu = document.getElementById("ctxmenu");
  let ctxSearchRow = null, ctxSearchInput = null;
  function resetCtxSearch() {
    if (ctxSearchInput) ctxSearchInput.value = "";
    for (const ch of menu.children) {
      if (ch === ctxSearchRow) continue;
      ch.style.display = "";
    }
  }
  function ensureCtxSearch() {
    if (!ctxSearchRow) {
      ctxSearchRow = document.createElement("div");
      ctxSearchRow.className = "ctx-search-row";
      ctxSearchRow.innerHTML = '<svg class="ic" viewBox="0 0 24 24"><circle cx="10.5" cy="10.5" r="6"/><path d="M15 15l5 5"/></svg><input type="text" class="ctx-search-inp" placeholder="搜索菜单" aria-label="搜索菜单" />';
      ctxSearchInput = ctxSearchRow.querySelector("input");
      ctxSearchInput.addEventListener("input", () => {
        const q = ctxSearchInput.value.trim().toLowerCase();
        for (const ch of menu.children) {
          if (ch === ctxSearchRow) continue;
          if (ch.tagName === "BUTTON") ch.style.display = !q || ch.textContent.toLowerCase().includes(q) ? "" : "none";
          else ch.style.display = q ? "none" : "";
        }
      });
      ctxSearchInput.addEventListener("keydown", (e) => { if (e.key === "Escape") { e.preventDefault(); hideMenu(); } else if (e.key === "Enter") { const first = [...menu.querySelectorAll("button")].find((b) => b.style.display !== "none"); if (first) { e.preventDefault(); e.stopPropagation(); first.click(); } } });
    }
    menu.prepend(ctxSearchRow);
    resetCtxSearch();
  }
  const hideMenu = () => { menu.classList.remove("open"); resetCtxSearch(); };
  document.addEventListener("click", (ev) => { if (!menu.contains(ev.target)) hideMenu(); });
  window.addEventListener("blur", hideMenu);
  const mkItem = (label, fn, icon, kbd) => {
    const b = document.createElement("button");
    if (icon) b.innerHTML = `<span class="mi-ic"><svg class="ic"><use href="#i-${icon}"/></svg></span>`;
    const sp = document.createElement("span");
    sp.className = "mi-label";
    sp.textContent = label;
    b.appendChild(sp);
    if (kbd) { const k = document.createElement("span"); k.className = "mi-kbd"; k.textContent = kbd; b.appendChild(k); }
    b.onclick = (ev) => { ev.stopPropagation(); hideMenu(); fn(); };
    return b;
  };
  const addSep = () => { const s = document.createElement("div"); s.className = "sep"; menu.appendChild(s); };
  const showMenuAt = (x, y) => {
    hideTransientOverlays();
    menu.classList.add("open");
    if (menu.querySelectorAll("button").length >= 8) ensureCtxSearch();
    else { resetCtxSearch(); if (ctxSearchRow) ctxSearchRow.style.display = "none"; }
    if (ctxSearchRow && menu.querySelectorAll("button").length >= 8) ctxSearchRow.style.display = "flex";
    const mw = menu.offsetWidth || 236;
    const mh = menu.offsetHeight || 300;
    menu.style.left = Math.max(6, Math.min(x, window.innerWidth - mw - 8)) + "px";
    menu.style.top = Math.max(6, Math.min(y, window.innerHeight - mh - 8)) + "px";
  };
  document.getElementById("viewer-wrap").addEventListener("contextmenu", (e) => {
    if (!S.pdf) return;
    e.preventDefault();
    menu.innerHTML = "";
    menu.appendChild(mkItem("选择工具（退出批注模式）", () => document.querySelector('#annotbar .tool[data-tool="none"]')?.click(), "cursor", "Esc"));
    menu.appendChild(mkItem("高亮批注", () => document.querySelector('#annotbar .tool[data-tool="highlight"]')?.click(), "marker"));
    menu.appendChild(mkItem("复制本页文本", () => document.getElementById("btn-copytext")?.click(), "text"));
    addSep();
    menu.appendChild(mkItem("向右旋转 90°", () => doRotate(90), "rotate-cw"));
    menu.appendChild(mkItem("向左旋转 90°", () => doRotate(-90), "rotate-ccw"));
    menu.appendChild(mkItem("删除本页", () => doDeletePage(), "trash"));
    menu.appendChild(mkItem("提取页面为新 PDF…", () => doExtract(), "export"));
    addSep();
    menu.appendChild(mkItem("适应页宽", () => fitWidth(), "fit"));
    menu.appendChild(mkItem("另存为…", () => openSaveAsBackstage(), "saveas", "Ctrl+Shift+S"));
    menu.appendChild(mkItem("打印…", () => printDocument(), "print", "Ctrl+P"));
    showMenuAt(e.clientX, e.clientY);
  });
  // Expose context-menu primitives so Ribbon/QAT/status-bar right-click menus share the same Fluent menu.
  Object.assign(UI, { ctxMenuEl: menu, ctxAddItem: mkItem, ctxAddSep: addSep, ctxShowAt: showMenuAt, ctxHide: hideMenu });
  function closeBackstageHelper() { if (UI.closeBackstage) UI.closeBackstage(); else document.getElementById("backstage").classList.remove("open"); }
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
        if (await refreshBytes(b64)) {
          markDirty(true);
          setStatus("已原地替换文本（尝试同段落重排）");
          setTimeout(() => enterTextEdit(), 350);
        }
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
          if (await refreshBytes(out)) {
            markDirty(true);
            setStatus("已替换图片: " + im.name);
          }
        } else {
          const mv = await openModal({ title: `移动图片 ${im.name}：输入 dx,dy`, value: "10,10" });
          if (mv === null) return;
          const p = mv.split(",").map((x) => Number(x.trim()));
          if (p.length < 2 || p.some(isNaN)) { setStatus("格式 dx,dy"); return; }
          const out = await invoke("move_image", { docId: S.docId, page: S.currentPage, index: im.index, dx: p[0], dy: p[1] });
          if (await refreshBytes(out)) {
            markDirty(true);
            setStatus("已移动图片");
          }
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
      const cmdRes = await openModal({
        title: `图形与表格编辑（${sh.kind}）`,
        okText: "执行操作",
        fields: [
          { key: "action", label: "操作类型", type: "select", span: 2, value: "delete", options: [
            { value: "delete", label: "删除该线条 / 图形" },
            { value: "recolor", label: "修改线条颜色" },
            { value: "move", label: "平移位置 (dx, dy)" },
          ] },
          { key: "color", label: "新颜色", type: "color", span: 2, value: "#c42b1c", visibleIf: (vals) => vals.action === "recolor" },
          { key: "dx", label: "水平位移 dx (pt)", type: "number", value: 10, visibleIf: (vals) => vals.action === "move" },
          { key: "dy", label: "垂直位移 dy (pt)", type: "number", value: 10, visibleIf: (vals) => vals.action === "move" },
        ],
      });
      if (cmdRes === null) return;
      const c = cmdRes.action;
      try {
        let out;
        if (c === "delete") {
          out = await invoke("delete_shape", { docId: S.docId, page: S.currentPage, index: sh.index });
        } else if (c === "recolor") {
          const rgb = hexToRgb01(hexToRgbHexNorm(cmdRes.color));
          out = await invoke("recolor_shape", { docId: S.docId, page: S.currentPage, index: sh.index, r: rgb[0], g: rgb[1], b: rgb[2] });
        } else if (c === "move") {
          out = await invoke("move_shape", { docId: S.docId, page: S.currentPage, index: sh.index, dx: cmdRes.dx || 0, dy: cmdRes.dy || 0 });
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
        if (await refreshBytes(b64)) {
          markDirty(true);
          setStatus("已重排该行（按列宽自动换行）");
          setTimeout(() => enterReflow(), 350);
        }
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
    if (document.getElementById("backstage")?.classList.contains("open") || !document.getElementById("text-modal")?.classList.contains("hidden") || !document.getElementById("confirm-modal")?.classList.contains("hidden")) return;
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

  // Arrow-key navigation on ribbon tabs bar (Alt keytips handled by Office 2024 layer)
  const tabsBar = document.getElementById("ribbon-tabs");
  tabsBar.addEventListener("keydown", (e) => {
    const tabs = [...tabsBar.querySelectorAll(".rtab")].filter((t) => t.style.display !== "none");
    const idx = tabs.indexOf(document.activeElement);
    if (idx < 0) return;
    if (e.key === "ArrowRight") { e.preventDefault(); tabs[(idx + 1) % tabs.length].focus(); }
    else if (e.key === "ArrowLeft") { e.preventDefault(); tabs[(idx - 1 + tabs.length) % tabs.length].focus(); }
  });
})();

/* ============================================================
   Microsoft Office 2024 — themes, recent files, backstage pages
   (Top-level function declarations are hoisted for early callers.)
   ============================================================ */
function getSavedOfficeTheme() {
  const m = localStorage.getItem("pdfstudio-office-theme");
  if (["colorful", "white", "dark", "black", "system"].includes(m)) return m;
  return localStorage.getItem("pdfstudio-theme") === "dark" ? "dark" : "colorful";
}
function effectiveOfficeTheme(mode) {
  if (mode === "system") {
    return window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "colorful";
  }
  return mode;
}
function applyOfficeTheme(mode) {
  const m = ["colorful", "white", "dark", "black", "system"].includes(mode) ? mode : "colorful";
  const eff = effectiveOfficeTheme(m);
  document.body.dataset.officeTheme = eff;
  document.body.classList.toggle("dark", eff === "dark" || eff === "black");
  localStorage.setItem("pdfstudio-office-theme", m);
  localStorage.setItem("pdfstudio-theme", (eff === "colorful" || eff === "white") ? "light" : "dark");
  document.querySelectorAll("[data-theme-opt]").forEach((b) => b.classList.toggle("active", b.dataset.themeOpt === m));
  document.querySelectorAll("[data-theme-chip]").forEach((b) => b.classList.toggle("active", b.dataset.themeChip === eff));
}
function cycleOfficeTheme() {
  const order = ["colorful", "dark", "black"];
  const cur = document.body.dataset.officeTheme || "colorful";
  const next = order[(Math.max(0, order.indexOf(cur)) + 1) % order.length];
  applyOfficeTheme(next);
  const names = { colorful: "彩色（浅色）", dark: "深灰色", black: "黑色" };
  setStatus("Office 主题已切换为：" + names[next]);
}

function getRecent() {
  try {
    const arr = JSON.parse(localStorage.getItem("pdfstudio-recent") || "[]");
    return Array.isArray(arr) ? arr.filter((x) => x && x.path) : [];
  } catch { return []; }
}
function recordRecent(path) {
  if (!path) return;
  try {
    const name = path.split(/[\\/]/).pop();
    const rest = getRecent().filter((x) => x.path !== path);
    rest.unshift({ path, name, time: Date.now() });
    localStorage.setItem("pdfstudio-recent", JSON.stringify(rest.slice(0, 10)));
  } catch { /* storage full or disabled */ }
}
function getPinnedRecents() {
  try { return JSON.parse(localStorage.getItem("pdfstudio-pinned-recents") || "[]"); } catch { return []; }
}
function togglePinnedRecent(path) {
  const cur = getPinnedRecents();
  const next = cur.includes(path) ? cur.filter((p) => p !== path) : [path, ...cur];
  try { localStorage.setItem("pdfstudio-pinned-recents", JSON.stringify(next)); } catch {}
  renderRecents();
}
function formatRecentLocation(path) {
  const norm = String(path || "").replace(/\//g, "\\");
  const idx = norm.lastIndexOf("\\");
  const dir = idx >= 0 ? norm.slice(0, idx) : "";
  const parts = dir.split("\\").filter(Boolean).filter((x) => !/^[A-Za-z]:$/.test(x));
  const friendly = parts.filter((x) => x.toLowerCase() !== "users").map((x) => x === "Desktop" ? "桌面" : x === "Documents" ? "文档" : x);
  // Drop leading account name folder when present after dropping "Users"
  if (friendly.length > 1 && !["桌面", "文档", "下载", "Qoder", "WorkBuddy"].includes(friendly[0])) friendly.shift();
  const out = friendly.slice(-4);
  return out.length ? out.join(" » ") : "此电脑";
}
function renderRecentListInto(list, items, pinned) {
  if (!list) return;
  list.innerHTML = "";
  if (!items.length) {
    const empty = document.createElement("div");
    empty.className = "pempty";
    empty.textContent = "暂无最近打开的文档。点击「浏览此电脑」打开你的第一个 PDF。";
    list.appendChild(empty);
    return;
  }
  const fmtTime = (t) => {
    if (!t) return "";
    const d = new Date(t);
    const now = new Date();
    const sameDay = d.toDateString() === now.toDateString();
    const hm = `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
    if (sameDay) return hm;
    return `${d.getMonth() + 1}月${d.getDate()}日`;
  };
  items.forEach((it) => {
    const row = document.createElement("div");
    row.className = "recent-item";
    row.setAttribute("role", "button");
    row.tabIndex = 0;
    row.setAttribute("aria-label", `打开 ${it.name || it.path}`);
    row.innerHTML = '<span class="recent-ic"><svg class="ic"><use href="#i-filepdf"/></svg></span>';
    const meta = document.createElement("span");
    meta.className = "recent-meta";
    const nm = document.createElement("span"); nm.className = "recent-name"; nm.textContent = it.name || it.path.split(/[\\/]/).pop();
    const pth = document.createElement("span"); pth.className = "recent-path"; pth.textContent = formatRecentLocation(it.path);
    meta.appendChild(nm); meta.appendChild(pth);
    const tm = document.createElement("span"); tm.className = "recent-time"; tm.textContent = fmtTime(it.time);
    row.appendChild(meta); row.appendChild(tm);
    const pinBtn = document.createElement("button");
    pinBtn.type = "button";
    const isPinned = pinned.includes(it.path);
    pinBtn.className = "recent-pin-btn" + (isPinned ? " pinned" : "");
    pinBtn.title = isPinned ? "取消固定" : "固定到列表顶部";
    pinBtn.innerHTML = '<svg class="ic"><use href="#i-pin"/></svg>';
    pinBtn.onclick = (ev) => { ev.stopPropagation(); togglePinnedRecent(it.path); };
    row.appendChild(pinBtn);
    row.onclick = () => { UI.closeBackstage && UI.closeBackstage(); openPath(it.path); };
    row.onkeydown = (ev) => {
      if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); row.click(); }
    };
    list.appendChild(row);
  });
}
function renderRecents() {
  const all = getRecent();
  const pinned = getPinnedRecents();
  const tab = UI.recentTab || "recent";
  const sorted = tab === "pinned"
    ? pinned.map((p) => all.find((x) => x.path === p) || { path: p, name: p.split(/[\\/]/).pop(), time: 0 })
    : all;
  document.querySelectorAll("#bs-tab-recent, #bs-tab-pinned").forEach((b) => {
    b.classList.toggle("active", (b.dataset.rtab || "recent") === tab);
  });
  renderRecentListInto(document.getElementById("bs-recent-list"), sorted, pinned);
  renderRecentListInto(document.getElementById("bs-open-recent-list"), all, pinned);

  const chips = document.getElementById("empty-recents");
  if (chips) {
    chips.innerHTML = "";
    all.slice(0, 4).forEach((it) => {
      const c = document.createElement("button");
      c.type = "button";
      c.className = "recent-chip";
      c.title = it.path;
      c.innerHTML = '<svg class="ic" style="width:13px;height:13px"><use href="#i-clock"/></svg><span></span>';
      c.querySelector("span").textContent = it.name || it.path;
      c.onclick = () => openPath(it.path);
      chips.appendChild(c);
    });
  }
}

function renderDocInfoPanel() {
  const box = document.getElementById("bs-info");
  if (!box) return;
  box.innerHTML = "";
  const info = S.docInfo || {};
  const props = [
    ["文件名", S.filePath ? S.filePath.split(/[\\/]/).pop() : "未打开文档"],
    ["位置", S.filePath || "—"],
    ["页数", S.numPages ? `${S.numPages} 页` : "—"],
    ["标题", info.title || "（无）"],
    ["作者", info.author || "（无）"],
    ["加密状态", S.docId ? (info.encrypted ? "已加密" : "未加密") : "—"],
  ];
  const grid = document.createElement("div");
  grid.className = "info-props";
  props.forEach(([k, v]) => {
    const row = document.createElement("div");
    row.className = "ip-row";
    const kd = document.createElement("span"); kd.className = "ip-k"; kd.textContent = k;
    const vd = document.createElement("span"); vd.className = "ip-v"; vd.textContent = String(v);
    row.appendChild(kd); row.appendChild(vd);
    grid.appendChild(row);
  });
  box.appendChild(grid);
}

/* ============================================================
   Office 2024 interaction layer (Alt+Q search, KeyTips, ribbon modes)
   ============================================================ */
(function office2024Layer() {
  const tabsBar = document.getElementById("ribbon-tabs");
  const ribbonBody = document.getElementById("ribbon-body");
  const ctxTab = document.getElementById("ctx-tab");
  let lastMainTab = "home";

  /* ---------- Ribbon display modes & peek (exact natural-height FLIP, no max-height dead zone) ---------- */
  const rbIsOpenVisual = () => !tabsBar.classList.contains("collapsed") || tabsBar.classList.contains("peek");
  const rbNaturalHeight = () => {
    const savedTf = ribbonBody.style.transition;
    const savedMh = ribbonBody.style.maxHeight;
    ribbonBody.style.transition = "none";
    ribbonBody.style.maxHeight = "none";
    const h = ribbonBody.getBoundingClientRect().height;
    ribbonBody.style.maxHeight = savedMh;
    void ribbonBody.offsetHeight;
    ribbonBody.style.transition = savedTf;
    return h;
  };
  let rbAnimToken = 0;
  let rbSettleTimer = null;
  const scheduleRbOpenSettle = (token) => {
    clearTimeout(rbSettleTimer);
    rbSettleTimer = setTimeout(() => {
      if (token === rbAnimToken && rbIsOpenVisual()) ribbonBody.style.maxHeight = "none";
    }, 230);
  };
  const rbAnimateTo = (targetH) => {
    const token = ++rbAnimToken;
    clearTimeout(rbSettleTimer);
    const startH = ribbonBody.getBoundingClientRect().height;
    if (Math.abs(startH - targetH) < 0.5) {
      ribbonBody.style.maxHeight = rbIsOpenVisual() ? "none" : "0px";
      return;
    }
    ribbonBody.style.transition = "none";
    ribbonBody.style.maxHeight = startH + "px";
    void ribbonBody.offsetHeight;
    ribbonBody.style.transition = "";
    requestAnimationFrame(() => {
      if (token !== rbAnimToken) return;
      ribbonBody.style.maxHeight = targetH + "px";
      if (targetH > 0) scheduleRbOpenSettle(token);
    });
  };
  const applyRibbonHeight = () => {
    if (motionReduced()) {
      rbAnimToken++;
      clearTimeout(rbSettleTimer);
      ribbonBody.style.transition = "none";
      ribbonBody.style.maxHeight = rbIsOpenVisual() ? "none" : "0px";
      void ribbonBody.offsetHeight;
      ribbonBody.style.transition = "";
      return;
    }
    const target = rbIsOpenVisual() ? rbNaturalHeight() : 0;
    rbAnimateTo(target);
  };
  const setPeek = (on) => {
    if (!tabsBar.classList.contains("collapsed")) on = false;
    const wasPeek = tabsBar.classList.contains("peek");
    if (wasPeek === on) return;
    ribbonBody.style.top = "";
    tabsBar.classList.toggle("peek", on);
    applyRibbonHeight();
  };
  const applyRibbonMode = (mode, persist = true) => {
    if (!["full", "tabs", "auto"].includes(mode)) mode = "full";
    UI.ribbonMode = mode;
    tabsBar.classList.toggle("collapsed", mode !== "full");
    tabsBar.classList.remove("peek");
    ribbonBody.style.top = "";
    document.getElementById("ribbon-toggle").setAttribute("aria-expanded", mode === "full" ? "true" : "false");
    document.querySelectorAll("#ribbon-display-menu [data-rmode]").forEach((b) => {
      const on = b.dataset.rmode === mode;
      b.classList.toggle("active", on);
      const chk = b.querySelector(".mi-check");
      if (chk) chk.textContent = on ? "✓" : "";
    });
    document.querySelectorAll("[data-rmode-opt]").forEach((b) => b.classList.toggle("active", b.dataset.rmodeOpt === (mode === "full" ? "full" : "tabs")));
    applyRibbonHeight();
    if (persist) { try { localStorage.setItem("pdfstudio-ribbon-mode", mode); } catch {} }
  };
  UI.showPeek = setPeek;
  UI.toggleRibbon = () => applyRibbonMode(tabsBar.classList.contains("collapsed") ? "full" : "tabs");
  UI.ensureFullRibbon = () => { if (tabsBar.classList.contains("collapsed")) applyRibbonMode("full"); };
  UI.refreshRibbonHeight = applyRibbonHeight;
  UI.applyRibbonMode = applyRibbonMode;
  document.getElementById("ribbon-toggle").addEventListener("click", () => {});

  applyRibbonMode(localStorage.getItem("pdfstudio-ribbon-mode") || "full", false);

  tabsBar.addEventListener("dblclick", (e) => {
    if (e.target.closest(".rtab") && e.target.dataset?.tab !== "file" && !e.target.classList.contains("file")) UI.toggleRibbon();
  });
  document.getElementById("workspace").addEventListener("mousedown", () => { if (tabsBar.classList.contains("collapsed")) setPeek(false); });
  document.addEventListener("pointerdown", (e) => {
    if (!tabsBar.classList.contains("collapsed") || !tabsBar.classList.contains("peek")) return;
    const t = e.target;
    if (!(t instanceof Element)) return;
    if (ribbonBody.contains(t) || tabsBar.contains(t)) return;
    if (t.closest("#split-menu, #simp-group-menu, #rgroup-menu, #ribbon-display-menu, #tab-export-menu, .fluent-dropdown, .modal-card")) return;
    setPeek(false);
  }, true);
  document.addEventListener("click", (e) => {
    if (!tabsBar.classList.contains("collapsed") || !tabsBar.classList.contains("peek")) return;
    const t = e.target;
    if (!(t instanceof Element)) return;
    if (t.closest(".rb-caret, #ribbon-display-btn")) return;
    const inRibbonCmd = ribbonBody.contains(t) && !!t.closest("button.rbig, button.rsm, button.tool, .swatch");
    const inRibbonMenu = !!t.closest("#split-menu button, #simp-group-menu button, #rgroup-menu button");
    if (inRibbonCmd || inRibbonMenu) requestAnimationFrame(() => setPeek(false));
  }, true);
  ribbonBody.addEventListener("change", (e) => {
    if (tabsBar.classList.contains("collapsed") && tabsBar.classList.contains("peek") && e.target.closest("select, input")) setPeek(false);
  }, true);

  // Auto-hide hover preview
  let autoTimer = null;
  [tabsBar, ribbonBody].forEach((el) => {
    el.addEventListener("mouseenter", () => {
      if (UI.ribbonMode === "auto") { clearTimeout(autoTimer); setPeek(true); }
    });
    el.addEventListener("mouseleave", (e) => {
      if (UI.ribbonMode !== "auto") return;
      const rt = e.relatedTarget;
      if (rt && (tabsBar.contains(rt) || ribbonBody.contains(rt))) return;
      clearTimeout(autoTimer);
      autoTimer = setTimeout(() => {
        const modalOpen = !document.getElementById("text-modal").classList.contains("hidden");
        if (UI.ribbonMode === "auto" && !modalOpen) setPeek(false);
      }, 420);
    });
  });

  /* ---------- Ribbon Display Options menu ---------- */
  const dMenu = document.getElementById("ribbon-display-menu");
  const dBtn = document.getElementById("ribbon-display-btn");
  const openDisplayMenu = (x, y) => {
    dMenu.classList.add("open");
    dBtn.classList.add("active");
    dBtn.setAttribute("aria-expanded", "true");
    const mw = dMenu.offsetWidth || 240;
    const mh = dMenu.offsetHeight || 230;
    dMenu.style.left = Math.max(8, Math.min(x, window.innerWidth - mw - 8)) + "px";
    dMenu.style.top = Math.max(8, Math.min(y, window.innerHeight - mh - 8)) + "px";
  };
  const closeDisplayMenu = () => { dMenu.classList.remove("open"); dBtn.classList.remove("active"); dBtn.setAttribute("aria-expanded", "false"); };
  dBtn.onclick = (e) => {
    e.stopPropagation();
    if (dMenu.classList.contains("open")) closeDisplayMenu();
    else { const r = dBtn.getBoundingClientRect(); openDisplayMenu(r.left, r.bottom + 4); }
  };
  document.querySelectorAll("#ribbon-display-menu [data-rmode]").forEach((b) => {
    b.onclick = () => { applyRibbonMode(b.dataset.rmode); closeDisplayMenu(); };
  });
  dMenu.addEventListener("click", (e) => e.stopPropagation());
  document.addEventListener("click", (e) => { if (!dMenu.contains(e.target) && e.target !== dBtn) closeDisplayMenu(); });
  [dBtn.parentElement, document.getElementById("titlebar"), tabsBar].forEach((el) => {
    el.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      openDisplayMenu(e.clientX, e.clientY);
    });
  });

  /* ---------- Quick Access Toolbar & Left panel ---------- */
  const setLeftOpen = (open) => {
    document.getElementById("leftpanel").classList.toggle("closed", !open);
    document.getElementById("btn-show-panel").style.display = open ? "none" : "flex";
    try { localStorage.setItem("pdfstudio-left-open", open ? "1" : "0"); } catch {}
  };
  document.getElementById("btn-hide-panel").onclick = () => setLeftOpen(false);
  document.getElementById("btn-show-panel").onclick = () => setLeftOpen(true);
  document.getElementById("btn-toggle-leftpanel").onclick = () => setLeftOpen(document.getElementById("leftpanel").classList.contains("closed"));
  if (localStorage.getItem("pdfstudio-left-open") === "0") setLeftOpen(false);

  const setQatHidden = (hidden) => {
    document.getElementById("qat").classList.toggle("hidden", hidden);
    const lbl = document.querySelector("#btn-toggle-qat span");
    if (lbl) lbl.textContent = hidden ? "显示快速访问工具栏" : "隐藏快速访问工具栏";
    try { localStorage.setItem("pdfstudio-qat-hidden", hidden ? "1" : "0"); } catch {}
  };
  document.getElementById("btn-toggle-qat").onclick = () => {
    const hide = !document.getElementById("qat").classList.contains("hidden");
    setQatHidden(hide);
    closeDisplayMenu();
  };
  document.getElementById("opt-toggle-qat").onclick = () => setQatHidden(!document.getElementById("qat").classList.contains("hidden"));
  if (localStorage.getItem("pdfstudio-qat-hidden") === "1") setQatHidden(true);

  document.getElementById("btn-qat-open").onclick = () => openFile();
  document.getElementById("btn-qat-print").onclick = () => printDocument();
  document.getElementById("btn-empty-open").onclick = () => openFile();
  document.getElementById("btn-go-page").onclick = async () => {
    if (!S.pdf) { setStatus("请先打开 PDF"); return; }
    const v = await openModal({ title: `跳转到页码（1 - ${S.numPages}）`, placeholder: String(S.currentPage), value: String(S.currentPage) });
    if (v === null) return;
    const n = parseInt(v.trim(), 10);
    if (!isNaN(n)) scrollToPage(Math.max(1, Math.min(S.numPages, n)));
    else setStatus("页码无效");
  };
  document.getElementById("btn-find-prev").onclick = () => { if (S.matches.length) jumpToMatch(S.searchIndex - 1); };
  document.getElementById("btn-find-next").onclick = () => { if (S.matches.length) jumpToMatch(S.searchIndex + 1); };

  // Status bar view switcher & engine indicator & zoom label
  document.getElementById("sb-view-single").onclick = () => document.getElementById("btn-view-single").click();
  document.getElementById("sb-view-cont").onclick = () => document.getElementById("btn-view-continuous").click();
  document.getElementById("sb-view-fit").onclick = () => document.getElementById("btn-view-fitpage").click();
  document.getElementById("sb-engine").onclick = () => {
    document.getElementById("btn-native").click();
    setTimeout(refreshTitleBar, 0);
  };
  document.getElementById("zoom-label").onclick = () => setScale(1.0);
  document.getElementById("btn-native").addEventListener("click", () => setTimeout(refreshTitleBar, 0));
  refreshTitleBar();

  /* ---------- Annotation colors, presets & contextual tab ---------- */
  const colorInput = document.getElementById("annot-color");
  const ctxColorInput = document.getElementById("ctx-color-input");
  const widthInput = document.getElementById("annot-width");
  const opacityInput = document.getElementById("annot-opacity");

  const syncFormatLabels = () => {
    const rgbHex = colorInput.value.toLowerCase();
    ctxColorInput.value = colorInput.value;
    document.getElementById("lbl-annot-width").textContent = widthInput.value;
    document.getElementById("lbl-annot-opacity").textContent = opacityInput.value + "%";
    document.querySelectorAll("[data-swatch-color]").forEach((s) => s.classList.toggle("active", s.dataset.swatchColor.toLowerCase() === rgbHex));
    document.querySelectorAll("[data-width-preset]").forEach((b) => b.classList.toggle("active", Number(b.dataset.widthPreset) === Number(widthInput.value)));
    document.querySelectorAll("[data-opacity-preset]").forEach((b) => b.classList.toggle("active", Number(b.dataset.opacityPreset) === Number(opacityInput.value)));
  };
  [colorInput, widthInput, opacityInput].forEach((el) => el.addEventListener("input", syncFormatLabels));
  ctxColorInput.addEventListener("input", () => { colorInput.value = ctxColorInput.value; colorInput.dispatchEvent(new Event("input")); });
  document.querySelectorAll("[data-swatch-color]").forEach((s) => {
    s.onclick = (e) => { e.stopPropagation(); colorInput.value = s.dataset.swatchColor; colorInput.dispatchEvent(new Event("input")); };
  });
  document.querySelectorAll("[data-width-preset]").forEach((b) => {
    b.onclick = () => { widthInput.value = b.dataset.widthPreset; widthInput.dispatchEvent(new Event("input")); };
  });
  document.querySelectorAll("[data-opacity-preset]").forEach((b) => {
    b.onclick = () => { opacityInput.value = b.dataset.opacityPreset; opacityInput.dispatchEvent(new Event("input")); };
  });
  syncFormatLabels();

  const proxyTool = (tool) => {
    const target = document.querySelector(`#annotbar .tool[data-tool="${tool}"]`);
    if (target) target.click();
  };
  document.querySelectorAll(".js-quick-tool, .js-ctx-tool").forEach((b) => {
    b.onclick = (e) => { e.stopPropagation(); proxyTool(b.dataset.tool); };
  });
  document.getElementById("btn-exit-tool").onclick = () => { proxyTool("none"); UI.activateTab(lastMainTab); };

  const syncToolState = () => {
    const active = document.querySelector("#annotbar .tool.active");
    const tool = active ? active.dataset.tool : "none";
    document.querySelectorAll(".js-quick-tool, .js-ctx-tool").forEach((b) => b.classList.toggle("active", b.dataset.tool === tool));
    ctxTab.style.display = tool === "none" ? "none" : "";
    if (tool !== "none") {
      // Show contextual tab without hijacking current tab if user stays on comment tools.
    } else if (document.querySelector('.rtab[data-tab="annotfmt"]').classList.contains("active")) {
      UI.activateTab(lastMainTab);
    }
  };
  document.querySelectorAll("#annotbar .tool").forEach((b) => {
    b.addEventListener("click", () => {
      if (document.querySelector('.rtab[data-tab="annotfmt"]').classList.contains("active")) {
        // Stay on contextual tab while switching tools inside it.
      }
    });
  });
  const toolObs = new MutationObserver(syncToolState);
  document.querySelectorAll("#annotbar .tool").forEach((b) => toolObs.observe(b, { attributes: true, attributeFilter: ["class"] }));

  // Track last main tab for returning after contextual tab closes
  document.querySelectorAll(".rtab").forEach((t) => {
    t.addEventListener("click", () => {
      if (t.dataset.tab !== "file" && t.dataset.tab !== "annotfmt") lastMainTab = t.dataset.tab;
      closeKeytips();
      closeCmdPalette();
    });
  });

  /* ---------- Backstage pages & proxies ---------- */
  const showBsPage = (name) => {
    UI.lastBsPage = name;
    document.querySelectorAll(".bs-nav-item[data-bspage]").forEach((b) => b.classList.toggle("active", b.dataset.bspage === name));
    document.querySelectorAll(".bs-page").forEach((p) => p.classList.toggle("active", p.dataset.bspage === name));
    if (name === "home") renderRecents();
    if (name === "info") renderDocInfoPanel();
    if (name === "saveas" && UI.prepareSaveAs) UI.prepareSaveAs();
    if (name === "print" && UI.preparePrint) UI.preparePrint();
  };
  UI.showBsPage = showBsPage;
  UI.openBackstagePage = (name) => { UI.openBackstage(); showBsPage(name); };
  document.querySelectorAll(".bs-nav-item[data-bspage]").forEach((b) => {
    b.onclick = () => showBsPage(b.dataset.bspage);
  });
  document.querySelector(".rtab.file").addEventListener("click", () => showBsPage(UI.lastBsPage || "home"));
  document.querySelectorAll(".office-theme-foot");
  document.querySelectorAll("[data-theme-opt]").forEach((b) => { b.onclick = () => applyOfficeTheme(b.dataset.themeOpt); });
  document.querySelectorAll("[data-theme-chip]").forEach((b) => { b.onclick = () => applyOfficeTheme(b.dataset.themeChip); });
  document.querySelectorAll("[data-rmode-opt]").forEach((b) => { b.onclick = () => applyRibbonMode(b.dataset.rmodeOpt); });

  document.querySelectorAll("[data-proxy]").forEach((b) => {
    b.onclick = () => {
      const sel = b.dataset.proxy;
      UI.closeBackstage();
      setTimeout(() => document.querySelector(sel)?.click(), 0);
    };
  });
  const closeAndClick = (targetId) => () => { UI.closeBackstage(); setTimeout(() => document.getElementById(targetId)?.click(), 0); };
  document.getElementById("bs-open-cta").onclick = () => { UI.closeBackstage(); openFile(); };
  document.getElementById("bs-pdfa-check").onclick = closeAndClick("btn-pdfa-check");
  document.getElementById("bs-compare").onclick = closeAndClick("btn-compare");
  document.getElementById("bs-extract").onclick = closeAndClick("btn-extract");
  document.getElementById("bs-split").onclick = closeAndClick("btn-split");
  document.getElementById("bs-ocr").onclick = closeAndClick("btn-ocr");
  document.getElementById("bs-pdfa").onclick = closeAndClick("btn-pdfa");

  /* ---------- Modal extras ---------- */
  document.getElementById("modal-close-x").onclick = () => document.getElementById("text-cancel").click();
  document.getElementById("modal-fields").addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key === "Enter") { e.preventDefault(); e.stopPropagation(); document.getElementById("text-ok").click(); return; }
    if (e.key === "Enter" && e.target.tagName === "INPUT" && e.target.type !== "checkbox") { e.preventDefault(); e.stopPropagation(); document.getElementById("text-ok").click(); }
  });
  document.getElementById("text-input").addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key === "Enter") { e.preventDefault(); document.getElementById("text-ok").click(); }
  });
  document.getElementById("text-modal").addEventListener("mousedown", (e) => {
    if (e.target === document.getElementById("text-modal")) document.getElementById("text-cancel").click();
  });
  const modalObs = new MutationObserver(() => {
    if (!document.getElementById("text-modal").classList.contains("hidden")) { closeCmdPalette(); closeKeytips(); closeDisplayMenu(); }
  });
  modalObs.observe(document.getElementById("text-modal"), { attributes: true, attributeFilter: ["class"] });

  /* ---------- Alt+Q Command Search (Tell Me style) ---------- */
  const cmdInput = document.getElementById("cmd-search");
  const cmdBox = document.getElementById("cmd-results");
  const KW = {
    "btn-latex-formula": "latex gongshi tex 数学公式 公式",
    "btn-latex-compile": "latex tex xelatex bianyi 编译",
    "btn-latex-export": "latex tex daochu 导出",
    "btn-latex-import": "latex tex formula pdf 公式 导入",
    "btn-open": "open dakai", "btn-save-as": "save as cunk", "btn-print": "print dayin", "btn-merge": "merge hebing",
    "btn-split": "split chaifen", "btn-extract": "extract tiqu", "btn-rot-ccw": "rotate left xuanzhuan", "btn-rot-cw": "rotate right xuanzhuan",
    "btn-watermark": "watermark shuiyin", "btn-crop": "crop caijian", "btn-encrypt-save": "encrypt password jiami", "btn-remove-password": "remove password unlock decrypt 移除密码 解密", "btn-select-text": "select text copy 选择文本 复制文字", "btn-annot-select": "select move annotation 选择 移动 批注", "btn-sticky-note": "sticky note 便签 批注", "btn-underline": "underline 下划线 批注", "btn-strikeout": "strikethrough 删除线 批注", "btn-squiggly": "squiggly 波浪线 批注", "btn-ellipse": "circle ellipse 椭圆 批注", "btn-arrow": "arrow 箭头 批注", "btn-seal-stamp": "stamp seal 图章 印章", "btn-true-text-edit": "inline edit text 原位 改字 真编辑", "btn-obj-select": "object image shape edit 对象 图片 图形 编辑", "btn-pro-watermark": "watermark advanced 高级 水印 衬底 平铺", "btn-pro-hf": "header footer macro 页眉 页脚 宏", "btn-bates": "bates number 贝茨 编号 法律", "btn-redact-preview": "redact preview 脱敏 预览 标记", "btn-redact-apply": "redact apply sanitize 应用 脱敏 彻底", "btn-form-fill-mode": "form fill interactive 交互 填表 表单 填写", "btn-form-design-mode": "form designer field 表单 设计 字段 创建", "btn-view-hand": "hand pan tool 抓手 平移", "btn-view-spread": "spread facing pages 对开 双页", "btn-view-rot": "rotate view only 旋转 视图", "btn-rulers": "ruler guide 标尺 参考线", "btn-loupe": "loupe magnifier 放大镜 局部", "btn-page-organizer": "page organizer arrange 组织 页面 排列", "btn-merge-multi": "merge multiple files 多文件 合并 书签", "btn-cropbox-pick": "cropbox trim box 裁剪框 框选", "btn-page-size": "resize page size A4 统一 尺寸", "btn-split-spread": "split pages halves 双页 拆分 横向", "btn-pro-measure": "measure length distance 测量 长度 距离", "btn-measure-area": "measure area perimeter 测量 面积 周长", "btn-measure-calib": "scale calibration 比例 校准 测量", "btn-ocr-batch": "ocr batch offline tesseract 全文 识别 离线 文字", "btn-adv-optimize": "optimize compress jpeg dpi 高级 优化 压缩 降采样", "btn-preflight": "preflight pdfa prepress 印前 预检 检查", "btn-pdf-to-docx": "export word docx 导出 word", "btn-pdf-to-xlsx": "export excel xlsx 导出 excel 表格", "btn-pdf-to-pptx": "export ppt powerpoint pptx 导出 演示 幻灯片", "btn-export-page-images": "export pages images png 导出 页图 图片", "btn-images-to-pdf": "images to pdf 图片 合成 pdf", "btn-to-pdf-from-files": "convert to pdf office batch 文件 转换 pdf", "btn-ofd-convert": "ofd gb33190 互转 转换", "btn-html-txt-to-pdf": "html url txt to pdf 网页 文本 转换", "btn-pades-sign": "pades digital signature cert cng 数字签名 证书", "btn-pades-verify": "verify signature pades 验签 验证 签名", "btn-js-console": "javascript quickjs sandbox console 脚本 沙箱 控制台", "btn-js-scripts": "pdf javascript scripts 文档 脚本", "btn-action-wizard": "action wizard batch 动作 向导 批处理","btn-page-bg-image": "background image 底图 背景图片", "btn-link-add": "link url hyperlink 链接 超链接 添加", "btn-link-list": "manage links 管理链接 链接列表", "btn-reflow-view": "reflow liquid mode 重排 流式阅读", "btn-doc-inspector": "inspect document privacy remove hidden 审查 隐私 清理","btn-form-auto-detect": "auto detect form fields 识别表单 自动识别 表单域", "btn-export-extra": "export html rtf epub svg 导出 电子书 网页", "btn-clipboard-to-pdf": "clipboard image new pdf 剪贴板 新建 图片", "btn-hotfolder": "hot folder watch batch 热文件夹 自动批处理 监视", "btn-tts-read": "read out loud tts speech voice 朗读 语音",
    "btn-ocr": "ocr shibie", "btn-pdfa": "pdfa archive", "btn-pdfa-check": "pdfa check", "btn-optimize": "optimize compress youhua",
    "btn-compare": "compare duibi", "btn-batch": "batch piliang", "btn-sign": "sign qianshu", "btn-verify": "verify yanshu",
    "btn-redact": "redact tuomin", "btn-zoom-in": "zoom in fangda", "btn-zoom-out": "zoom out suoxiao", "btn-fit": "fit width shi kuan",
    "btn-native": "pdfium engine", "btn-textedit": "text edit wenzi", "btn-reflow": "reflow zhongpai", "btn-meta": "metadata shuxing",
  };
  let cmdIndex = null;
  const buildCmdIndex = () => {
    if (cmdIndex) return cmdIndex;
    cmdIndex = [];
    const seen = new Set();
    document.querySelectorAll(".rpanel").forEach((sec) => {
      const tabBtn = document.querySelector(`.rtab[data-tab="${sec.dataset.panel}"]`);
      if (!tabBtn || sec.dataset.panel === "annotfmt") return;
      const cat = tabBtn.textContent.trim();
      sec.querySelectorAll("button.rbig, button.rsm").forEach((btn) => {
        if (btn.classList.contains("swatch")) return;
        const label = btn.textContent.trim();
        if (!label) return;
        const key = btn.id || sec.dataset.panel + ":" + label;
        if (seen.has(key)) return;
        seen.add(key);
        const use = btn.querySelector("use");
        const icon = use ? use.getAttribute("href") : "#i-cursor";
        const kw = KW[btn.id] || "";
        cmdIndex.push({
          label, cat: cat, icon, kw, btn,
          run: () => { closeCmdPalette(); UI.closeBackstage(); btn.click(); },
        });
      });
    });
    const splitPark = document.getElementById("ribbon-split-park");
    if (splitPark) {
      const tabBtn = document.querySelector('.rtab[data-tab="protect"]');
      const cat = tabBtn ? tabBtn.textContent.trim() : "保护";
      splitPark.querySelectorAll("button.rbig, button.rsm").forEach((btn) => {
        if (!btn.id || seen.has(btn.id)) return;
        const label = btn.querySelector("span:not(.rb-caret)")?.textContent.trim() || btn.textContent.trim();
        if (!label) return;
        seen.add(btn.id);
        const use = btn.querySelector("use");
        const icon = use ? use.getAttribute("href") : "#i-cursor";
        cmdIndex.push({ label, cat: btn.dataset.cat || cat, icon, kw: KW[btn.id] || "", btn, run: () => { closeCmdPalette(); UI.closeBackstage(); btn.click(); } });
      });
    }
    // Tab navigation & backstage pages
    document.querySelectorAll(".rtab:not(.file)").forEach((t) => {
      const name = t.dataset.tab;
      if (name === "annotfmt") return;
      cmdIndex.push({
        label: `切换到「${t.textContent.trim()}」选项卡`, cat: "选项卡", icon: "#i-ribbon", kw: "tab switch", isTab: true,
        run: () => { closeCmdPalette(); UI.closeBackstage(); t.click(); UI.ensureFullRibbon(); },
      });
    });
    const bsPages = [["home", "文件 → 开始"], ["info", "文件 → 信息（文档属性与保护）"], ["export", "文件 → 导出与转换"], ["options", "文件 → 选项（Office 主题与快捷键）"]];
    bsPages.forEach(([p, label]) => {
      cmdIndex.push({
        label, cat: "后台视图", icon: p === "options" ? "#i-settings" : "#i-home", kw: "backstage options theme account", isTab: true,
        run: () => { closeCmdPalette(); UI.openBackstage(); showBsPage(p); },
      });
    });
    return cmdIndex;
  };

  let cmdMatches = [];
  let cmdSel = 0;
  const closeCmdPalette = () => { cmdBox.classList.remove("open"); cmdMatches = []; cmdSel = 0; };
  const executeCmd = (i) => {
    const it = cmdMatches[i];
    if (!it) return;
    const rawQuery = cmdInput.value.trim();
    cmdInput.value = "";
    cmdInput.blur();
    closeCmdPalette();
    it.run(rawQuery);
  };
  const renderCmdResults = () => {
    const q = cmdInput.value.trim().toLowerCase();
    const all = buildCmdIndex();
    let items = [];
    let insertPos = 0;
    if (!q) {
      const favIds = ["btn-open", "btn-save-as", "btn-print", "btn-merge", "btn-ocr", "btn-encrypt-save", "btn-watermark", "btn-compare", "btn-batch"];
      items = favIds.map((id) => all.find((c) => c.btn && c.btn.id === id)).filter(Boolean);
    } else {
      const scored = all.map((c) => {
        const l = c.label.toLowerCase();
        let s = 0;
        if (l === q) s = 100;
        else if (l.startsWith(q)) s = 80;
        else if (l.includes(q)) s = 60;
        else if (c.kw.toLowerCase().includes(q)) s = 40;
        else if (c.cat.toLowerCase().includes(q)) s = 30;
        return { c, s };
      }).filter((x) => x.s > 0).sort((a, b) => b.s - a.s);
      const strong = scored.filter((x) => x.s >= 50).map((x) => x.c);
      const weak = scored.filter((x) => x.s < 50).map((x) => x.c);
      items = [...strong.slice(0, 8), ...weak.slice(0, 4)];
      insertPos = Math.min(strong.length, 3);
    }
    if (q && S.pdf) {
      const docItem = {
        label: `在文档中查找“${cmdInput.value.trim()}”`, cat: "全文检索", icon: "#i-search", isSearch: true,
        run: (rawQuery) => {
          closeCmdPalette();
          if (tabsBar.classList.contains("collapsed")) UI.ensureFullRibbon();
          const qText = rawQuery || cmdInput.value.trim();
          const s = document.getElementById("search");
          s.value = qText;
          cmdInput.value = "";
          runSearch(qText);
        },
      };
      const insertAt = Math.min(items.length, insertPos);
      items.splice(insertAt, 0, docItem);
    }
    cmdMatches = items;
    cmdSel = 0;
    cmdBox.innerHTML = "";
    if (!items.length) {
      cmdBox.innerHTML = '<div class="cmd-empty">没有找到匹配的命令。可以试试“合并”“水印”“OCR”等关键词。</div><div class="cmd-foot"><span>Alt+Q 随时打开</span><span>Esc 关闭</span></div>';
      cmdBox.classList.add("open");
      return;
    }
    const labelEl = document.createElement("div");
    labelEl.className = "cmd-group-label";
    labelEl.textContent = q ? "最佳匹配" : "常用命令";
    cmdBox.appendChild(labelEl);
    items.forEach((it, idx) => {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "cmd-item" + (idx === cmdSel ? " selected" : "");
      b.setAttribute("role", "option");
      b.innerHTML = `<svg class="ic"><use href="${it.icon}"/></svg>`;
      const txt = document.createElement("span");
      txt.className = "cmd-text";
      const t1 = document.createElement("span"); t1.className = "cmd-title"; t1.textContent = it.label;
      const t2 = document.createElement("span"); t2.className = "cmd-sub"; t2.textContent = it.isSearch ? "pdf.js 定位高亮，PDFium 辅助检索" : (it.btn ? `功能区路径：${it.cat}` : it.cat);
      txt.appendChild(t1); txt.appendChild(t2);
      b.appendChild(txt);
      const badge = document.createElement("span");
      badge.className = "cmd-badge";
      badge.textContent = it.isTab ? "标签" : (it.isSearch ? "查找" : it.cat);
      b.appendChild(badge);
      b.onmouseenter = () => { cmdSel = idx; cmdBox.querySelectorAll(".cmd-item").forEach((x, i) => x.classList.toggle("selected", i === cmdSel)); };
      b.onmousedown = (e) => { e.preventDefault(); executeCmd(idx); };
      cmdBox.appendChild(b);
    });
    const foot = document.createElement("div");
    foot.className = "cmd-foot";
    foot.innerHTML = "<span>↑↓ 选择</span><span>Enter 执行</span><span>Esc 关闭</span><span>Ctrl+F 纯文档搜索</span>";
    cmdBox.appendChild(foot);
    cmdBox.classList.add("open");
  };
  cmdInput.addEventListener("focus", renderCmdResults);
  cmdInput.addEventListener("input", renderCmdResults);
  const scrollCmdSelIntoView = () => {
    const sel = cmdBox.querySelector(".cmd-item.selected");
    if (sel) sel.scrollIntoView({ block: "nearest", behavior: motionReduced() ? "auto" : "smooth" });
  };
  cmdInput.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown") { e.preventDefault(); if (!cmdBox.classList.contains("open")) renderCmdResults(); if (cmdMatches.length) cmdSel = (cmdSel + 1) % cmdMatches.length; cmdBox.querySelectorAll(".cmd-item").forEach((x, i) => x.classList.toggle("selected", i === cmdSel)); scrollCmdSelIntoView(); }
    else if (e.key === "ArrowUp") { e.preventDefault(); if (cmdMatches.length) cmdSel = (cmdSel - 1 + cmdMatches.length) % cmdMatches.length; cmdBox.querySelectorAll(".cmd-item").forEach((x, i) => x.classList.toggle("selected", i === cmdSel)); scrollCmdSelIntoView(); }
    else if (e.key === "Enter") { e.preventDefault(); executeCmd(cmdSel); }
    else if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); closeCmdPalette(); cmdInput.blur(); }
  });
  cmdInput.addEventListener("blur", () => setTimeout(() => { if (document.activeElement !== cmdInput) closeCmdPalette(); }, 120));
  document.addEventListener("mousedown", (e) => { if (!e.target.closest(".tb-center")) closeCmdPalette(); });

  /* ---------- KeyTips (Alt badges) ---------- */
  let ktipStage = 0;
  let ktipItems = [];
  const ktipRoot = document.getElementById("keytips-root");
  const placeBadges = (entries) => {
    ktipRoot.innerHTML = "";
    entries.forEach((it) => {
      const s = document.createElement("span");
      s.className = "ktip-badge";
      s.textContent = it.key;
      s.style.left = it.x + "px";
      s.style.top = it.y + "px";
      ktipRoot.appendChild(s);
    });
  };
  const closeKeytips = () => { ktipStage = 0; ktipItems = []; ktipRoot.innerHTML = ""; };
  const showTabKeytips = () => {
    if (document.getElementById("backstage").classList.contains("open") || !document.getElementById("text-modal").classList.contains("hidden")) return;
    ktipStage = 1;
    ktipItems = [];
    const entries = [];
    document.querySelectorAll(".rtab").forEach((t) => {
      if (t.style.display === "none" || !t.dataset.ktip) return;
      const r = t.getBoundingClientRect();
      const key = t.dataset.ktip.toUpperCase();
      ktipItems.push({ key, run: () => {
        closeKeytips();
        t.click();
        if (t.dataset.tab !== "file") requestAnimationFrame(() => showButtonKeytips());
      } });
      entries.push({ key, x: r.right - 11, y: r.bottom - 4 });
    });
    placeBadges(entries);
  };
  const showButtonKeytips = () => {
    const panel = document.querySelector(".rpanel.active");
    if (!panel) return closeKeytips();
    if (tabsBar.classList.contains("collapsed")) setPeek(true);
    ktipStage = 2;
    ktipItems = [];
    const pool = ["1","2","3","4","5","6","7","8","9","Q","W","E","R","T","Y","U","I","O","P","A","S","D","F","G","J","K","L","Z","X","C","V","B","N","M"];
    const entries = [];
    let i = 0;
    panel.querySelectorAll("button.rbig, button.rsm").forEach((btn) => {
      if (!btn.getClientRects().length || i >= pool.length) return;
      const r = btn.getBoundingClientRect();
      const key = pool[i++];
      ktipItems.push({ key, run: () => { closeKeytips(); setPeek(false); btn.click(); } });
      entries.push({ key, x: r.left + Math.min(18, r.width / 2), y: r.top + 10 });
    });
    placeBadges(entries);
  };

  window.addEventListener("keydown", (e) => {
    if (e.key === "Alt" && !e.ctrlKey && !e.metaKey && !e.shiftKey) {
      e.preventDefault();
      if (!e.repeat && ktipStage === 0) showTabKeytips();
      return;
    }
    if (e.key === "Alt" && e.shiftKey) return;
    if (ktipStage === 0) return;
    if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); closeKeytips(); return; }
    if (e.ctrlKey || e.metaKey || e.key === "Shift" || e.key === "Control" || e.key === "Alt") return;
    const k = (e.key || "").toUpperCase();
    const hit = ktipItems.find((it) => it.key === k);
    if (hit) {
      e.preventDefault();
      e.stopPropagation();
      hit.run();
    } else {
      closeKeytips();
    }
  }, true);
  window.addEventListener("keyup", (e) => { if (e.key === "Alt") e.preventDefault(); });
  window.addEventListener("mousedown", () => { if (ktipStage) closeKeytips(); }, true);
  window.addEventListener("blur", () => { closeKeytips(); closeDisplayMenu(); });

  /* ---------- Escape chain shared with themeShortcutsCtx ---------- */
  UI.handleEscape = () => {
    if (!document.getElementById("confirm-modal").classList.contains("hidden")) { closeConfirmModal(null); return true; }
    if (ktipStage) { closeKeytips(); return true; }
    if (cmdBox.classList.contains("open")) { closeCmdPalette(); return true; }
    if (dMenu.classList.contains("open")) { closeDisplayMenu(); return true; }
    if (document.getElementById("ctxmenu").classList.contains("open")) { document.getElementById("ctxmenu").classList.remove("open"); return true; }
    if (!document.getElementById("text-modal").classList.contains("hidden")) { document.getElementById("text-cancel").click(); return true; }
    if (document.getElementById("backstage").classList.contains("open")) { UI.closeBackstage(); return true; }
    if (tabsBar.classList.contains("peek")) { setPeek(false); return true; }
    return false;
  };

  // Alt+Q focuses command search (Office Microsoft Search shortcut)
  window.addEventListener("keydown", (e) => {
    if (e.altKey && !e.ctrlKey && !e.metaKey && e.key.toLowerCase() === "q") {
      e.preventDefault();
      e.stopPropagation();
      closeKeytips();
      UI.closeBackstage();
      cmdInput.focus();
      cmdInput.select();
    }
  }, true);

  // System theme follow
  if (window.matchMedia) {
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    (mq.addEventListener ? mq.addEventListener.bind(mq) : mq.addListener.bind(mq))("change", () => {
      if (getSavedOfficeTheme() === "system") applyOfficeTheme("system");
    });
  }

  // Motion preference toggle (respects OS prefers-reduced-motion via CSS + motionReduced())
  const motionBtn = document.getElementById("opt-toggle-motion");
  const syncMotionBtn = () => { motionBtn.textContent = document.body.classList.contains("no-motion") ? "已关闭" : "已开启"; };
  try { if (localStorage.getItem("pdfstudio-motion-disabled") === "1") document.body.classList.add("no-motion"); } catch {}
  syncMotionBtn();
  motionBtn.onclick = () => {
    const off = document.body.classList.toggle("no-motion");
    try { localStorage.setItem("pdfstudio-motion-disabled", off ? "1" : "0"); } catch {}
    syncMotionBtn();
    setStatus(off ? "界面动效已关闭" : "界面动效已开启");
  };

  // Keep sliding tab underline aligned when context tab or layout changes geometry
  const syncTabIndicator = () => {
    const ind = document.getElementById("rtab-indicator");
    const act = document.querySelector(".rtab.active");
    if (!ind || !act) return;
    const br = tabsBar.getBoundingClientRect();
    const r = act.getBoundingClientRect();
    ind.style.left = (r.left - br.left + 13) + "px";
    ind.style.width = Math.max(10, r.width - 26) + "px";
  };
  const indObs = new ResizeObserver(() => requestAnimationFrame(syncTabIndicator));
  indObs.observe(tabsBar);
  // Smoothly adapt ribbon max-height when active panel changes height or window resizes
  let lastPanelName = document.querySelector(".rpanel.active")?.dataset.panel || "home";
  const panelWatch = new MutationObserver(() => {
    const cur = document.querySelector(".rpanel.active")?.dataset.panel || "home";
    if (cur !== lastPanelName) { lastPanelName = cur; if (rbIsOpenVisual()) applyRibbonHeight(); }
  });
  panelWatch.observe(ribbonBody, { attributes: true, attributeFilter: ["class"], subtree: true });
  let resizeT = null;
  window.addEventListener("resize", () => {
    clearTimeout(resizeT);
    resizeT = setTimeout(() => {
      if (rbIsOpenVisual() && !motionReduced()) {
        const saved = ribbonBody.style.transition;
        ribbonBody.style.transition = "none";
        ribbonBody.style.maxHeight = "none";
        void ribbonBody.offsetHeight;
        ribbonBody.style.maxHeight = rbNaturalHeight() + "px";
        void ribbonBody.offsetHeight;
        ribbonBody.style.transition = saved;
      }
    }, 80);
  });
  const tabMutObs = new MutationObserver(() => requestAnimationFrame(syncTabIndicator));
  tabMutObs.observe(tabsBar, { attributes: true, attributeFilter: ["style", "class"], subtree: true });

  renderRecents();
  renderDocInfoPanel();
})();

/* ====================================================================
 * Native Microsoft Office 2024 desktop experience
 * - Frameless single title bar: min/max/close, drag & double-click maximize,
 *   unsaved-changes close prompt (Save / Don't Save / Cancel)
 * - Customizable Quick Access Toolbar (dropdown + right-click on ribbon/QAT)
 * - Backstage Save As (Ctrl+Shift+S / F12) & Backstage Print with preview (Ctrl+P)
 * - Right-click status bar customization
 * ==================================================================== */
(function initNativeOfficeExperience() {
  const isDesktop = () => typeof window !== "undefined" && !!window.__TAURI_INTERNALS__;
  const appWin = () => { try { return getCurrentWindow(); } catch { return null; } };
  const win = appWin();

  /* ---------- 1. Window controls, dragging & close confirmation ---------- */
  const syncMaxBtn = async () => {
    const use = document.getElementById("win-max-use");
    const btn = document.getElementById("win-max");
    if (!win || !isDesktop()) return;
    try {
      const max = await win.isMaximized();
      if (use) use.setAttribute("href", max ? "#i-restore" : "#i-max");
      btn.title = max ? "向下还原" : "最大化";
      btn.setAttribute("aria-label", max ? "向下还原" : "最大化");
      document.body.classList.toggle("win-maximized", !!max);
    } catch {}
  };
  const toggleMaxWindow = async () => {
    if (!win || !isDesktop()) { setStatus("窗口最大化/还原在桌面窗口中生效"); return; }
    try {
      const max = await win.isMaximized();
      if (max) await win.unmaximize(); else await win.maximize();
      await syncMaxBtn();
    } catch (e) { console.warn("toggle maximize failed", e); }
  };
  document.getElementById("win-min").onclick = () => {
    if (win && isDesktop()) win.minimize().catch(() => {});
    else setStatus("最小化窗口（桌面模式可用）");
  };
  document.getElementById("win-max").onclick = () => { toggleMaxWindow(); };
  window.addEventListener("resize", () => { setTimeout(syncMaxBtn, 60); });
  setTimeout(syncMaxBtn, 200);

  const titlebar = document.getElementById("titlebar");
  const onDragSurface = (t) => !(t && t.closest && t.closest("button, input, textarea, select, a, .fluent-dropdown, .tb-office-search"));
  titlebar.addEventListener("mousedown", (e) => {
    if (e.button !== 0 || !onDragSurface(e.target) || !win || !isDesktop()) return;
    try { win.startDragging().catch(() => {}); } catch {}
  });
  titlebar.addEventListener("dblclick", (e) => {
    if (!onDragSurface(e.target)) return;
    toggleMaxWindow();
  });

  let closeInFlight = false;
  const performDestroyWindow = async () => {
    if (win && isDesktop()) {
      try { await win.destroy(); } catch { await win.close().catch(() => {}); }
    } else {
      window.dispatchEvent(new CustomEvent("pdfstudio:window-closed"));
      setStatus("窗口已关闭（浏览器预览模拟）");
    }
  };
  async function requestCloseWindow() {
    if (closeInFlight) return false;
    closeInFlight = true;
    try {
      const promptSaveCurrent = async () => {
        if (!S.dirty) return true;
        const docName = S.filePath ? S.filePath.split(/[\\/]/).pop() : "未命名 PDF";
        const choice = await openConfirmModal({
          title: "PDF Studio",
          message: `是否保存对“${docName}”所做的更改？\n如果不保存，所做的更改将会丢失。`,
          buttons: [
            { label: "保存", value: "save", primary: true },
            { label: "不保存", value: "discard" },
            { label: "取消", value: "cancel" },
          ],
        });
        if (choice === "save") return await doSave(false);
        return choice === "discard";
      };
      if (UI.docTabs && UI.docTabs.dirtyDocIds) {
        const dirtyIds = UI.docTabs.dirtyDocIds();
        for (const id of dirtyIds) {
          if (S.docId !== id) {
            await UI.docTabs.switchTab(id);
            if (S.docId !== id) return false;
          }
          if (!(await promptSaveCurrent())) return false;
        }
      } else if (!(await promptSaveCurrent())) {
        return false;
      }
      await performDestroyWindow();
      return true;
    } finally {
      closeInFlight = false;
    }
  }
  document.getElementById("win-close").onclick = requestCloseWindow;
  if (win && isDesktop() && typeof win.onCloseRequested === "function") {
    win.onCloseRequested((evt) => {
      evt.preventDefault();
      requestCloseWindow();
    }).catch(() => {});
  }

  /* ---------- 2. Quick Access Toolbar customization ---------- */
  const qatEl = document.getElementById("qat");
  const qatDropBtn = document.getElementById("qat-dropdown");
  const qatMenu = document.getElementById("qat-menu");
  const DEFAULT_QAT = ["btn-save", "btn-undo", "btn-redo", "btn-qat-open", "btn-qat-print"];
  const QAT_MENU_CANDIDATES = [
    ...DEFAULT_QAT, "btn-save-as", "btn-rot-cw", "btn-rot-ccw", "btn-merge", "btn-ocr", "btn-encrypt-save",
    "btn-watermark", "btn-split", "btn-extract", "btn-zoom-in", "btn-zoom-out", "btn-fit", "btn-pdfa", "btn-optimize",
  ];
  const QAT_LABELS = { "btn-save": "保存", "btn-undo": "撤销", "btn-redo": "重做", "btn-qat-open": "打开 PDF", "btn-qat-print": "打印" };
  const originalQatNodes = {};
  // Parking container keeps removed original nodes in the DOM so $("#btn-undo") etc. never return null.
  const qatParking = document.createElement("div");
  qatParking.id = "qat-parking";
  qatParking.hidden = true;
  document.body.appendChild(qatParking);
  DEFAULT_QAT.forEach((id) => {
    const el = document.getElementById(id);
    if (el) { originalQatNodes[id] = el; el.dataset.qatBase = "1"; }
  });
  qatEl.querySelectorAll(".qat-sep").forEach((s) => s.remove());

  function qatInfo(id) {
    const src = document.getElementById(id);
    if (!src) return null;
    const rawLabel = QAT_LABELS[id] || (src.querySelector("span:not(.mi-check)")?.textContent || src.textContent || "").trim() || src.title;
    const label = rawLabel.replace(/\s*\(.*?\)\s*$/, "").trim() || id;
    const href = src.querySelector("use")?.getAttribute("href") || "#i-filepdf";
    return { id, label, href };
  }
  const validQatId = (id) => typeof id === "string" && !!qatInfo(id);

  let qatIds = null;
  try {
    const saved = JSON.parse(localStorage.getItem("pdfstudio-qat-items") || "null");
    if (Array.isArray(saved)) qatIds = saved.filter(validQatId);
  } catch {}
  if (!qatIds) qatIds = [...DEFAULT_QAT];

  const saveQatIds = () => { try { localStorage.setItem("pdfstudio-qat-items", JSON.stringify(qatIds)); } catch {} };
  const isQatAdded = (id) => qatIds.includes(id);
  const setQatAdded = (id, on) => {
    if (!validQatId(id)) return;
    if (on && !qatIds.includes(id)) qatIds.push(id);
    if (!on) qatIds = qatIds.filter((x) => x !== id);
    saveQatIds();
    renderQat();
  };

  function renderQat() {
    while (qatEl.firstChild) qatEl.removeChild(qatEl.firstChild);
    qatIds.forEach((id) => {
      if (originalQatNodes[id]) {
        qatEl.appendChild(originalQatNodes[id]);
        return;
      }
      const info = qatInfo(id);
      if (!info) return;
      const b = document.createElement("button");
      b.type = "button";
      b.className = "qbtn qat-proxy-btn";
      b.dataset.qatProxy = id;
      b.title = info.label;
      b.setAttribute("aria-label", info.label);
      b.innerHTML = `<svg class="ic"><use href="${info.href}"/></svg>`;
      b.addEventListener("click", () => {
        const target = document.getElementById(id);
        if (target && !target.disabled) target.click();
      });
      qatEl.appendChild(b);
    });
    Object.entries(originalQatNodes).forEach(([id, el]) => {
      if (!qatIds.includes(id) && el.parentElement !== qatParking) qatParking.appendChild(el);
    });
    syncQatMenuChecks();
  }

  function renderQatMenuItems() {
    const box = document.getElementById("qat-menu-items");
    box.innerHTML = "";
    QAT_MENU_CANDIDATES.filter(validQatId).forEach((id) => {
      const info = qatInfo(id);
      const b = document.createElement("button");
      b.type = "button";
      b.setAttribute("role", "menuitemcheckbox");
      b.dataset.qatToggle = id;
      b.innerHTML = `<svg class="ic"><use href="${info.href}"/></svg><span></span><span class="mi-check"></span>`;
      b.querySelector("span").textContent = info.label;
      b.addEventListener("click", (e) => {
        e.stopPropagation();
        setQatAdded(id, !isQatAdded(id));
      });
      box.appendChild(b);
    });
    syncQatMenuChecks();
  }
  function syncQatMenuChecks() {
    document.querySelectorAll("#qat-menu-items [data-qat-toggle]").forEach((b) => {
      const on = isQatAdded(b.dataset.qatToggle);
      b.setAttribute("aria-checked", on ? "true" : "false");
      const chk = b.querySelector(".mi-check");
      if (chk) chk.textContent = on ? "✓" : "";
    });
  }

  const openQatMenu = (x, y) => {
    renderQatMenuItems();
    qatMenu.classList.add("open");
    qatDropBtn.classList.add("active");
    qatDropBtn.setAttribute("aria-expanded", "true");
    const mw = qatMenu.offsetWidth || 272;
    const mh = qatMenu.offsetHeight || 420;
    qatMenu.style.left = Math.max(8, Math.min(x, window.innerWidth - mw - 8)) + "px";
    qatMenu.style.top = Math.max(8, Math.min(y, window.innerHeight - mh - 8)) + "px";
  };
  const closeQatMenu = () => {
    qatMenu.classList.remove("open");
    qatDropBtn.classList.remove("active");
    qatDropBtn.setAttribute("aria-expanded", "false");
  };
  qatDropBtn.onclick = (e) => {
    e.stopPropagation();
    if (qatMenu.classList.contains("open")) closeQatMenu();
    else { const r = qatDropBtn.getBoundingClientRect(); openQatMenu(r.left, r.bottom + 4); }
  };
  qatMenu.addEventListener("click", (e) => e.stopPropagation());
  document.addEventListener("click", (e) => {
    if (qatMenu.classList.contains("open") && !qatMenu.contains(e.target) && !qatDropBtn.contains(e.target)) closeQatMenu();
  });
  window.addEventListener("blur", closeQatMenu);

  document.getElementById("qat-menu-reset").onclick = (e) => {
    e.stopPropagation();
    qatIds = [...DEFAULT_QAT];
    saveQatIds();
    renderQat();
    closeQatMenu();
    setStatus("快速访问工具栏已重置为默认命令");
  };
  const hideQatFromMenu = () => {
    qatEl.classList.add("hidden");
    const lbl = document.querySelector("#btn-toggle-qat span");
    if (lbl) lbl.textContent = "显示快速访问工具栏";
    try { localStorage.setItem("pdfstudio-qat-hidden", "1"); } catch {}
    closeQatMenu();
  };
  document.getElementById("qat-menu-hide").onclick = (e) => { e.stopPropagation(); hideQatFromMenu(); };
  document.getElementById("opt-customize-qat").onclick = () => {
    if (UI.closeBackstage) UI.closeBackstage();
    setTimeout(() => { const r = qatDropBtn.getBoundingClientRect(); openQatMenu(r.left, r.bottom + 4); }, 30);
  };

  // Expose Escape handling for QAT dropdown through the shared Escape chain.
  const prevEsc = UI.handleEscape;
  UI.handleEscape = () => {
    if (qatMenu.classList.contains("open")) { closeQatMenu(); return true; }
    return prevEsc ? prevEsc() : false;
  };

  // Ribbon right-click -> Add/Remove from QAT (native Office behavior)
  const ribbonToQatId = (id) => (id === "btn-open" ? "btn-qat-open" : id === "btn-print" ? "btn-qat-print" : id);
  const showCustomCtx = (x, y, build) => {
    if (!UI.ctxMenuEl || !UI.ctxShowAt) return;
    UI.ctxHide && UI.ctxHide();
    UI.ctxMenuEl.innerHTML = "";
    build(UI.ctxMenuEl, UI.ctxAddItem, UI.ctxAddSep);
    UI.ctxShowAt(x, y);
  };
  document.querySelectorAll(".rpanel button.rbig[id], .rpanel button.rsm[id]").forEach((btn) => {
    btn.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      e.stopPropagation();
      const qid = ribbonToQatId(btn.id);
      if (!qatInfo(qid)) return;
      showCustomCtx(e.clientX, e.clientY, (menu, item, sep) => {
        if (isQatAdded(qid)) {
          menu.appendChild(item("从快速访问工具栏中删除", () => setQatAdded(qid, false), "close"));
        } else {
          menu.appendChild(item("添加到快速访问工具栏", () => {
            setQatAdded(qid, true);
            if (qatEl.classList.contains("hidden")) {
              qatEl.classList.remove("hidden");
              try { localStorage.setItem("pdfstudio-qat-hidden", "0"); } catch {}
            }
          }, "plus"));
        }
        sep();
        menu.appendChild(item("折叠 / 展开功能区", () => document.getElementById("ribbon-toggle").click(), "ribbon", "Ctrl+F1"));
        menu.appendChild(item("功能区显示选项…", () => document.getElementById("ribbon-display-btn").click(), "ribbon"));
        menu.appendChild(item("自定义功能区…", () => { if (UI.openBackstagePage) UI.openBackstagePage("options"); }, "settings"));
      });
    });
  });
  qatEl.addEventListener("contextmenu", (e) => {
    const b = e.target.closest("button");
    if (!b) return;
    e.preventDefault();
    e.stopPropagation();
    const id = b.dataset.qatProxy || b.id;
    showCustomCtx(e.clientX, e.clientY, (menu, item, sep) => {
      menu.appendChild(item("从快速访问工具栏中删除", () => setQatAdded(id, false), "close"));
      sep();
      menu.appendChild(item("自定义快速访问工具栏…", () => { const r = qatDropBtn.getBoundingClientRect(); openQatMenu(r.left, r.bottom + 4); }, "settings"));
    });
  });

  renderQat();

  /* ---------- 3. Backstage Save As bindings ---------- */
  UI.prepareSaveAs = prepareSaveAsPage;
  const syncSaveMode = () => { document.getElementById("save-mode").value = document.getElementById("sa-mode").value; };
  document.getElementById("sa-mode").addEventListener("change", syncSaveMode);
  const runSaveAsBrowse = async () => {
    syncSaveMode();
    const defaultPath = saveAsSuggestedPath(document.getElementById("sa-filename").value) || "document.pdf";
    const p = await saveDialog({ defaultPath, filters: [{ name: "PDF", extensions: ["pdf"] }] });
    if (!p) return;
    const ok = await doSave(true, p);
    if (ok) prepareSaveAsPage();
  };
  document.getElementById("sa-browse").onclick = runSaveAsBrowse;
  document.getElementById("sa-save-btn").onclick = async () => {
    syncSaveMode();
    const target = saveAsSuggestedPath(document.getElementById("sa-filename").value);
    if (!target) { await runSaveAsBrowse(); return; }
    const ok = await doSave(true, target);
    if (ok) prepareSaveAsPage();
  };
  document.getElementById("sa-encrypt-btn").onclick = () => {
    UI.closeBackstage();
    setTimeout(() => document.getElementById("btn-encrypt-save").click(), 0);
  };

  /* ---------- 4. Backstage Print preview & range settings ---------- */
  UI.preparePrint = () => { printPrevIdx = 0; renderPrintPreview(); };
  let printPrevIdx = 0;
  let printRenderSeq = 0;
  function parsePrintSelection() {
    const mode = document.querySelector('input[name="print-range"]:checked')?.value || "all";
    if (!S.numPages) return [];
    if (mode === "all") return Array.from({ length: S.numPages }, (_, i) => i + 1);
    if (mode === "current") return [Math.max(1, Math.min(S.numPages, S.currentPage || 1))];
    const out = new Set();
    for (const [s, e] of parseRanges(document.getElementById("print-custom-range").value)) {
      const lo = Math.max(1, Math.min(s, e));
      const hi = Math.min(S.numPages, Math.max(s, e));
      for (let p = lo; p <= hi && out.size < 5000; p++) out.add(p);
    }
    return [...out].sort((a, b) => a - b);
  }
  async function renderPrintPreview() {
    const pages = parsePrintSelection();
    const copiesRaw = Number(document.getElementById("print-copies").value);
    const copies = Math.max(1, Math.min(99, Math.floor(copiesRaw || 1)));
    const summary = document.getElementById("print-summary");
    const nowBtn = document.getElementById("print-now-btn");
    const img = document.getElementById("print-preview-img");
    const empty = document.getElementById("print-preview-empty");
    const ind = document.getElementById("print-page-indicator");
    if (!S.pdf) {
      nowBtn.disabled = true;
      summary.textContent = "请先打开要打印的 PDF。";
      img.style.display = "none"; empty.style.display = ""; empty.textContent = "打开 PDF 后可预览";
      ind.textContent = "-";
      return;
    }
    if (!pages.length) {
      nowBtn.disabled = true;
      summary.textContent = "自定义范围无效或超出页数（例如 1-3, 5）。";
      img.style.display = "none"; empty.style.display = ""; empty.textContent = "未选择可打印的页面";
      ind.textContent = "0 / 0";
      return;
    }
    nowBtn.disabled = false;
    summary.textContent = `共 ${S.numPages} 页 · 本次打印 ${pages.length} 页 × ${copies} 份（共 ${pages.length * copies} 张）`;
    if (printPrevIdx >= pages.length) printPrevIdx = 0;
    if (printPrevIdx < 0) printPrevIdx = pages.length - 1;
    const targetPage = pages[printPrevIdx];
    ind.textContent = `第 ${printPrevIdx + 1}/${pages.length} 张（PDF 第 ${targetPage} 页）`;
    const seq = ++printRenderSeq;
    try {
      const page = await S.pdf.getPage(targetPage);
      const vp = page.getViewport({ scale: 1.2 });
      const c = document.createElement("canvas");
      c.width = Math.floor(vp.width);
      c.height = Math.floor(vp.height);
      await page.render({ canvasContext: c.getContext("2d"), viewport: vp }).promise;
      if (seq !== printRenderSeq) return;
      img.src = c.toDataURL("image/png");
      img.style.display = "block";
      empty.style.display = "none";
    } catch (e) {
      if (seq !== printRenderSeq) return;
      console.warn("print preview render failed", e);
    }
  }
  document.querySelectorAll('input[name="print-range"]').forEach((r) => {
    r.addEventListener("change", () => {
      const mode = document.querySelector('input[name="print-range"]:checked')?.value;
      const ci = document.getElementById("print-custom-range");
      ci.disabled = mode !== "custom";
      if (mode === "custom") ci.focus();
      printPrevIdx = 0;
      renderPrintPreview();
    });
  });
  let prTimer = null;
  document.getElementById("print-custom-range").addEventListener("input", () => {
    clearTimeout(prTimer);
    prTimer = setTimeout(() => { printPrevIdx = 0; renderPrintPreview(); }, 180);
  });
  document.getElementById("print-copies").addEventListener("input", () => {
    clearTimeout(prTimer);
    prTimer = setTimeout(renderPrintPreview, 150);
  });
  document.getElementById("print-prev-page").onclick = () => { printPrevIdx -= 1; renderPrintPreview(); };
  document.getElementById("print-next-page").onclick = () => { printPrevIdx += 1; renderPrintPreview(); };
  document.getElementById("print-now-btn").onclick = () => {
    const pages = parsePrintSelection();
    const copies = Number(document.getElementById("print-copies").value) || 1;
    if (!pages.length) { setStatus("打印范围为空"); return; }
    executePrintJob(pages, copies);
  };

  /* ---------- 5. Status bar customization (right-click) ---------- */
  const SB_ITEMS = [
    { key: "status", label: "状态消息", sel: "#status-text" },
    { key: "page", label: "页码显示（点击跳转页）", sel: "#sb-page-group" },
    { key: "engine", label: "渲染引擎指示器", sel: "#sb-engine" },
    { key: "views", label: "页面视图切换按钮", sel: "#statusbar .sb-views" },
    { key: "zoom", label: "缩放滑块与百分比", sel: "#statusbar .zoomctl" },
  ];
  let sbState = { status: true, page: true, engine: true, views: true, zoom: true };
  try {
    const savedSb = JSON.parse(localStorage.getItem("pdfstudio-statusbar-items") || "null");
    if (savedSb && typeof savedSb === "object") sbState = { ...sbState, ...savedSb };
  } catch {}
  const applySbState = () => {
    SB_ITEMS.forEach(({ key, sel }) => {
      const el = document.querySelector(sel);
      if (el) el.hidden = sbState[key] === false;
    });
    try { localStorage.setItem("pdfstudio-statusbar-items", JSON.stringify(sbState)); } catch {}
  };
  applySbState();
  document.getElementById("statusbar").addEventListener("contextmenu", (e) => {
    e.preventDefault();
    showCustomCtx(e.clientX, e.clientY, (menu, item, sep) => {
      const cap = document.createElement("div");
      cap.className = "ctx-caption";
      cap.textContent = "自定义状态栏";
      menu.appendChild(cap);
      SB_ITEMS.forEach(({ key, label }) => {
        const b = item(label, () => { sbState[key] = sbState[key] === false; applySbState(); });
        const chk = document.createElement("span");
        chk.className = "mi-checkmark";
        chk.textContent = sbState[key] !== false ? "✓" : "";
        b.appendChild(chk);
        menu.appendChild(b);
      });
      sep();
      menu.appendChild(item("恢复默认状态栏", () => { sbState = { status: true, page: true, engine: true, views: true, zoom: true }; applySbState(); }, "undo"));
    });
  });
  document.getElementById("page-label").addEventListener("click", () => document.getElementById("btn-go-page").click());
  document.getElementById("page-label").addEventListener("keydown", (e) => {
    if (e.key === "Enter" || e.key === " ") { e.preventDefault(); document.getElementById("btn-go-page").click(); }
  });

  // Test/debug hooks (non-enumerable-friendly plain object)
  UI.nativeOffice = {
    qatItems: () => [...qatIds],
    setQatAdded,
    requestCloseWindow,
    syncMaxBtn,
    parsePrintSelection,
    sbState: () => ({ ...sbState }),
  };
})();



/* ============================================================
   Local Office Reference Shell — ScreenTips, launchers, tab-row actions,
   pin ribbon, backstage account/close/open behaviors
   ============================================================ */
(function officeLocalShell() {
  const $id = (id) => document.getElementById(id);

  // Initial empty-state markup for "关闭当前文档" restore
  const emptyHintHtml = $id("empty-hint") ? $id("empty-hint").outerHTML : '<div id="empty-hint"><div class="big">PDF Studio</div><button id="btn-empty-open" class="office-primary-btn">打开 PDF 文件</button></div>';

  const updateGreeting = () => {
    const el = $id("bs-greeting");
    if (!el) return;
    const h = new Date().getHours();
    el.textContent = h >= 5 && h < 12 ? "上午好" : h >= 12 && h < 18 ? "下午好" : "晚上好";
  };
  updateGreeting();

  ["bs-tab-recent", "bs-tab-pinned"].forEach((id) => {
    const b = $id(id);
    if (b) b.onclick = () => { UI.recentTab = b.dataset.rtab || "recent"; renderRecents(); };
  });
  renderRecents();

  // Backstage window controls proxy to real titlebar buttons
  document.querySelectorAll("[data-win-proxy]").forEach((b) => {
    b.onclick = (e) => { e.stopPropagation(); $id(b.dataset.winProxy)?.click(); };
  });
  const accOpt = $id("bs-acc-options");
  if (accOpt) accOpt.onclick = () => UI.showBsPage("options");

  // Also refresh greeting whenever backstage opens
  const bsEl = $id("backstage");
  new MutationObserver(() => { if (bsEl.classList.contains("open")) updateGreeting(); })
    .observe(bsEl, { attributes: true, attributeFilter: ["class"] });

  function resetWorkspaceToEmpty() {
  S.docId = null;
  S.pdf = null;
  S.docInfo = null;
  S.filePath = null;
  S.numPages = 0;
  S.currentPage = 1;
  S.viewScale = 1.0;
  S.annots = [];
  S.undoStack = [];
  S.redoStack = [];
  S.searchQuery = "";
  S.matches = [];
  S.searchIndex = 0;
  S.dirty = false;
  S.structUndoLen = 0;
  S.structRedoLen = 0;
  S._base64 = null;
  try { if (UI.reflowView && UI.reflowView.close) UI.reflowView.close(); } catch {}
  try { if (UI.tts && UI.tts.stop) UI.tts.stop(); } catch {}
  const zl = $id("zoom-label"); if (zl) zl.textContent = "100%";
  const zs = $id("zoom-slider"); if (zs) zs.value = 100;
  const viewer = $id("viewer");
  viewer.innerHTML = emptyHintHtml;
  const eb = $id("btn-empty-open");
  if (eb) eb.onclick = () => openFile();
  const thumbs = $id("thumbs");
  if (thumbs) thumbs.innerHTML = "";
  const srch = $id("search");
  if (srch) srch.value = "";
  const sc = $id("search-count");
  if (sc) sc.textContent = "";
  $id("doc-info").textContent = "未打开文档";
  $id("ctx-tab").style.display = "none";
  markDirty(false);
  updateUndoButtons();
  updatePageLabel();
  renderDocInfoPanel();
  renderRecents();
  if (UI.activateTab) UI.activateTab("home");
  UI.closeBackstage();
  setStatus("已关闭当前文档");
  }
  UI.resetWorkspaceToEmpty = resetWorkspaceToEmpty;

  // 关闭当前文档（含未保存确认，回到起始页）
  const fbCloseDoc = $id("fb-close-doc");
  if (fbCloseDoc) fbCloseDoc.onclick = async () => {
    if (UI.docTabs && UI.docTabs.has && UI.docTabs.has(S.docId)) {
      try { document.querySelector('#annotbar .tool[data-tool="none"]')?.click(); } catch {}
      await UI.docTabs.closeTab(S.docId);
      return;
    }
    if (S.dirty) {
      const choice = await openConfirmModal({
        title: "关闭前要保存更改吗？",
        message: "当前文档有尚未保存的更改。保存更改后再关闭，还是放弃更改？",
        buttons: [
          { label: "保存", value: "save", primary: true },
          { label: "不保存", value: "discard" },
          { label: "取消", value: "cancel" },
        ],
      });
      if (choice === "save") {
        const ok = await doSave(false);
        if (!ok) return;
      } else if (choice !== "discard") {
        return;
      }
    }
    try { document.querySelector('#annotbar .tool[data-tool="none"]')?.click(); } catch {}
    if (UI.docTabs) { UI.docTabs.onBackstageCloseAll(); return; }
    resetWorkspaceToEmpty();
  };

  // Tab-row right actions
  const tabComments = $id("btn-tab-comments");
  if (tabComments) tabComments.onclick = () => {
    const lp = $id("leftpanel");
    if (lp.classList.contains("closed")) $id("btn-show-panel")?.click();
    document.querySelector('.pnav[data-panel="comments"]')?.click();
    setStatus(S.annots.length ? `批注列表：共 ${S.annots.length} 条批注` : "批注列表为空，可在「批注」选项卡添加批注");
  };

  const expBtn = $id("btn-tab-export");
  const expMenu = $id("tab-export-menu");
  const closeExpMenu = () => { expMenu?.classList.remove("open"); expBtn?.setAttribute("aria-expanded", "false"); };
  if (expBtn && expMenu) {
    expBtn.onclick = (e) => {
      e.stopPropagation();
      if (expMenu.classList.contains("open")) { closeExpMenu(); return; }
      const r = expBtn.getBoundingClientRect();
      expMenu.classList.add("open");
      expBtn.setAttribute("aria-expanded", "true");
      const mw = expMenu.offsetWidth || 250;
      expMenu.style.left = Math.max(8, Math.min(r.right - mw, window.innerWidth - mw - 8)) + "px";
      expMenu.style.top = (r.bottom + 4) + "px";
    };
    expMenu.addEventListener("click", (e) => e.stopPropagation());
    document.addEventListener("click", (e) => { if (!expMenu.contains(e.target) && e.target !== expBtn) closeExpMenu(); });
    window.addEventListener("keydown", (e) => { if (e.key === "Escape") closeExpMenu(); }, true);
    window.addEventListener("resize", closeExpMenu);
  }
  const wireMenuRun = (id, fn) => { const el = $id(id); if (el) el.onclick = () => { closeExpMenu(); fn(); }; };
  wireMenuRun("tb-exp-text", () => $id("btn-export-text")?.click());
  wireMenuRun("tb-exp-pages", () => $id("btn-extract")?.click());
  wireMenuRun("tb-exp-pdfa", () => $id("btn-pdfa")?.click());
  wireMenuRun("tb-exp-more", () => UI.openBackstagePage("export"));

  // Pin button in floating peek ribbon
  const pinBtn = $id("btn-ribbon-pin");
  if (pinBtn) pinBtn.onclick = () => { $id("ribbon-toggle")?.click(); setStatus("功能区已固定到顶部"); };

  // Group dialog launchers (only on groups that open a dialog or settings)
  const launchers = [
    { label: "文件", tip: "另存为与保存选项", run: () => UI.openBackstagePage("saveas") },
    { label: "导航", tip: "跳转到指定页码", run: () => $id("btn-go-page")?.click() },
    { label: "缩放", tip: "切换到视图缩放设置", run: () => UI.activateTab("view") },
    { label: "查找", tip: "查找文档内容", run: () => { $id("search")?.focus(); } },
    { label: "快速批注", tip: "批注颜色与格式设置", run: () => { if ($id("ctx-tab")?.style.display !== "none") UI.activateTab("annotfmt"); else UI.activateTab("comment"); } },
    { label: "格式", tip: "批注线宽与透明度设置", run: () => $id("annot-width")?.focus() },
    { label: "管理", tip: "批注保存方式设置", run: () => $id("save-mode")?.focus() },
    { label: "页面装饰", tip: "添加文字水印", run: () => $id("btn-watermark")?.click() },
    { label: "文档属性", tip: "文档元数据属性设置", run: () => $id("btn-meta")?.click() },
    { label: "安全与脱敏", tip: "加密文档与权限设置", run: () => $id("btn-encrypt-save")?.click() },
  ];
  document.querySelectorAll(".rgroup").forEach((g) => {
    const lbl = g.querySelector(".rglabel")?.textContent.trim();
    const cfg = launchers.find((x) => x.label === lbl);
    if (!cfg) return;
    const b = document.createElement("button");
    b.type = "button";
    b.className = "rg-launcher";
    b.setAttribute("aria-label", cfg.tip);
    b.dataset.tipTitle = cfg.tip;
    b.dataset.tipDesc = `打开「${lbl}」组的相关设置。`;
    b.innerHTML = '<svg class="ic"><use href="#i-dlg"/></svg>';
    b.onclick = (e) => { e.stopPropagation(); cfg.run(); };
    g.appendChild(b);
  });

  /* ---------------- Fluent ScreenTips (local Word tooltip style) ---------------- */
  const TIP_DESC = {
    "btn-save": "将更改保存到当前 PDF 文件。",
    "btn-undo": "撤销上一步批注或编辑操作。",
    "btn-redo": "重做已撤销的操作。",
    "btn-qat-open": "从本机磁盘打开一份 PDF 文档。",
    "btn-qat-print": "预览并打印当前 PDF 文档。",
    "btn-theme": "在彩色、深灰色与黑色 Office 主题间切换。",
    "ribbon-display-btn": "选择完整显示、仅显示选项卡或自动隐藏功能区。",
    "btn-open": "从本机磁盘选择并打开 PDF 文件。",
    "btn-save-as": "打开「另存为」后台页，指定文件名与保存方式。",
    "btn-print": "打开打印后台页，可预览页面并设置份数与范围。",
    "btn-zoom-in": "放大页面视图以便查看细节。",
    "btn-zoom-out": "缩小页面视图以查看更多内容。",
    "btn-fit": "按当前窗口宽度自动调整页面缩放比例。",
    "btn-prev": "跳转到上一页文档内容。",
    "btn-next": "跳转到下一页文档内容。",
    "btn-go-page": "输入页码直接跳转到指定页面。",
    "btn-view-fitpage-home": "缩放页面使其完整显示在窗口内。",
    "btn-view-single-home": "以单页方式查看当前页面。",
    "btn-find-prev": "跳转到上一处匹配的搜索结果。",
    "btn-find-next": "跳转到下一处匹配的搜索结果。",
    "btn-rot-ccw": "将当前页向左旋转 90 度。",
    "btn-rot-cw": "将当前页向右旋转 90 度。",
    "btn-del-page": "从文档中删除当前页。",
    "btn-move-up": "将当前页在文档中向前移动一位。",
    "btn-move-down": "将当前页在文档中向后移动一位。",
    "btn-insert-blank": "在当前页之后插入一页空白页。",
    "btn-insert": "将另一份 PDF 的页面插入到指定位置。",
    "btn-merge": "把另一份 PDF 追加合并到当前文档末尾。",
    "btn-extract": "按页码范围提取页面并另存为新 PDF。",
    "btn-split": "按指定页码范围把文档拆分为多个文件。",
    "btn-watermark": "为文档页面添加半透明文字水印。",
    "btn-crop": "裁剪当前页面的四周边距。",
    "btn-stamp": "将本地 PNG/JPG 图片作为印章盖到页面上。",
    "btn-textedit": "分析并选中页面原文进行原地改写。",
    "btn-imageedit": "识别页面图片对象并替换或移动。",
    "btn-shapeedit": "识别线条/矩形路径并删除、改色或平移。",
    "btn-meta": "编辑标题、作者、主题与关键词元数据。",
    "btn-outline": "批量写入 PDF 书签大纲。",
    "btn-headerfooter": "为文档页面添加页眉、页脚与页码。",
    "btn-ocr": "识别当前页文字并生成不可见可搜索文字层。",
    "btn-optimize": "重压缩内容流并清理未引用对象以减小体积。",
    "btn-encrypt-save": "使用 AES-256 设置打开密码与权限密码。",
    "btn-remove-password": "解除文档的密码与权限保护，生成可自由编辑的未加密版本。",
    "btn-select-text": "启用后在页面上直接拖选并复制 PDF 文本。",
    "btn-redact": "永久删除区域内的文字并叠加黑框遮盖。",
    "btn-pdfa": "写入 PDF/A 标识与 sRGB OutputIntent 预处理。",
    "btn-pdfa-check": "检查文档的 PDF/A 结构合规项并给出报告。",
    "btn-export-text": "提取文档全部文本并保存为 .txt 文件。",
    "btn-copytext": "用 PDFium 精确抽取并复制当前页文字。",
    "btn-sign": "生成 RSA-2048/SHA-256 分离式完整性签名文件。",
    "btn-verify": "校验文档是否被篡改并核对 .sig 签名。",
    "btn-compare": "与另一份 PDF 逐页比对文本差异。",
    "btn-batch": "对多份 PDF 批量执行优化、水印、旋转或加密。",
    "btn-native": "在 PDFium 原生渲染与 pdf.js 渲染之间切换。",
    "sb-engine": "当前渲染引擎，点击切换 PDFium / pdf.js。",
    "zoom-dec": "缩小页面显示比例。",
    "zoom-inc": "放大页面显示比例。",
    "zoom-label": "点击恢复 100% 原始缩放比例。",
    "sb-view-single": "切换到单页视图。",
    "sb-view-cont": "切换到连续滚动视图。",
    "sb-view-fit": "整页适屏显示当前页面。",
    "win-min": "将窗口最小化到任务栏。",
    "win-max": "最大化窗口或还原到原始大小。",
    "win-close": "关闭 PDF Studio（未保存更改会先确认）。",
    "cmd-search": "输入关键词快速搜索并执行功能命令。",
    "page-label": "当前页码与总页数，点击可直接跳转页码。",
    "btn-tab-comments": "在左侧导航窗格中打开批注列表。",
    "btn-tab-export": "导出文本、提取页面或进行 PDF/A 归档。",
    "btn-ribbon-pin": "退出浮动预览，将功能区固定显示在顶部。",
  };
  const TOOL_DESC = {
    highlight: "在页面上拖动框选高亮文本区域。",
    rect: "在页面上拖动绘制矩形批注。",
    ink: "在页面上自由手绘书写或圈画。",
    text: "在页面上点击位置并输入文字批注。",
    measure: "在页面上画线测量距离（显示 pt 与 mm）。",
    none: "返回选择光标模式，退出批注工具。",
  };
  const LAUNCHER_LABEL = { "btn-exit-tool": "完成当前批注操作并返回选择光标。" };

  const stEl = document.createElement("div");
  stEl.id = "office-screentip";
  stEl.setAttribute("role", "tooltip");
  stEl.innerHTML = '<div class="st-title"></div><div class="st-desc"></div>';
  document.body.appendChild(stEl);
  const stTitle = stEl.querySelector(".st-title");
  const stDesc = stEl.querySelector(".st-desc");

  let tipTimer = null;
  let tipTarget = null;

  const migrateTitle = (el) => {
    if (!el || el.nodeType !== 1) return;
    const t = el.getAttribute("title");
    if (t) {
      if (!el.dataset.tipTitle) el.dataset.tipTitle = t;
      el.removeAttribute("title");
      if (!el.getAttribute("aria-label") && !el.textContent.trim()) el.setAttribute("aria-label", t);
    }
  };
  // Migrate existing buttons inside #app so native browser tooltip never fires
  document.querySelectorAll("#app [title]").forEach(migrateTitle);

  const parseTipTitle = (raw) => {
    let s2 = (raw || "").trim();
    let shortcut = "";
    const m = s2.match(/\s*[（(]\s*((?:Ctrl|Alt|Shift|F\d+|Esc|Enter)\b[^)）]*)[)）]\s*$/i);
    if (m) {
      shortcut = m[1].trim();
      s2 = s2.slice(0, m.index).trim();
    }
    if (!shortcut) {
      const m2 = s2.match(/\s+(Ctrl\+[^\s]+|Alt\+[^\s]+|F\d{1,2}|Esc)$/i);
      if (m2) { shortcut = m2[1]; s2 = s2.slice(0, m2.index).trim(); }
    }
    return { title: s2 || "命令", shortcut };
  };

  const hideTip = () => {
    clearTimeout(tipTimer);
    tipTimer = null;
    tipTarget = null;
    stEl.classList.remove("open");
  };

  const modalActive = () => {
    return !$id("text-modal").classList.contains("hidden") ||
           !$id("confirm-modal").classList.contains("hidden") ||
           $id("backstage").classList.contains("open") ||
           document.getElementById("keytips-root")?.children.length > 0;
  };

  const showTipFor = (el) => {
    if (!document.body.contains(el) || modalActive()) return;
    const r = el.getBoundingClientRect();
    if (!r.width || !r.height) return;
    const raw = el.dataset.tipTitle || el.getAttribute("title") || el.textContent.trim().split("\n")[0];
    const { title, shortcut } = parseTipTitle(raw);
    stTitle.textContent = shortcut ? `${title} (${shortcut})` : title;
    const desc = el.dataset.tipDesc || TIP_DESC[el.id] || (el.dataset.tool ? TOOL_DESC[el.dataset.tool] : "") || LAUNCHER_LABEL[el.id] || "";
    stDesc.textContent = desc;
    stDesc.style.display = desc ? "" : "none";
    stEl.classList.add("open");
    // Measure after content set
    const w = stEl.offsetWidth;
    const h = stEl.offsetHeight;
    let left = Math.min(Math.max(8, r.left), window.innerWidth - w - 8);
    let top = r.bottom + 8;
    if (top + h > window.innerHeight - 8) top = Math.max(8, r.top - h - 8);
    stEl.style.left = left + "px";
    stEl.style.top = top + "px";
  };

  document.addEventListener("mouseover", (e) => {
    const el = e.target.closest && e.target.closest("button, [role='button']");
    if (!el) { hideTip(); return; }
    if (!el.closest("#app") || el.closest(".fluent-dropdown, .fluent-menu, #cmd-results")) { hideTip(); return; }
    if (modalActive()) { hideTip(); return; }
    migrateTitle(el);
    if (tipTarget === el && stEl.classList.contains("open")) return;
    hideTip();
    tipTarget = el;
    tipTimer = setTimeout(() => { tipTimer = null; showTipFor(el); }, 450);
  }, true);

  document.addEventListener("mouseout", (e) => {
    if (!tipTarget) return;
    if (e.relatedTarget && tipTarget.contains(e.relatedTarget)) return;
    if (e.target === tipTarget || tipTarget.contains(e.target)) hideTip();
  }, true);

  ["mousedown", "wheel", "keydown", "resize", "blur"].forEach((evt) => {
    window.addEventListener(evt, hideTip, true);
  });
  document.addEventListener("scroll", hideTip, true);
})();


/* ============================================================
   Canvas Region Selection & Office Interaction Plus
   (Simplified Ribbon, Split Buttons, InfoBar)
   ============================================================ */
function pagePdfBounds(obj) {
  const vp = obj.viewport;
  const [ax, ay] = vp.convertToPdfPoint(0, 0);
  const [bx, by] = vp.convertToPdfPoint(vp.width, vp.height);
  return { minX: Math.min(ax, bx), minY: Math.min(ay, by), maxX: Math.max(ax, bx), maxY: Math.max(ay, by) };
}

function marginsFromRect(obj, rect) {
  const b = pagePdfBounds(obj);
  const r2 = (n) => Math.round(Math.max(0, n) * 10) / 10;
  const x0 = Math.max(b.minX, Math.min(b.maxX, rect[0]));
  const y0 = Math.max(b.minY, Math.min(b.maxY, rect[1]));
  const x1 = Math.max(x0, Math.min(b.maxX, rect[0] + rect[2]));
  const y1 = Math.max(y0, Math.min(b.maxY, rect[1] + rect[3]));
  return {
    left: r2(x0 - b.minX),
    bottom: r2(y0 - b.minY),
    right: r2(b.maxX - x1),
    top: r2(b.maxY - y1),
  };
}

let activeRegionCancel = null;

function pickRegion(opts = {}) {
  if (activeRegionCancel) activeRegionCancel();
  return new Promise((resolve) => {
    if (!S.pdf || !S.pageObjs.length) { resolve(null); return; }
    if (S.tool !== "none") {
      try { document.querySelector('#annotbar .tool[data-tool="none"]')?.click(); } catch {}
    }

    const mode = opts.mode || "rect";
    const multi = !!opts.multi;
    const showOk = !!opts.showOk || (multi && opts.showOk !== false);
    const selected = [];
    let lockedPage = null;
    let finished = false;
    const overlays = [];

    const tb = document.createElement("div");
    tb.id = "region-toolbar";
    tb.innerHTML = `
      <div class="rt-info">
        <div class="rt-title"></div>
        <div class="rt-hint"></div>
        <div class="rt-live"></div>
      </div>
      <div class="rt-btns">
        ${opts.extraLabel ? '<button type="button" class="office-secondary-btn rt-extra"></button>' : ""}
        ${showOk ? '<button type="button" class="office-primary-btn rt-ok" disabled></button>' : ""}
        <button type="button" class="office-secondary-btn rt-cancel">取消 (Esc)</button>
      </div>`;
    document.body.appendChild(tb);
    tb.querySelector(".rt-title").textContent = opts.title || "框选区域";
    tb.querySelector(".rt-hint").textContent = opts.hint || "在页面上按住左键拖动，Esc 取消";
    const liveEl = tb.querySelector(".rt-live");
    const okBtn = tb.querySelector(".rt-ok");
    if (okBtn) okBtn.textContent = opts.okLabel || "确认";

    const cleanup = () => {
      overlays.forEach((o) => o.remove());
      tb.remove();
      window.removeEventListener("keydown", onKeyDown, true);
      activeRegionCancel = null;
      window.__regionPickActive = false;
    };
    const finish = (val) => {
      if (finished) return;
      finished = true;
      cleanup();
      resolve(val);
    };
    activeRegionCancel = () => finish(null);
    window.__regionPickActive = true;

    const onKeyDown = (e) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopImmediatePropagation();
        finish(null);
      }
    };
    window.addEventListener("keydown", onKeyDown, true);

    const toPdfPoint = (obj, overlay, clientX, clientY) => {
      const r = overlay.getBoundingClientRect();
      const vx = (clientX - r.left) * (obj.viewport.width / r.width);
      const vy = (clientY - r.top) * (obj.viewport.height / r.height);
      const [px, py] = obj.viewport.convertToPdfPoint(vx, vy);
      return { vx, vy, px, py };
    };

    S.pageObjs.forEach((obj) => {
      if (!obj.wrapper || !obj.wrapper.getBoundingClientRect().width) return;
      const ov = document.createElement("div");
      ov.className = "region-overlay";
      ov.dataset.page = obj.pageNumber;
      obj.wrapper.appendChild(ov);
      overlays.push(ov);

      if (mode === "point") {
        const marker = document.createElement("div");
        marker.className = "region-point-marker";
        marker.style.display = "none";
        ov.appendChild(marker);
        ov.addEventListener("pointermove", (e) => {
          const p = toPdfPoint(obj, ov, e.clientX, e.clientY);
          const r = ov.getBoundingClientRect();
          marker.style.display = "";
          marker.style.left = ((e.clientX - r.left) * (obj.viewport.width / r.width)) + "px";
          marker.style.top = ((e.clientY - r.top) * (obj.viewport.height / r.height)) + "px";
          liveEl.textContent = `X ${p.px.toFixed(1)} pt, Y ${p.py.toFixed(1)} pt`;
        });
        ov.addEventListener("pointerleave", () => { marker.style.display = "none"; });
        ov.addEventListener("pointerdown", (e) => {
          if (e.button !== 0) return;
          e.preventDefault(); e.stopPropagation();
          const p = toPdfPoint(obj, ov, e.clientX, e.clientY);
          finish({ page: obj.pageNumber, point: [Math.round(p.px * 10) / 10, Math.round(p.py * 10) / 10] });
        });
        return;
      }

      let curDrag = null;

      const renderBoxRect = (boxEl, startVx, startVy, curVx, curVy, vp) => {
        const left = Math.min(startVx, curVx);
        const top = Math.min(startVy, curVy);
        const w = Math.abs(curVx - startVx);
        const h = Math.abs(curVy - startVy);
        const scale = vp.width ? (vp.width / (vp.width)) : 1;
        boxEl.style.left = left + "px";
        boxEl.style.top = top + "px";
        boxEl.style.width = w + "px";
        boxEl.style.height = h + "px";
        return { left, top, w, h };
      };

      ov.addEventListener("pointerdown", (e) => {
        if (e.button !== 0 || finished) return;
        if (multi && lockedPage !== null && obj.pageNumber !== lockedPage) {
          liveEl.textContent = `请在第 ${lockedPage} 页内继续框选（单批次限同一页）`;
          return;
        }
        e.preventDefault(); e.stopPropagation();
        try { ov.setPointerCapture(e.pointerId); } catch {}
        const r = ov.getBoundingClientRect();
        const startVx = (e.clientX - r.left) * (obj.viewport.width / r.width);
        const startVy = (e.clientY - r.top) * (obj.viewport.height / r.height);
        const p0 = obj.viewport.convertToPdfPoint(startVx, startVy);
        const el = document.createElement("div");
        el.className = "region-live-box";
        const tag = document.createElement("div");
        tag.className = "region-dim-tag";
        el.appendChild(tag);
        ov.appendChild(el);
        curDrag = { pointerId: e.pointerId, startVx, startVy, startPx: p0[0], startPy: p0[1], el, tag, curRect: [p0[0], p0[1], 0, 0] };
      });

      ov.addEventListener("pointermove", (e) => {
        if (!curDrag || e.pointerId !== curDrag.pointerId) return;
        const p = toPdfPoint(obj, ov, e.clientX, e.clientY);
        const wCss = Math.abs(p.vx - curDrag.startVx);
        const hCss = Math.abs(p.vy - curDrag.startVy);
        const leftCss = Math.min(curDrag.startVx, p.vx);
        const topCss = Math.min(curDrag.startVy, p.vy);
        // Render in CSS pixels relative to overlay (viewport CSS size equals overlay rect size)
        const cssFactor = ov.getBoundingClientRect().width ? (ov.getBoundingClientRect().width / obj.viewport.width) : 1;
        curDrag.el.style.left = (leftCss * cssFactor) + "px";
        curDrag.el.style.top = (topCss * cssFactor) + "px";
        curDrag.el.style.width = (wCss * cssFactor) + "px";
        curDrag.el.style.height = (hCss * cssFactor) + "px";

        const rx = Math.min(curDrag.startPx, p.px);
        const ry = Math.min(curDrag.startPy, p.py);
        const rw = Math.abs(p.px - curDrag.startPx);
        const rh = Math.abs(p.py - curDrag.startPy);
        curDrag.curRect = [rx, ry, rw, rh];
        const tagText = `${Math.round(rw)} × ${Math.round(rh)} pt`;
        curDrag.tag.textContent = tagText;
        liveEl.textContent = opts.formatLive ? opts.formatLive(curDrag.curRect, obj.pageNumber) : tagText;
      });

      const endDrag = (e, cancelled) => {
        if (!curDrag || (e && e.pointerId !== curDrag.pointerId)) return;
        try { ov.releasePointerCapture(curDrag.pointerId); } catch {}
        const d = curDrag;
        curDrag = null;
        const [rx, ry, rw, rh] = d.curRect;
        const round1 = (n) => Math.round(n * 10) / 10;
        if (cancelled || rw < 4 || rh < 4) {
          d.el.remove();
          return;
        }
        const rect = [round1(rx), round1(ry), round1(rw), round1(rh)];
        if (mode === "point") { finish({ page: obj.pageNumber, point: [rect[0], rect[1]] }); return; }
        if (multi) {
          lockedPage = obj.pageNumber;
          d.el.className = "region-done-box";
          d.tag.remove();
          d.el.dataset.idx = String(selected.length + 1);
          const del = document.createElement("button");
          del.type = "button";
          del.className = "rb-del";
          del.textContent = "×";
          del.title = "移除此选区";
          del.onclick = (ev) => {
            ev.stopPropagation();
            const idx = selected.indexOf(recEntry);
            if (idx >= 0) selected.splice(idx, 1);
            d.el.remove();
            selected.forEach((entry, i) => { entry.el.dataset.idx = String(i + 1); });
            if (okBtn) okBtn.disabled = selected.length === 0;
            liveEl.textContent = `已框选 ${selected.length} 处区域`;
            if (!selected.length) lockedPage = null;
          };
          const recEntry = { rect, page: obj.pageNumber, el: d.el };
          selected.push(recEntry);
          d.el.appendChild(del);
          if (okBtn) okBtn.disabled = false;
          liveEl.textContent = `已框选 ${selected.length} 处区域`;
          return;
        }
        finish({ page: obj.pageNumber, rects: [rect] });
      };
      ov.addEventListener("pointerup", (e) => endDrag(e, false));
      ov.addEventListener("pointercancel", (e) => endDrag(e, true));
    });

    if (okBtn) {
      okBtn.onclick = () => {
        if (!selected.length) return;
        finish({ page: selected[0].page, rects: selected.map((s) => s.rect) });
      };
    }
    tb.querySelector(".rt-cancel").onclick = () => finish(null);
    const exBtn = tb.querySelector(".rt-extra");
    if (exBtn) {
      exBtn.textContent = opts.extraLabel;
      exBtn.onclick = () => {
        const cb = opts.onExtra;
        finish(null);
        if (typeof cb === "function") setTimeout(() => cb(), 30);
      };
    }
  });
}

(function officeInteractionPlus() {
  const $id = (id) => document.getElementById(id);

  /* ---------------- 1. Office InfoBar API ---------------- */
  const ibEl = $id("office-infobar");
  const ibText = $id("ib-text");
  const ibAction = $id("ib-action");
  const ibClose = $id("ib-close");
  const hideInfoBar = () => ibEl && ibEl.classList.add("hidden");
  const showInfoBar = (text, opts = {}) => {
    if (!ibEl) return;
    ibText.textContent = text || "";
    ibEl.classList.toggle("warn", opts.kind === "warn");
    ibEl.classList.remove("hidden");
    if (opts.actionLabel) {
      ibAction.textContent = opts.actionLabel;
      ibAction.style.display = "";
      ibAction.onclick = () => { if (typeof opts.onAction === "function") opts.onAction(); };
    } else {
      ibAction.style.display = "none";
      ibAction.onclick = null;
    }
  };
  UI.showInfoBar = showInfoBar;
  UI.hideInfoBar = hideInfoBar;
  if (ibClose) ibClose.onclick = hideInfoBar;

  /* ---------------- 2. Simplified Ribbon ---------------- */
  const simpStrip = $id("simplified-strip");
  const simpMenu = document.createElement("div");
  simpMenu.id = "simp-group-menu";
  document.body.appendChild(simpMenu);
  let simpOpenBtn = null;

  const closeSimpMenu = () => {
    simpMenu.classList.remove("open");
    if (simpOpenBtn) simpOpenBtn.classList.remove("open");
    simpOpenBtn = null;
  };

  const makeMenuRow = (label, fn, iconHref, kbdText) => {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "menu-row";
    b.innerHTML = (iconHref ? `<span class="mi-ic"><svg class="ic"><use href="${iconHref}"/></svg></span>` : "") +
      `<span class="mi-label"></span>${kbdText ? `<span class="mi-kbd"></span>` : ""}`;
    b.querySelector(".mi-label").textContent = label;
    if (kbdText) b.querySelector(".mi-kbd").textContent = kbdText;
    b.onclick = (ev) => { ev.stopPropagation(); closeSimpMenu(); closeSplitMenu(); fn(); };
    return b;
  };

  const getGroupButtons = (g) => {
    return [...g.querySelectorAll("button.rbig, button.rsm")].filter((b) => {
      if (b.classList.contains("swatch") || b.classList.contains("rg-launcher")) return false;
      if (b.closest(".rb-caret")) return false;
      if (b.closest('[style*="display: none"]')) return false;
      if (b.closest('.rgroup-collapsed')) return false;
      if (b.style.display === "none") return false;
      return true;
    });
  };

  const buildSimplifiedStrip = () => {
    if (!simpStrip) return;
    simpStrip.innerHTML = "";
    closeSimpMenu();
    if (document.body.dataset.ribbonLayout !== "simplified") return;
    const panel = document.querySelector(".rpanel.active");
    if (!panel) return;

    panel.querySelectorAll(".rgroup").forEach((g) => {
      const label = g.querySelector(".rglabel")?.textContent.trim() || "命令";
      const btns = getGroupButtons(g);
      const swatches = [...g.querySelectorAll(".swatch[data-swatch-color]")];

      if (btns.length === 0 && swatches.length === 0) return;

      // 1-2 simple command buttons without extra non-button controls render inline like Office Simplified Ribbon
      const hasOtherControls = !!g.querySelector("input:not([type='color']), select, textarea");
      if (btns.length >= 1 && btns.length <= 2 && !hasOtherControls && swatches.length === 0) {
        btns.forEach((orig) => {
          const b = document.createElement("button");
          b.type = "button";
          b.className = "simp-cmd-btn" + (orig.classList.contains("active") ? " active" : "");
          const use = orig.querySelector("use");
          const icon = use ? use.getAttribute("href") : "#i-ribbon";
          const lbl = orig.querySelector("span:not(.rb-caret)")?.textContent.trim() || orig.textContent.trim();
          b.innerHTML = `<svg class="ic"><use href="${icon}"/></svg><span></span>`;
          b.querySelector("span").textContent = lbl;
          b.onclick = () => { orig.click(); setTimeout(buildSimplifiedStrip, 30); };
          if (orig._splitBuildItems) {
            b.classList.add("has-split");
            const sc = document.createElement("span");
            sc.className = "rb-caret";
            sc.textContent = "▾";
            sc.onclick = (ev) => { ev.stopPropagation(); ev.preventDefault(); openSplitMenu(b, orig._splitBuildItems()); };
            b.appendChild(sc);
          }
          simpStrip.appendChild(b);
        });
        simpStrip.insertAdjacentHTML("beforeend", '<span class="simp-sep"></span>');
        return;
      }

      const gb = document.createElement("button");
      gb.type = "button";
      gb.className = "simp-group-btn";
      const firstUse = btns[0]?.querySelector("use");
      const icon = firstUse ? firstUse.getAttribute("href") : "#i-ribbon";
      gb.innerHTML = `<svg class="ic"><use href="${icon}"/></svg><span class="simp-lbl"></span><svg class="ic simp-caret"><use href="#i-chevron"/></svg>`;
      gb.querySelector(".simp-lbl").textContent = label;
      gb.onclick = (e) => {
        e.stopPropagation();
        if (simpOpenBtn === gb && simpMenu.classList.contains("open")) { closeSimpMenu(); return; }
        closeSplitMenu();
        closeSimpMenu();
        simpOpenBtn = gb;
        gb.classList.add("open");
        simpMenu.innerHTML = "";

        if (swatches.length) {
          const grid = document.createElement("div");
          grid.className = "simp-swatch-grid";
          swatches.forEach((sw) => {
            const sb = document.createElement("button");
            sb.type = "button";
            sb.className = "sw";
            sb.style.background = sw.dataset.swatchColor;
            sb.title = sw.dataset.tipTitle || sw.title || sw.dataset.swatchColor;
            sb.onclick = (ev) => { ev.stopPropagation(); sw.click(); closeSimpMenu(); };
            grid.appendChild(sb);
          });
          simpMenu.appendChild(grid);
        }
        btns.forEach((orig) => {
          const use = orig.querySelector("use");
          const iconHref = use ? use.getAttribute("href") : "#i-ribbon";
          const lbl = orig.querySelector("span:not(.rb-caret)")?.textContent.trim() || orig.textContent.trim();
          const row = makeMenuRow(lbl, () => { orig.click(); setTimeout(buildSimplifiedStrip, 30); }, iconHref);
          row.classList.toggle("active", orig.classList.contains("active"));
          simpMenu.appendChild(row);
          if (orig._splitBuildItems) {
            for (const it of orig._splitBuildItems()) {
              if (it === "-" || it.heading || !it.label) continue;
              simpMenu.appendChild(makeMenuRow(`↳ ${it.label}`, () => { it.run(); setTimeout(buildSimplifiedStrip, 30); }, it.icon || iconHref, it.kbd));
            }
          }
        });
        simpMenu.classList.add("open");
        const r = gb.getBoundingClientRect();
        const mw = simpMenu.offsetWidth || 250;
        const mh = simpMenu.offsetHeight || 200;
        simpMenu.style.left = Math.max(8, Math.min(r.left, window.innerWidth - mw - 8)) + "px";
        simpMenu.style.top = (r.bottom + mh + 8 > window.innerHeight ? Math.max(8, r.top - mh - 4) : r.bottom + 4) + "px";
      };
      simpStrip.appendChild(gb);
    });
    requestAnimationFrame(() => { if (UI.refreshRibbonHeight) UI.refreshRibbonHeight(); });
  };

  const applyRibbonLayout = (mode, persist = true) => {
    if (!["classic", "simplified"].includes(mode)) mode = "classic";
    document.body.dataset.ribbonLayout = mode;
    document.querySelectorAll("#ribbon-display-menu [data-rlayout]").forEach((b) => {
      const on = b.dataset.rlayout === mode;
      b.classList.toggle("active", on);
      b.setAttribute("aria-checked", on ? "true" : "false");
      const chk = b.querySelector(".mi-check");
      if (chk) chk.textContent = on ? "✓" : "";
    });
    document.querySelectorAll("[data-rlayout-opt]").forEach((b) => b.classList.toggle("active", b.dataset.rlayoutOpt === mode));
    if (persist) { try { localStorage.setItem("pdfstudio-ribbon-layout", mode); } catch {} }
    closeSimpMenu();
    if (UI.fitRibbon) UI.fitRibbon();
    buildSimplifiedStrip();
    if (UI.refreshRibbonHeight) requestAnimationFrame(() => UI.refreshRibbonHeight());
    if (persist) setStatus(mode === "simplified" ? "已切换到简化功能区（单行下拉布局）" : "已切换到经典功能区");
  };
  UI.setRibbonLayout = applyRibbonLayout;
  window.getRibbonLayout = () => document.body.dataset.ribbonLayout || "classic";

  document.querySelectorAll("[data-rlayout]").forEach((b) => {
    b.onclick = () => {
      applyRibbonLayout(b.dataset.rlayout);
      // Keep ribbon display menu open behavior consistent? Office closes display menu on mode selection
      $id("ribbon-display-menu")?.classList.remove("open");
      const db = $id("ribbon-display-btn");
      if (db) { db.classList.remove("active"); db.setAttribute("aria-expanded", "false"); }
    };
  });
  document.querySelectorAll("[data-rlayout-opt]").forEach((b) => { b.onclick = () => applyRibbonLayout(b.dataset.rlayoutOpt); });

  applyRibbonLayout(localStorage.getItem("pdfstudio-ribbon-layout") || "classic", false);

  document.querySelectorAll(".rpanel").forEach((p) => {
    new MutationObserver(() => { if (document.body.dataset.ribbonLayout === "simplified") buildSimplifiedStrip(); })
      .observe(p, { attributes: true, attributeFilter: ["class"] });
  });
  document.addEventListener("click", (e) => {
    if (!simpMenu.contains(e.target) && !(e.target.closest && e.target.closest(".simp-group-btn"))) closeSimpMenu();
  });
  window.addEventListener("keydown", (e) => { if (e.key === "Escape") closeSimpMenu(); }, true);

  /* ---------------- 3. Split / Dropdown buttons on classic ribbon ---------------- */
  const splitMenu = document.createElement("div");
  splitMenu.id = "split-menu";
  document.body.appendChild(splitMenu);
  let splitBtnRef = null;

  function closeSplitMenu() {
    splitMenu.classList.remove("open");
    splitBtnRef = null;
  }

  const openSplitMenu = (btn, items) => {
    splitMenu.innerHTML = "";
    items.forEach((it) => {
      if (it === "-") { splitMenu.appendChild(Object.assign(document.createElement("div"), { className: "sep" })); return; }
      if (it.heading) {
        const cap = document.createElement("div");
        cap.className = "menu-caption";
        cap.textContent = it.heading;
        splitMenu.appendChild(cap);
        return;
      }
      splitMenu.appendChild(makeMenuRow(it.label, it.run, it.icon, it.kbd));
    });
    splitMenu.classList.add("open");
    const r = btn.getBoundingClientRect();
    const mw = splitMenu.offsetWidth || 240;
    const mh = splitMenu.offsetHeight || 200;
    splitMenu.style.left = Math.max(8, Math.min(r.left, window.innerWidth - mw - 8)) + "px";
    splitMenu.style.top = (r.bottom + mh + 8 > window.innerHeight ? Math.max(8, r.top - mh - 4) : r.bottom + 4) + "px";
    splitBtnRef = btn;
  };

  const attachSplit = (btn, buildItems) => {
    if (!btn || btn.querySelector(".rb-caret")) return;
    btn._splitBuildItems = buildItems;
    const c = document.createElement("span");
    c.className = "rb-caret";
    c.setAttribute("aria-hidden", "true");
    c.innerHTML = '<svg class="ic" viewBox="0 0 24 24" style="fill:none;stroke:currentColor;stroke-width:1.8"><path d="M6 9l6 6 6-6"/></svg>';
    c.onclick = (e) => {
      e.stopPropagation();
      e.preventDefault();
      if (splitMenu.classList.contains("open") && splitBtnRef === btn) { closeSplitMenu(); return; }
      closeSimpMenu();
      openSplitMenu(btn, buildItems());
    };
    btn.classList.add("has-split");
    btn.appendChild(c);
  };

  attachSplit($id("btn-open"), () => {
    const items = [
      { label: "打开 PDF…", icon: "#i-open", kbd: "Ctrl+O", run: () => openFile() },
    ];
    const rec = getRecent().slice(0, 4);
    if (rec.length) {
      items.push({ heading: "最近使用" });
      rec.forEach((it) => {
        items.push({ label: it.name || it.path.split(/[\\/]/).pop(), icon: "#i-filepdf", run: () => { UI.closeBackstage(); openPath(it.path); } });
      });
    }
    items.push("-", { label: "打开与最近列表…", icon: "#i-ribbon", run: () => UI.openBackstagePage("open") });
    return items;
  });

  attachSplit($id("btn-save-as"), () => [
    { label: "另存为 PDF（后台设置）", icon: "#i-saveas", run: () => UI.openBackstagePage("saveas") },
    "-",
    { label: "导出文本 (.txt)…", icon: "#i-text", run: () => $id("btn-export-text")?.click() },
    { label: "PDF/A 归档预处理", icon: "#i-shield", run: () => $id("btn-pdfa")?.click() },
    { label: "Web 优化线性化 PDF（Fast Web View）…", icon: "#i-optimize", run: () => UI.runLinearizeFlow?.() },
    { label: "可信文档时间戳（RFC 3161）…", icon: "#i-verify", run: () => UI.openDocTimestampDialog?.() },
  ]);

  attachSplit($id("btn-print"), () => [
    { label: "打印预览与页码设置…", icon: "#i-print", kbd: "Ctrl+P", run: () => UI.openBackstagePage("print") },
    { label: "仅打印当前页…", icon: "#i-single", run: () => {
      const r = document.querySelector('input[name="print-range"][value="current"]');
      if (r) { r.checked = true; r.dispatchEvent(new Event("change", { bubbles: true })); }
      UI.openBackstagePage("print");
    } },
  ]);

  attachSplit($id("btn-crop"), () => [
    { label: "在画布上框选保留区域", icon: "#i-crop", run: () => cropByCanvas() },
    { label: "输入四周边距数值 (pt)…", icon: "#i-settings", run: () => openCropMarginsDialog() },
  ]);

  attachSplit($id("btn-redact"), () => [
    { label: "在画布上连续框选涂黑", icon: "#i-redact", run: () => redactByCanvas() },
    { label: "手动输入区域坐标…", icon: "#i-settings", run: () => openManualRedactDialog() },
  ]);

  attachSplit($id("btn-fit"), () => [
    ...[50, 75, 100, 150, 200, 300].map((pct) => ({ label: `缩放到 ${pct}%`, icon: "#i-fit", run: () => setScale(pct / 100) })),
    "-",
    { label: "适合窗口宽度", icon: "#i-fit", run: () => $id("btn-fit")?.click() },
    { label: "整页适屏显示", icon: "#i-fitpage", run: () => $id("btn-view-fitpage-home")?.click() },
  ]);

  // P2: fold low-frequency signature & conversion variants into split-button dropdowns.
  {
    const park = document.createElement("div");
    park.id = "ribbon-split-park";
    park.style.display = "none";
    {
      document.body.appendChild(park);
      for (const id of ["btn-sign", "btn-visiblesign", "btn-verify"]) {
        const b = $id(id); if (b) park.appendChild(b);
      }
      const lxCmds = [
        ["btn-latex-formula", "插入 LaTeX 数学公式", () => UI.openLatexFormulaDialog?.()],
        ["btn-latex-compile", "LaTeX 编译与预览 .tex 文档", () => UI.openLatexCompileDialog?.()],
        ["btn-latex-export", "导出为 LaTeX tex 源文件", () => UI.runLatexExportFlow?.()],
        ["btn-latex-import", "导入外部公式图片或 PDF", () => UI.openLatexImportDialog?.()],
      ];
      for (const [id, label, fn] of lxCmds) {
        const b = document.createElement("button");
        b.type = "button"; b.id = id; b.className = "rsm"; b.textContent = label; b.dataset.cat = "转换";
        b.onclick = fn;
        park.appendChild(b);
      }
    }
    attachSplit($id("btn-pades-sign"), () => [
      { label: "PAdES 数字签名（证书 / PFX，支持 TSA 时间戳）…", icon: "#i-sign", run: () => $id("btn-pades-sign")?.click() },
      { label: "快速数字签署（基础签名）", icon: "#i-sign", kbd: UI.getShortcutLabel?.("sign-basic") || undefined, run: () => $id("btn-sign")?.click() },
      { label: "添加可见签名（外观图章）…", icon: "#i-sign", kbd: UI.getShortcutLabel?.("visiblesign") || undefined, run: () => $id("btn-visiblesign")?.click() },
      "-",
      { label: "添加可信文档时间戳（RFC 3161）…", icon: "#i-verify", run: () => UI.openDocTimestampDialog?.() },
      { label: "归档 LTV 验证材料（/DSS）…", icon: "#i-shield", run: () => UI.runLtvArchiveFlow?.() },
    ]);
    attachSplit($id("btn-pades-verify"), () => [
      { label: "验证数字签名与可信时间戳（完整报告）…", icon: "#i-verify", run: () => $id("btn-pades-verify")?.click() },
      { label: "基础签名完整性验签", icon: "#i-verify", run: () => $id("btn-verify")?.click() },
    ]);

    attachSplit($id("btn-pdf-to-docx"), () => [
      { label: "Word (.docx) — 版式优先保留原页", icon: "#i-export", run: () => UI.convertPresets?.docx("layout") },
      { label: "Word (.docx) — 流式重排连续段落", icon: "#i-text", run: () => UI.convertPresets?.docx("flow") },
      "-",
      { heading: "更多文档导出格式" },
      { label: "RTF 富文本 (.rtf)", icon: "#i-export", run: () => UI.runExtraExportPreset?.("rtf") },
      { label: "HTML 网页 (.html)", icon: "#i-export", run: () => UI.runExtraExportPreset?.("html") },
      { label: "EPUB 3 电子书 (.epub)", icon: "#i-export", run: () => UI.runExtraExportPreset?.("epub") },
      { label: "SVG 矢量图 (.svg)", icon: "#i-export", run: () => UI.runExtraExportPreset?.("svg") },
      { label: "LaTeX 源文件 (.tex)", icon: "#i-text", run: () => UI.runLatexExportFlow?.() },
    ]);
    attachSplit($id("btn-to-pdf-from-files"), () => [
      { label: "批量文件转 PDF（Office/图片等默认流程）…", icon: "#i-merge", run: () => $id("btn-to-pdf-from-files")?.click() },
      "-",
      { heading: "网页与纯文本转 PDF" },
      { label: "网页 URL 转 PDF…", icon: "#i-export", run: () => UI.convertPresets?.htmlTxt("url") },
      { label: "本地 HTML 文件转 PDF…", icon: "#i-export", run: () => UI.convertPresets?.htmlTxt("html") },
      { label: "本地 TXT 文本转 PDF…", icon: "#i-text", run: () => UI.convertPresets?.htmlTxt("txt") },
      "-",
      { label: "LaTeX 源码编译为 PDF（.tex）…", icon: "#i-text", run: () => UI.openLatexCompileDialog?.() },
    ]);
    attachSplit($id("btn-ofd-convert"), () => [
      { label: "OFD 文件 → PDF（选择 .ofd 文档）…", icon: "#i-bookmark", run: () => UI.convertPresets?.ofd("ofd_to_pdf") },
      { label: "当前 PDF 文档 → OFD（导出 .ofd）…", icon: "#i-bookmark", run: () => UI.convertPresets?.ofd("pdf_to_ofd") },
    ]);
    UI.attachSplitBtn = attachSplit;
  }

  document.addEventListener("click", (e) => {
    if (!splitMenu.contains(e.target) && !(e.target.closest && e.target.closest(".rb-caret"))) closeSplitMenu();
  });
  window.addEventListener("keydown", (e) => { if (e.key === "Escape") closeSplitMenu(); }, true);
  window.addEventListener("scroll", () => { closeSplitMenu(); closeSimpMenu(); }, true);
  window.addEventListener("resize", () => { closeSplitMenu(); closeSimpMenu(); });

  // Ensure keyboard shortcuts do not fire while region selection active
  window.addEventListener("keydown", (e) => {
    if (window.__regionPickActive && e.key !== "Escape") {
      if (!e.ctrlKey && !e.metaKey && !e.altKey) e.stopImmediatePropagation();
    }
  }, true);
})();


/* ============================================================
   Office Adaptive Ribbon Group Folding (no horizontal ribbon scrollbar)
   ============================================================ */
(function officeRibbonAdaptive() {
  const menu = document.createElement("div");
  menu.id = "rgroup-menu";
  document.body.appendChild(menu);
  let menuOwner = null;
  let rafPending = false;

  const closeMenu = () => {
    menu.classList.remove("open");
    document.querySelectorAll(".rcollapsed-btn.open").forEach((b) => b.classList.remove("open"));
    menuOwner = null;
  };

  const rowFor = (orig, onDone, overrideRun, overrideLabel) => {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "menu-row";
    const use = orig.querySelector("use");
    const iconHref = use ? use.getAttribute("href") : "#i-ribbon";
    const lbl = overrideLabel || orig.querySelector("span:not(.rb-caret)")?.textContent.trim() || orig.textContent.trim();
    b.innerHTML = `<span class="mi-ic"><svg class="ic"><use href="${iconHref}"/></svg></span><span class="mi-label"></span>`;
    b.querySelector(".mi-label").textContent = lbl;
    if (!overrideRun && orig.disabled) b.disabled = true;
    b.onclick = (ev) => {
      ev.stopPropagation();
      closeMenu();
      if (overrideRun) overrideRun(); else orig.click();
      setTimeout(onDone, 30);
    };
    return b;
  };

  const openGroupMenu = (btn, g, label) => {
    menu.innerHTML = "";
    const swatches = [...g.querySelectorAll(".swatch[data-swatch-color]")].filter((x) => x.style.display !== "none");
    if (swatches.length) {
      const grid = document.createElement("div");
      grid.className = "simp-swatch-grid";
      swatches.forEach((sw) => {
        const sb = document.createElement("button");
        sb.type = "button"; sb.className = "sw";
        sb.style.background = sw.dataset.swatchColor;
        sb.onclick = (ev) => { ev.stopPropagation(); closeMenu(); sw.click(); };
        grid.appendChild(sb);
      });
      menu.appendChild(grid);
    }
    const btns = [...g.querySelectorAll("button.rbig, button.rsm")].filter((b) =>
      !b.classList.contains("swatch") && !b.classList.contains("rg-launcher") && b.style.display !== "none"
    );
    btns.forEach((orig) => {
      menu.appendChild(rowFor(orig, () => { if (UI.fitRibbon) UI.fitRibbon(); }));
      if (orig._splitBuildItems) {
        for (const it of orig._splitBuildItems()) {
          if (it === "-" || it.heading || !it.label) continue;
          menu.appendChild(rowFor(orig, () => { if (UI.fitRibbon) UI.fitRibbon(); }, it.run, `↳ ${it.label}`));
        }
      }
    });
    menu.classList.add("open");
    btn.classList.add("open");
    menuOwner = btn;
    const r = btn.getBoundingClientRect();
    const mw = menu.offsetWidth || 240;
    const mh = menu.offsetHeight || 220;
    menu.style.left = Math.max(8, Math.min(r.left, window.innerWidth - mw - 8)) + "px";
    menu.style.top = (r.bottom + mh + 8 > window.innerHeight ? Math.max(8, r.top - mh - 4) : r.bottom + 4) + "px";
  };

  const makePlaceholder = (g, label) => {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "rcollapsed-btn";
    const use = g.querySelector(".rbig use, .rsm use")?.getAttribute("href") || "#i-palette";
    b.innerHTML = `<svg class="ic rc-ic"><use href="${use}"/></svg><span class="rc-lbl"><span></span><svg class="ic"><use href="#i-chevron"/></svg></span>`;
    b.querySelector(".rc-lbl span").textContent = label;
    b.dataset.tipTitle = `${label}（功能区折叠组）`;
    b.dataset.tipDesc = `窗口宽度较窄，「${label}」组的命令已收起到此下拉菜单。`;
    b.onclick = (e) => {
      e.stopPropagation();
      if (menu.classList.contains("open") && menuOwner === b) { closeMenu(); return; }
      closeMenu();
      openGroupMenu(b, g, label);
    };
    return b;
  };

  const fitPanel = (panel) => {
    if (!panel || !panel.classList.contains("active")) return;
    // Reset existing adaptive folds in this panel
    panel.querySelectorAll(":scope > .rcollapsed-btn").forEach((b) => b.remove());
    panel.querySelectorAll(":scope > .rgroup.rgroup-collapsed").forEach((g) => g.classList.remove("rgroup-collapsed"));

    if (document.body.dataset.ribbonLayout === "simplified") return;
    const tabsBar = document.getElementById("ribbon-tabs");
    if (tabsBar && tabsBar.classList.contains("collapsed")) return;

    const avail = panel.clientWidth;
    if (!avail) return;
    const groups = [...panel.querySelectorAll(":scope > .rgroup")];
    if (groups.length < 3) return;
    // Collapse rightmost groups first, never collapsing first group or document find group
    const candidates = groups.slice(1).filter((g) => !g.classList.contains("group-find")).reverse();
    let idx = 0;
    let folded = 0;
    while (panel.scrollWidth > panel.clientWidth + 1 && idx < candidates.length) {
      const g = candidates[idx++];
      const label = g.querySelector(".rglabel")?.textContent.trim() || "更多";
      g.classList.add("rgroup-collapsed");
      const ph = makePlaceholder(g, label);
      g.insertAdjacentElement("afterend", ph);
      folded++;
    }
    const prevCount = Number(panel.dataset.adaptiveFolded || 0);
    panel.dataset.adaptiveFolded = String(folded);
    if (folded !== prevCount && UI.refreshRibbonHeight) UI.refreshRibbonHeight();
  };

  const fitActive = () => {
    rafPending = false;
    if (menu.classList.contains("open")) closeMenu();
    const panel = document.querySelector(".rpanel.active");
    fitPanel(panel);
  };
  const scheduleFit = () => {
    if (rafPending) return;
    rafPending = true;
    requestAnimationFrame(fitActive);
  };
  UI.fitRibbon = fitActive;

  window.addEventListener("resize", scheduleFit);
  document.getElementById("ribbon-tabs")?.addEventListener("transitionend", (e) => { if (e.propertyName === "max-height") scheduleFit(); });
  const tabsBar = document.getElementById("ribbon-tabs");
  if (tabsBar) new MutationObserver(scheduleFit).observe(tabsBar, { attributes: true, attributeFilter: ["class"] });
  document.querySelectorAll(".rpanel").forEach((p) => {
    new MutationObserver(scheduleFit).observe(p, { attributes: true, attributeFilter: ["class"] });
  });
  document.addEventListener("click", (e) => {
    if (menu.classList.contains("open") && !menu.contains(e.target) && !(e.target.closest && e.target.closest(".rcollapsed-btn"))) closeMenu();
  });
  window.addEventListener("keydown", (e) => { if (e.key === "Escape") closeMenu(); }, true);
  document.getElementById("workspace")?.addEventListener("mousedown", closeMenu);

  requestAnimationFrame(fitActive);
  setTimeout(fitActive, 180);
  if (document.fonts && document.fonts.ready) document.fonts.ready.then(() => scheduleFit());
})();
