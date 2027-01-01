// Multi-document tab strip backed by per-docId DocEntry sessions in the Rust AppState.

import "../styles/docTabs.css";

export function initDocTabs(ctx) {
  const { S, UI, invoke, setStatus, openConfirmModal } = ctx;
  const sessions = new Map(); // key: String(docId) -> session
  const order = []; // String(docId) in display order
  let activeKey = null;
  let switchSeq = 0;
  let ctxMenu = null;

  const bar = document.createElement("div");
  bar.id = "doc-tabs-bar";
  bar.className = "hidden";
  bar.setAttribute("role", "tablist");
  bar.setAttribute("aria-label", "已打开的文档标签");
  bar.innerHTML = `<div id="doc-tabs-list"></div><button id="btn-doctab-new" class="doctab-new" title="在新标签页打开 PDF (Ctrl+T)" aria-label="新标签页打开"><svg class="ic"><use href="#i-plus"/></svg></button>`;
  const rb = document.getElementById("ribbon-body");
  if (rb) rb.insertAdjacentElement("afterend", bar);

  const fileNameOf = (p) => (p ? String(p).split(/[\\/]/).pop() : "未命名.pdf");

  function captureCurrent() {
    if (!S.docId) return;
    const k = String(S.docId);
    if (!sessions.has(k)) return;
    const vw = document.getElementById("viewer-wrap");
    sessions.set(k, {
      ...(sessions.get(k) || {}),
      docId: S.docId,
      filePath: S.filePath,
      _ofdSourcePath: S._ofdSourcePath,
      _base64: S._base64,
      name: fileNameOf(S.filePath || S._ofdSourcePath || sessions.get(k).name),
      viewScale: S.viewScale,
      currentPage: S.currentPage,
      structUndoLen: S.structUndoLen || 0,
      structRedoLen: S.structRedoLen || 0,
      annots: S.annots,
      undoStack: S.undoStack,
      redoStack: S.redoStack,
      searchQuery: S.searchQuery,
      matches: S.matches,
      searchIndex: S.searchIndex,
      sourceEncrypted: S.sourceEncrypted,
      _sessionUnlocked: S._sessionUnlocked,
      docRev: S.docRev,
      dirty: !!S.dirty,
      docInfo: S.docInfo,
      scrollTop: vw ? vw.scrollTop : 0,
    });
  }

  function restoreFields(t) {
    S.docId = t.docId;
    S.filePath = t.filePath || null;
    S._ofdSourcePath = t._ofdSourcePath || null;
    S._base64 = t._base64;
    S.viewScale = t.viewScale || 1.0;
    S.currentPage = t.currentPage || 1;
    S.structUndoLen = t.structUndoLen || 0;
    S.structRedoLen = t.structRedoLen || 0;
    S.annots = t.annots || [];
    S.undoStack = t.undoStack || [];
    S.redoStack = t.redoStack || [];
    S.searchQuery = t.searchQuery || "";
    S.matches = t.matches || [];
    S.searchIndex = t.searchIndex || 0;
    S.sourceEncrypted = !!t.sourceEncrypted;
    S._sessionUnlocked = !!t._sessionUnlocked;
    S.docRev = t.docRev || 0;
    S.dirty = !!t.dirty;
    S.docInfo = t.docInfo || null;
  }

  function renderBar() {
    const list = document.getElementById("doc-tabs-list");
    if (!list) return;
    bar.classList.toggle("hidden", order.length === 0);
    list.innerHTML = "";
    for (const k of order) {
      const s = sessions.get(k);
      if (!s) continue;
      const isActive = k === String(S.docId);
      const tab = document.createElement("div");
      tab.className = "doctab" + (isActive ? " active" : "");
      tab.dataset.docId = String(s.docId);
      tab.setAttribute("role", "tab");
      tab.setAttribute("aria-selected", isActive ? "true" : "false");
      tab.title = s.filePath || s._ofdSourcePath || s.name;
      const label = (s.dirty ? "• " : "") + (s.name || "文档.pdf");
      tab.innerHTML = `<svg class="ic dt-ic"><use href="#i-filepdf"/></svg><span class="dt-label"></span><button type="button" class="dt-close" title="关闭此标签" aria-label="关闭此标签"><svg class="ic"><use href="#i-close"/></svg></button>`;
      tab.querySelector(".dt-label").textContent = label;
      tab.addEventListener("click", (e) => {
        if (e.target.closest(".dt-close")) return;
        switchTab(s.docId);
      });
      tab.querySelector(".dt-close").addEventListener("click", (e) => {
        e.stopPropagation();
        closeTab(s.docId);
      });
      tab.addEventListener("contextmenu", (e) => {
        e.preventDefault();
        e.stopPropagation();
        openTabContextMenu(e.clientX, e.clientY, s.docId);
      });
      list.appendChild(tab);
    }
    const act = list.querySelector(".doctab.active");
    if (act && typeof act.scrollIntoView === "function") act.scrollIntoView({ block: "nearest", inline: "nearest" });
  }

  function updateTabLabel(k) {
    const s = sessions.get(k);
    const tab = bar.querySelector(`.doctab[data-doc-id="${CSS.escape(String(k))}"] .dt-label`);
    if (s && tab) tab.textContent = (s.dirty ? "• " : "") + (s.name || "文档.pdf");
  }

  function syncZoomUi() {
    const z = Math.round((S.viewScale || 1) * 100);
    const lbl = document.getElementById("zoom-label");
    const sld = document.getElementById("zoom-slider");
    if (lbl) lbl.textContent = `${z}%`;
    if (sld) sld.value = z;
  }

  function normPathKey(p) {
    const s2 = String(p || "").trim().replace(/\\/g, "/").replace(/\/+$/, "");
    return (/^[a-zA-Z]:\//.test(s2) || s2.startsWith("//")) ? s2.toLowerCase() : s2;
  }

  function notifyContextChange() {
    try { window.dispatchEvent(new CustomEvent("pdfstudio:doc-context-change")); } catch {}
  }



  function closeMenu() {
    if (ctxMenu) { ctxMenu.remove(); ctxMenu = null; }
  }

  function openTabContextMenu(x, y, docId) {
    closeMenu();
    ctxMenu = document.createElement("div");
    ctxMenu.id = "doctab-menu";
    const mk = (label, fn) => {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "menu-row";
      b.textContent = label;
      b.onclick = () => { closeMenu(); fn(); };
      ctxMenu.appendChild(b);
    };
    mk("关闭标签", () => closeTab(docId));
    mk("关闭其他未修改标签", () => closeOtherCleanTabs(docId));
    mk("在新标签页打开文件…", () => openInNewTab());
    document.body.appendChild(ctxMenu);
    const mw = ctxMenu.offsetWidth || 210;
    const mh = ctxMenu.offsetHeight || 120;
    ctxMenu.style.left = Math.max(6, Math.min(x, window.innerWidth - mw - 8)) + "px";
    ctxMenu.style.top = Math.max(6, Math.min(y, window.innerHeight - mh - 8)) + "px";
    setTimeout(() => {
      document.addEventListener("click", closeMenu, { once: true });
    }, 0);
  }

  async function closeOtherCleanTabs(keepDocId) {
    const keepK = String(keepDocId);
    const toClose = order.filter((k) => k !== keepK && !(sessions.get(k)?.dirty));
    let closed = 0;
    for (const k of toClose) {
      const s = sessions.get(k);
      if (!s) continue;
      sessions.delete(k);
      const i = order.indexOf(k);
      if (i >= 0) order.splice(i, 1);
      closed++;
      try { await invoke("close_document", { docId: s.docId }); } catch {}
    }
    if (S.docId && String(S.docId) !== keepK) {
      // Active tab was closed among clean background tabs (e.g. context menu on another tab)
      const target = sessions.get(keepK);
      if (target) { S.docId = null; await switchTab(target.docId); return; }
    }
    renderBar();
    setStatus(`已关闭 ${closed} 个标签${order.length - 1 > toClose.length ? "" : "（未修改标签已清理）"}`);
  }

  async function switchTab(docId) {
    const targetKey = String(docId);
    const target = sessions.get(targetKey);
    if (!target) return;
    if (activeKey === targetKey && S.docId === target.docId) return;
    const prevKey = activeKey;
    closeMenu();
    notifyContextChange();
    const token = ++switchSeq;
    const epoch = ++S._docViewEpoch;
    captureCurrent();
    activeKey = targetKey;
    restoreFields(target);
    renderBar();

    const rollback = (msg) => {
      if (token !== switchSeq) return;
      if (prevKey && sessions.has(prevKey)) {
        activeKey = prevKey;
        restoreFields(sessions.get(prevKey));
        renderBar();
        syncZoomUi();
        try { ctx.updatePageLabel(); ctx.updateUndoButtons(); ctx.renderDocInfoPanel(); ctx.redrawAll(); } catch {}
        try { ctx.markDirty(!!S.dirty); } catch {}
      } else {
        activeKey = null;
      }
      setStatus(msg);
    };

    let b64 = target._base64;
    try {
      const fresh = await invoke("pdf_get_doc_base64", { docId: target.docId });
      if (token !== switchSeq || epoch !== S._docViewEpoch) return;
      if (typeof fresh === "string" && fresh.length > 0) b64 = fresh;
      else if (fresh && typeof fresh.base64 === "string" && fresh.base64.length > 0) b64 = fresh.base64;
    } catch { /* fall back to cached base64 */ }

    if (!b64) { rollback("无法恢复该文档标签的字节数据，已保留原标签"); return; }
    try {
      const loaded = await ctx.loadPdfBytes(b64);
      if (loaded === false || token !== switchSeq || epoch !== S._docViewEpoch) {
        if (token === switchSeq && loaded === false) rollback("切换文档标签渲染失败，已保留原标签");
        return;
      }
      S.currentPage = Math.min(Math.max(1, target.currentPage || 1), S.numPages || 1);
      try { if (ctx.syncDocState) await ctx.syncDocState(); } catch {}
      if (token !== switchSeq || epoch !== S._docViewEpoch) return;
      ctx.updatePageLabel();
      ctx.updateUndoButtons();
      ctx.renderDocInfoPanel();
      if (ctx.updatePageInfoText) ctx.updatePageInfoText();
      syncZoomUi();
      ctx.markDirty(!!target.dirty);
      const srch = document.getElementById("search");
      if (srch) srch.value = S.searchQuery || "";
      try { ctx.redrawAll(); } catch {}
      if (ctx.refreshAllPanels) ctx.refreshAllPanels();
      const vw = document.getElementById("viewer-wrap");
      if (vw) {
        requestAnimationFrame(() => {
          if (token === switchSeq) vw.scrollTop = target.scrollTop || 0;
        });
      }
      setStatus(`已切换到 ${target.name}`);
    } catch (e) {
      rollback("切换文档标签失败: " + e);
    }
  }

  async function closeTab(docId) {
    const k = String(docId);
    const target = sessions.get(k);
    if (!target) return;
    const isActive = S.docId === target.docId;
    const dirty = isActive ? !!S.dirty : !!target.dirty;
    if (dirty) {
      const buttons = isActive
        ? [{ label: "保存", value: "save", primary: true }, { label: "不保存", value: "discard" }, { label: "取消", value: "cancel" }]
        : [{ label: "保存并关闭", value: "save", primary: true }, { label: "不保存关闭", value: "discard" }, { label: "取消", value: "cancel" }];
      const choice = await openConfirmModal({
        title: "关闭标签前要保存更改吗？",
        message: `「${target.name}」有尚未保存的更改。`,
        buttons,
      });
      if (choice === "save") {
        if (S.docId !== target.docId) {
          await switchTab(target.docId);
          if (S.docId !== target.docId || !sessions.has(k)) { setStatus("未能切换到该标签，已取消关闭"); return; }
        }
        const ok = await ctx.saveCurrent();
        if (!ok) return;
        captureCurrent();
      } else if (choice !== "discard") {
        return;
      }
    }

    const closingActive = S.docId === target.docId;
    sessions.delete(k);
    const idx = order.indexOf(k);
    if (idx >= 0) order.splice(idx, 1);
    switchSeq++;
    notifyContextChange();
    try { await invoke("close_document", { docId: target.docId }); } catch {}

    if (order.length === 0) {
      activeKey = null;
      bar.classList.add("hidden");
      ctx.resetWorkspaceToEmpty();
      renderBar();
      setStatus("已关闭文档标签");
      return;
    }
    if (closingActive || !S.docId) {
      S.docId = null;
      activeKey = null;
      const nextK = order[Math.min(idx, order.length - 1)];
      await switchTab(sessions.get(nextK).docId);
    } else {
      renderBar();
    }
  }

  async function openInNewTab() {
    captureCurrent();
    const path = await ctx.openDialog({
      multiple: false,
      filters: [{ name: "PDF", extensions: ["pdf"] }, { name: "OFD 文档", extensions: ["ofd"] }],
    });
    if (path && ctx.openPath) await ctx.openPath(path);
  }

  document.getElementById("btn-doctab-new").onclick = () => openInNewTab();

  window.addEventListener("keydown", (e) => {
    if (!e.ctrlKey || e.altKey || e.shiftKey || e.repeat || e.defaultPrevented) return;
    const key = (e.key || "").toLowerCase();
    if (key !== "t" && key !== "w") return;
    if (window.__pdfStudioCustomCaptureCombo && window.__pdfStudioCustomCaptureCombo(key === "t" ? "Ctrl+T" : "Ctrl+W")) return;
    const modalOpen = ["text-modal", "confirm-modal"].some((id) => {
      const el = document.getElementById(id);
      return el && !el.classList.contains("hidden");
    }) || !!document.getElementById("fr-preview-modal") || !!document.getElementById("fd-detect-modal") || !!document.getElementById("hotfolder-modal") || !!document.getElementById("link-manager-modal")
      || document.getElementById("backstage")?.classList.contains("open")
      || !!document.querySelector(".pcm-modal:not(.hidden), .awm-modal:not(.hidden), .ocrm-modal:not(.hidden), .psm-modal:not(.hidden), #page-organizer-modal:not(.hidden)");
    if (modalOpen) return;
    if (key === "t") {
      e.preventDefault();
      e.stopPropagation();
      openInNewTab();
    } else if (S.docId) {
      e.preventDefault();
      e.stopPropagation();
      closeTab(S.docId);
    }
  }, true);

  const ctl = {
    onDocumentOpened(_path, res) {
      const k = String(res.doc_id);
      if (!sessions.has(k)) {
        sessions.set(k, { docId: res.doc_id, name: fileNameOf(S.filePath || _path) });
        order.push(k);
      }
      captureCurrent();
      sessions.get(k).name = fileNameOf(S.filePath || _path || sessions.get(k).name);
      sessions.get(k).dirty = !!S.dirty;
      activeKey = k;
      renderBar();
    },
    beforeOpenNew() {
      switchSeq++;
      captureCurrent();
      if (activeKey) renderBar();
    },
    onBackstageCloseAll() {
      const ids = [...sessions.values()].map((s) => s.docId);
      sessions.clear();
      order.length = 0;
      activeKey = null;
      switchSeq++;
      bar.classList.add("hidden");
      renderBar();
      ctx.resetWorkspaceToEmpty();
      for (const id of ids) { try { invoke("close_document", { docId: id }).catch(() => {}); } catch {} }
    },
    switchTab,
    closeTab,
    openInNewTab,
    has(docId) { return sessions.has(String(docId)); },
    noteDirty(v) {
      if (S.docId == null) return;
      const k = String(S.docId);
      if (!sessions.has(k)) return;
      sessions.get(k).dirty = !!v;
      updateTabLabel(k);
    },
    hasAnyDirty() {
      return [...sessions.values()].some((s) => !!s.dirty) || (!!S.docId && !!S.dirty);
    },
    dirtyDocIds() {
      captureCurrent();
      return [...sessions.values()].filter((s) => !!s.dirty).map((s) => s.docId);
    },
    findByPath(path) {
      const pk = normPathKey(path);
      if (!pk) return null;
      for (const k of order) {
        const s = sessions.get(k);
        if (s && s.filePath && normPathKey(s.filePath) === pk) return s.docId;
      }
      return null;
    },
    noteBackgroundUpdate(docId, b64, dirtyFlag) {
      const k = String(docId);
      const s = sessions.get(k);
      if (!s) return;
      if (typeof b64 === "string" && b64) s._base64 = b64;
      if (dirtyFlag) s.dirty = true;
      updateTabLabel(k);
    },
    noteBackgroundSaved(docId, filePath) {
      const k = String(docId);
      const s = sessions.get(k);
      if (!s) return;
      s.dirty = false;
      if (filePath) { s.filePath = filePath; s.name = fileNameOf(filePath); }
      updateTabLabel(k);
      renderBar();
    },
    async openPathInTab(path) {
      if (!path || typeof path !== "string") throw new Error("path must be a non-empty string");
      captureCurrent();
      await ctx.openPath(path, { forceNew: true });
      return S.docId;
    },
    list() { return order.map((k) => ({ docId: sessions.get(k)?.docId, name: sessions.get(k)?.name, dirty: sessions.get(k)?.dirty, active: k === String(S.docId) })); },
    activeId() { return activeKey; },
  };
  UI.docTabs = ctl;
  return ctl;
}
