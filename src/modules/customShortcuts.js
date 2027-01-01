// Custom keyboard shortcut mapping (P2): user-assignable command combos persisted in localStorage.

export function initCustomShortcuts(ctx) {
  const { UI, openFile, doSave, openSaveAsBackstage, printDocument, undo, redo, closeActiveTab } = ctx;
  const LS_KEY = "pdfstudio.customShortcuts.v1";
  const $ = (id) => document.getElementById(id);
  const clickId = (id) => () => { const b = $(id); if (b) b.click(); };

  const COMMANDS = [
    { id: "open", label: "打开 PDF 文件…", def: "Ctrl+O", run: () => openFile?.() },
    { id: "save", label: "保存当前文档", def: "Ctrl+S", run: () => doSave?.(false) },
    { id: "saveas", label: "另存为…", def: "Ctrl+Shift+S", run: () => openSaveAsBackstage?.() },
    { id: "print", label: "打印文档", def: "Ctrl+P", run: () => printDocument?.() },
    { id: "undo", label: "撤销上一步操作", def: "Ctrl+Z", run: () => undo?.() },
    { id: "redo", label: "重做上一步操作", def: "Ctrl+Y", run: () => redo?.() },
    { id: "toggle-ribbon", label: "折叠/展开功能区", def: "Ctrl+F1", run: () => UI.toggleRibbon?.() },
    { id: "new-tab", label: "新建文档标签页", def: "Ctrl+T", run: clickId("btn-doctab-new") },
    { id: "close-tab", label: "关闭当前文档标签页", def: "Ctrl+W", run: () => closeActiveTab?.() },
    { id: "visiblesign", label: "添加可见签名…", def: "", run: clickId("btn-visiblesign") },
    { id: "sign-basic", label: "快速数字签署（基础签名）", def: "", run: clickId("btn-sign") },
    { id: "pades-sign", label: "PAdES 数字签名…", def: "", run: clickId("btn-pades-sign") },
    { id: "pades-verify", label: "验证数字签名…", def: "", run: clickId("btn-pades-verify") },
    { id: "doc-timestamp", label: "添加可信文档时间戳…", def: "", run: () => UI.openDocTimestampDialog?.() },
    { id: "linearize", label: "导出 Web 优化线性化 PDF…", def: "", run: () => UI.runLinearizeFlow?.() },
    { id: "merge", label: "合并 PDF 文件…", def: "", run: clickId("btn-merge") },
    { id: "split", label: "拆分 PDF 文档…", def: "", run: clickId("btn-split") },
    { id: "ocr", label: "OCR 文字识别…", def: "", run: clickId("btn-ocr") },
    { id: "export-word", label: "导出为 Word (.docx)", def: "", run: clickId("btn-pdf-to-docx") },
    { id: "export-excel", label: "导出为 Excel (.xlsx)", def: "", run: clickId("btn-pdf-to-xlsx") },
    { id: "optimize", label: "优化 PDF 大小与结构…", def: "", run: clickId("btn-optimize") },
    { id: "page-organizer", label: "页面组织器…", def: "", run: clickId("btn-page-organizer") },
    { id: "redact", label: "密文脱敏（内容级）…", def: "", run: clickId("btn-redact") },
    { id: "watermark", label: "添加水印…", def: "", run: clickId("btn-watermark") },
    { id: "latex-formula", label: "插入 LaTeX 数学公式…", def: "", run: () => UI.openLatexFormulaDialog?.() },
    { id: "latex-compile", label: "LaTeX 编译与预览 (.tex)…", def: "", run: () => UI.openLatexCompileDialog?.() },
    { id: "latex-export", label: "导出 PDF 文本为 LaTeX (.tex)…", def: "", run: () => UI.runLatexExportFlow?.() },
    { id: "latex-import", label: "导入外部公式图片 / PDF…", def: "", run: () => UI.openLatexImportDialog?.() },
  ];
  const byId = new Map(COMMANDS.map((c) => [c.id, c]));

  let overrides = {};
  try {
    const raw = localStorage.getItem(LS_KEY);
    if (raw) {
      const p = JSON.parse(raw);
      if (p && typeof p === "object" && !Array.isArray(p)) {
        for (const [k, v] of Object.entries(p)) if (byId.has(k) && typeof v === "string") overrides[k] = v;
      }
    }
  } catch {}

  function saveOverrides() {
    try { localStorage.setItem(LS_KEY, JSON.stringify(overrides)); } catch {}
  }

  function effectiveCombo(id) {
    if (Object.prototype.hasOwnProperty.call(overrides, id)) return overrides[id] || "";
    return byId.get(id)?.def || "";
  }

  function comboFromEvent(e) {
    const k = e.key || "";
    if (["Control", "Shift", "Alt", "Meta"].includes(k)) return null;
    let keyPart = k === " " ? "Space" : (k.length === 1 ? k.toUpperCase() : k);
    const parts = [];
    if (e.ctrlKey || e.metaKey) parts.push("Ctrl");
    if (e.altKey) parts.push("Alt");
    if (e.shiftKey) parts.push("Shift");
    parts.push(keyPart);
    return parts.join("+");
  }

  function isValidCombo(c) {
    if (!c) return false;
    const parts = c.split("+");
    const last = parts[parts.length - 1];
    if (["Escape", "Enter", "Tab", "Backspace", "Delete", "CapsLock"].includes(last)) return false;
    const mods = parts.slice(0, -1);
    if (mods.includes("Ctrl") || mods.includes("Alt")) return true;
    if (/^F([2-9]|1[0-2])$/.test(last)) return true;
    return false;
  }

  function findConflict(combo, excludeId) {
    if (!combo) return null;
    for (const c of COMMANDS) {
      if (c.id === excludeId) continue;
      if (effectiveCombo(c.id) === combo) return c;
    }
    return null;
  }

  function setBinding(id, combo) {
    const cmd = byId.get(id);
    if (!cmd) return { ok: false, error: "未知命令" };
    if (!combo) {
      overrides[id] = "";
      saveOverrides();
      return { ok: true };
    }
    if (!isValidCombo(combo)) return { ok: false, error: "快捷键需包含 Ctrl 或 Alt，或为 F2–F12 功能键（不支持单独 Esc/Enter/Tab）" };
    const hit = findConflict(combo, id);
    if (hit) return { ok: false, error: `组合键 ${combo} 已被「${hit.label}」使用，请先修改或清除该命令的快捷键` };
    if (combo === cmd.def) delete overrides[id];
    else overrides[id] = combo;
    saveOverrides();
    return { ok: true };
  }

  function resetAll() {
    overrides = {};
    saveOverrides();
  }

  function isModalOpen() {
    return !!document.querySelector(
      "#text-modal:not(.hidden), #confirm-modal:not(.hidden), .psm-modal:not(.hidden), .pcm-modal:not(.hidden), .awm-modal:not(.hidden), .ocrm-modal:not(.hidden), #page-organizer-modal:not(.hidden), #link-manager-modal:not(.hidden), #hotfolder-modal:not(.hidden), #fr-preview-modal"
    ) || !!document.getElementById("backstage")?.classList.contains("open");
  }

  let listeningId = null;

  // Combos owned by native handlers unless explicitly customized by the user.
  const NATIVE_DEFAULTS = new Set(["Ctrl+O", "Ctrl+S", "Ctrl+Shift+S", "Ctrl+P", "Ctrl+Z", "Ctrl+Y", "Ctrl+F1", "Ctrl+T", "Ctrl+W"]);
  function captureHandlesCombo(combo) {
    if (!combo) return false;
    const cmd = COMMANDS.find((c) => effectiveCombo(c.id) === combo);
    if (cmd) {
      if (Object.prototype.hasOwnProperty.call(overrides, cmd.id)) return true;
      return !NATIVE_DEFAULTS.has(combo);
    }
    // A native default combo that the user remapped away or explicitly cleared must suppress its native handler.
    if (NATIVE_DEFAULTS.has(combo)) {
      const owner = COMMANDS.find((c) => c.def === combo);
      if (owner && effectiveCombo(owner.id) !== combo) return true;
    }
    return false;
  }
  window.__pdfStudioCustomCaptureCombo = captureHandlesCombo;

  // Capture phase only for user-customized bindings so native default handlers stay untouched.
  window.addEventListener("keydown", (e) => {
    if (listeningId || e.repeat || e.defaultPrevented) return;
    if (window.__regionPickActive || isModalOpen() || document.querySelector(".ktip-badge")) return;
    const combo = comboFromEvent(e);
    if (!captureHandlesCombo(combo)) return;
    const cmd = COMMANDS.find((c) => effectiveCombo(c.id) === combo) || null;
    const tag = document.activeElement?.tagName || "";
    const inField = /^(INPUT|TEXTAREA|SELECT)$/.test(tag) || !!document.activeElement?.isContentEditable;
    if (inField) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    if (cmd) cmd.run();
  }, true);

  // ---- Settings modal UI (reuses psm-modal styles) ----
  let m = null;
  let body = null;
  let statusEl = null;
  let filterInput = null;

  function ensureModal() {
    if (m) return;
    m = document.createElement("div");
    m.id = "custom-shortcuts-modal";
    m.className = "psm-modal hidden";
    const card = document.createElement("div");
    card.className = "psm-card psm-wide cs-card";
    card.setAttribute("role", "dialog");
    card.setAttribute("aria-label", "自定义键盘快捷键");
    card.innerHTML = `
      <div class="psm-head"><span class="psm-title">自定义键盘快捷键</span><button type="button" class="psm-close-x" id="cs-close-x">×</button></div>
      <div class="psm-body">
        <div class="psm-note">点击任意命令右侧的快捷键按钮后按下新的组合键即可重新映射（含 Ctrl/Alt 的组合键或 F2–F12 功能键）。自定义映射立即生效并保存在本机，内置冲突组合会被拦截避免重复执行。</div>
        <div class="cs-toolbar">
          <input type="search" id="cs-filter" placeholder="筛选命令名称或快捷键，如 Ctrl+P、签名…" />
          <button type="button" class="psm-btn" id="cs-reset">恢复全部默认</button>
        </div>
        <div class="cs-table-wrap">
          <table class="cs-table"><thead><tr><th>命令</th><th>当前快捷键</th><th>操作</th></tr></thead><tbody id="cs-tbody"></tbody></table>
        </div>
        <div class="cs-status" id="cs-status" aria-live="polite"></div>
        <div class="psm-actions"><button type="button" class="psm-btn primary" id="cs-done">完成</button></div>
      </div>`;
    m.appendChild(card);
    document.body.appendChild(m);
    body = card.querySelector(".psm-body");
    statusEl = $("cs-status");
    filterInput = $("cs-filter");
    filterInput.addEventListener("input", renderRows);
    $("cs-close-x").onclick = closeModal;
    $("cs-done").onclick = closeModal;
    $("cs-reset").onclick = () => {
      resetAll();
      listeningId = null;
      statusEl.textContent = "已恢复全部命令的默认快捷键。";
      renderRows();
    };
    m.addEventListener("mousedown", (e) => { if (e.target === m) closeModal(); });

    window.addEventListener("keydown", (e) => {
      if (m.classList.contains("hidden")) return;
      if (!listeningId) {
        if (e.key === "Escape") { e.preventDefault(); e.stopImmediatePropagation(); closeModal(); }
        return;
      }
      e.preventDefault();
      e.stopImmediatePropagation();
      if (e.key === "Escape") {
        listeningId = null;
        statusEl.textContent = "已取消本次快捷键录制。";
        renderRows();
        return;
      }
      const combo = comboFromEvent(e);
      if (!combo) return; // pure modifier press — keep listening
      if (!isValidCombo(combo)) {
        statusEl.textContent = "该组合无效：快捷键需包含 Ctrl 或 Alt，或为 F2–F12 功能键。请重新按键（Esc 取消）。";
        return;
      }
      const r = setBinding(listeningId, combo);
      if (!r.ok) {
        statusEl.textContent = r.error + "（请按其他组合键，或 Esc 取消）";
        return;
      }
      const label = byId.get(listeningId)?.label || "";
      listeningId = null;
      statusEl.textContent = combo ? `已将「${label}」快捷键设为 ${combo}。` : `已清除「${label}」的快捷键。`;
      renderRows();
    }, true);
  }

  function closeModal() {
    listeningId = null;
    m?.classList.add("hidden");
  }

  function renderRows() {
    const tbody = $("cs-tbody");
    if (!tbody) return;
    const q = (filterInput?.value || "").trim().toLowerCase();
    tbody.innerHTML = "";
    for (const cmd of COMMANDS) {
      const cur = effectiveCombo(cmd.id);
      if (q && !cmd.label.toLowerCase().includes(q) && !cur.toLowerCase().includes(q) && !cmd.def.toLowerCase().includes(q)) continue;
      const tr = document.createElement("tr");
      if (listeningId === cmd.id) tr.className = "cs-row-listening";
      const tdName = document.createElement("td");
      tdName.textContent = cmd.label;
      const tdKey = document.createElement("td");
      const kb = document.createElement("button");
      kb.type = "button";
      kb.className = `cs-key-btn${listeningId === cmd.id ? " recording" : ""}`;
      kb.id = `cs-key-${cmd.id}`;
      kb.textContent = listeningId === cmd.id ? "请按组合键…" : (cur || "未设置");
      kb.onclick = () => {
        listeningId = listeningId === cmd.id ? null : cmd.id;
        statusEl.textContent = listeningId ? `正在为「${cmd.label}」录制快捷键：请按下目标组合键（Esc 取消）。` : "已停止录制。";
        renderRows();
      };
      tdKey.appendChild(kb);
      const tdAct = document.createElement("td");
      const cb = document.createElement("button");
      cb.type = "button";
      cb.className = "cs-clear-btn";
      cb.id = `cs-clear-${cmd.id}`;
      cb.textContent = cur ? "清除" : "恢复默认";
      cb.onclick = () => {
        if (cur) {
          overrides[cmd.id] = "";
          saveOverrides();
          statusEl.textContent = `已清除「${cmd.label}」快捷键（原默认：${cmd.def || "无"}）。`;
        } else {
          delete overrides[cmd.id];
          saveOverrides();
          statusEl.textContent = `已恢复「${cmd.label}」默认设置。`;
        }
        listeningId = null;
        renderRows();
      };
      const resetOne = document.createElement("button");
      resetOne.type = "button";
      resetOne.className = "cs-clear-btn";
      resetOne.style.marginLeft = "6px";
      resetOne.textContent = "默认";
      resetOne.onclick = () => {
        delete overrides[cmd.id];
        saveOverrides();
        listeningId = null;
        statusEl.textContent = `已恢复「${cmd.label}」默认快捷键（${cmd.def || "未设置"}）。`;
        renderRows();
      };
      tdAct.appendChild(cb);
      if (cur !== cmd.def) tdAct.appendChild(resetOne);
      tr.appendChild(tdName);
      tr.appendChild(tdKey);
      tr.appendChild(tdAct);
      tbody.appendChild(tr);
    }
  }

  function openModal() {
    ensureModal();
    filterInput.value = "";
    statusEl.textContent = "点击某行快捷键按钮开始录制；也可直接点击「清除」移除绑定。";
    renderRows();
    m.classList.remove("hidden");
    filterInput.focus();
  }

  UI.openCustomShortcuts = openModal;
  UI.getShortcutLabel = (cmdId) => effectiveCombo(cmdId);

  window.__pdfStudioShortcuts = {
    list: () => COMMANDS.map((c) => ({ id: c.id, label: c.label, def: c.def, combo: effectiveCombo(c.id) })),
    get: (id) => effectiveCombo(id),
    set: (id, combo) => setBinding(id, combo),
    reset: () => resetAll(),
    validate: (id, combo) => {
      if (!byId.has(id)) return { ok: false, error: "未知命令" };
      if (!combo) return { ok: true };
      if (!isValidCombo(combo)) return { ok: false, error: "无效组合键" };
      const h = findConflict(combo, id);
      return h ? { ok: false, error: `与「${h.label}」冲突` } : { ok: true };
    },
  };

  // Attach button on Backstage Options page next to QAT customization
  const qatBtn = $("opt-customize-qat");
  if (qatBtn) {
    const row = qatBtn.closest(".bs-setting-row")?.cloneNode(false);
    if (row) {
      row.className = "bs-setting-row";
      row.innerHTML = `<div><strong>键盘快捷键映射</strong><small>自定义命令组合键、冲突检测与恢复默认</small></div>`;
      const wrap = document.createElement("div");
      wrap.className = "bs-inline-actions";
      const b = document.createElement("button");
      b.type = "button";
      b.id = "opt-custom-shortcuts";
      b.className = "office-secondary-btn";
      b.textContent = "自定义快捷键…";
      b.onclick = openModal;
      wrap.appendChild(b);
      row.appendChild(wrap);
      qatBtn.closest(".bs-setting-row").insertAdjacentElement("afterend", row);
    }
  }

  return { openModal };
}
