// M5 Interactive AcroForm filling on canvas + visual form designer.

import "../styles/formStudio.css";

const DEFAULT_SIZES = {
  text: [170, 22], checkbox: [16, 16], radio: [16, 16], combo: [150, 22],
  list: [150, 64], button: [90, 26], signature: [150, 34],
};
const KIND_LABEL = { text: "文本框", checkbox: "复选框", radio: "单选按钮", combo: "下拉框", list: "列表框", button: "按钮", signature: "签名域" };

const radioGroupNames = new Map();
function radioGroupKey(name) {
  if (!radioGroupNames.has(name)) radioGroupNames.set(name, `ff_rg_${radioGroupNames.size + 1}`);
  return radioGroupNames.get(name);
}

export function initFormStudio(ctx) {
  const { S, UI, invoke, setStatus, openModal, openConfirmModal } = ctx;
  let fillMode = false;
  let designMode = false;
  let fields = [];
  let pendingKind = null;
  let selectedWidgetId = "";
  let tabPick = null; // { items: [{ widgetId, page }], origText: string }
  let lastWorkingB64 = null;
  let loadSeq = 0;
  let barFill = null;
  let barDesign = null;

  const markDirty = () => { if (ctx.markDirty) ctx.markDirty(true); };
  const refreshBytes = (b64) => (ctx.refreshBytes ? ctx.refreshBytes(b64) : Promise.resolve());

  function ptToCss(o, rect) {
    const [x, y, w, h] = rect;
    const [vx1, vy1] = o.viewport.convertToViewportPoint(x, y + h);
    const [vx2, vy2] = o.viewport.convertToViewportPoint(x + w, y);
    return { left: Math.min(vx1, vx2), top: Math.min(vy1, vy2), w: Math.abs(vx2 - vx1), h: Math.abs(vy2 - vy1) };
  }

  function decodeB64Text(b64) {
    const bin = atob(b64 || "");
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
    return new TextDecoder("utf-8").decode(bytes);
  }

  async function loadFields() {
    if (!S.docId) { fields = []; return []; }
    const seq = ++loadSeq;
    try {
      const res = await invoke("pdf_form_fields", { docId: S.docId });
      if (seq !== loadSeq) return fields;
      if (Array.isArray(res)) { fields = res; S._formFieldCount = fields.length; }
    } catch {
      fields = [];
    }
    return fields;
  }

  // -------------------------------------------------------------------- Fill mode
  function cleanFillOverlays() {
    document.querySelectorAll(".form-fill-layer").forEach((el) => el.remove());
    document.getElementById("form-fill-bar")?.remove();
    barFill = null;
  }

  function buildFillOverlays() {
    document.querySelectorAll('.form-fill-layer').forEach((el) => el.remove());
    if (!fillMode) return;
    for (const o of S.pageObjs) {
      if (!document.contains(o.wrapper)) continue;
      const layer = document.createElement("div");
      layer.className = "form-fill-layer";
      layer.dataset.page = String(o.pageNumber);
      o.wrapper.appendChild(layer);
      const pageFields = fields.filter((f) => f.page === o.pageNumber && (f.annotFlags & 34) === 0);
      pageFields.forEach((f) => {
          const el = createFillControl(o, f);
        layer.appendChild(el);
      });
    }
    // Assign strict positive tabindex order across document in field list order.
    const inputs = [...document.querySelectorAll(".form-fill-layer .ff-ctrl")];
    inputs.forEach((inp, i) => { inp.tabIndex = i + 1; });
  }

  function createFillControl(o, f) {
    const p = ptToCss(o, f.rect);
    const wrap = document.createElement("div");
    wrap.className = "ff-item";
    wrap.dataset.widgetId = f.widgetId;
    wrap.dataset.fieldName = f.name;
    wrap.style.left = `${p.left}px`;
    wrap.style.top = `${p.top}px`;
    wrap.style.width = `${Math.max(6, p.w)}px`;
    wrap.style.height = `${Math.max(6, p.h)}px`;

    const updateRequiredState = (val) => {
      const empty = val === "" || val === false || val === undefined;
      wrap.classList.toggle("ff-required-empty", !!f.required && empty);
    };

    if (f.kind === "text") {
      const inp = document.createElement(f.multiline ? "textarea" : "input");
      inp.className = "ff-input ff-ctrl";
      if (!f.multiline) inp.type = f.password ? "password" : "text";
      inp.value = f.value || "";
      inp.readOnly = !!f.readOnly;
      if (f.maxLen && f.maxLen > 0) inp.maxLength = f.maxLen;
      inp.oninput = () => {
        f.value = inp.value;
        updateRequiredState(inp.value);
        // Live sync to backend on input (no page re-render so focus preserved).
        scheduleTextCommit(f, inp.value);
      };
      inp.onchange = () => commitValue(f, f.multiline ? inp.value : inp.value, f.widgetId);
      updateRequiredState(inp.value);
      wrap.appendChild(inp);
    } else if (f.kind === "checkbox") {
      const cb = document.createElement("input");
      cb.type = "checkbox";
      cb.className = "ff-check ff-ctrl";
      cb.checked = !!f.checked;
      cb.disabled = !!f.readOnly;
      cb.title = f.tooltip || f.name;
      cb.onchange = async () => {
        f.checked = cb.checked;
        await commitValue(f, cb.checked ? "true" : "false", f.widgetId);
      };
      wrap.appendChild(cb);
    } else if (f.kind === "radio") {
      const rb = document.createElement("input");
      rb.type = "radio";
      rb.className = "ff-radio ff-ctrl";
      rb.name = radioGroupKey(f.name);
      rb.value = f.exportValue || "Opt";
      rb.checked = !!f.checked;
      rb.disabled = !!f.readOnly;
      rb.onchange = async () => {
        document.querySelectorAll(`input[type="radio"][name="${CSS.escape(rb.name)}"]`).forEach((other) => {
          other.checked = other === rb;
        });
        await commitValue(f, rb.value, "");
      };
      wrap.appendChild(rb);
    } else if (f.kind === "combo" || f.kind === "list") {
      const sel = document.createElement("select");
      sel.className = "ff-select ff-ctrl";
      sel.multiple = !!f.multi_select;
      sel.disabled = !!f.readOnly;
      const opts = Array.isArray(f.options) ? f.options : [];
      const allOpts = opts.includes(f.value) || !f.value ? opts : [f.value, ...opts];
      for (const optVal of allOpts) {
        const op = document.createElement("option");
        op.value = optVal;
        op.textContent = optVal;
        if (f.multi_select) op.selected = (f.value || "").split("|").includes(optVal);
        else op.selected = optVal === f.value;
        sel.appendChild(op);
      }
      if (sel.value === "" && allOpts.length && !f.value && !f.multi_select) sel.selectedIndex = 0;
      sel.onchange = async () => {
        const v = sel.multiple ? [...sel.selectedOptions].map((o) => o.value).join("|") : sel.value;
        f.value = v;
        await commitValue(f, v, f.widgetId);
      };
      wrap.appendChild(sel);
    } else if (f.kind === "button") {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "ff-button ff-ctrl";
      btn.textContent = f.value || f.tooltip || "按钮";
      btn.onclick = async (ev) => {
        ev.stopPropagation();
        const label = (btn.textContent || "").toLowerCase();
        if (label.includes("重置") || label.includes("reset")) {
          await resetForm();
          return;
        }
        if (UI._onFormButtonPress) {
          await UI._onFormButtonPress(f);
        } else {
          setStatus(`点击了表单按钮：${btn.textContent}（可配置 JavaScript 动作）`);
        }
      };
      wrap.appendChild(btn);
    } else {
      const div = document.createElement("div");
      div.className = "ff-button";
      div.textContent = "签名域";
      div.style.cursor = "pointer";
      div.onclick = () => setStatus("数字签名域：请使用「保护 → 数字签署」签署此域");
      wrap.appendChild(div);
    }
    return wrap;
  }

  const textTimers = new Map();
  function scheduleTextCommit(f, val) {
    const key = f.widgetId;
    if (textTimers.has(key)) clearTimeout(textTimers.get(key));
    textTimers.set(key, setTimeout(() => {
      textTimers.delete(key);
      f.value = val;
      commitValue(f, val, f.widgetId);
    }, 350));
  }

  async function commitValue(f, value, widgetId) {
    if (f.kind !== "checkbox" && f.kind !== "radio") f.value = value;
    if (!S.docId) return;
    try {
      const item = { name: f.name, value: String(value), widgetId: widgetId || "" };
      const res = await invoke("pdf_form_set_values", { docId: S.docId, values: [item] });
      if (res && res.base64) {
        lastWorkingB64 = res.base64;
        markDirty();
      }
    } catch (e) {
      setStatus("写入字段值失败: " + e);
    }
  }

  function clearTextTimers() {
    for (const [, timer] of textTimers.entries()) clearTimeout(timer);
    textTimers.clear();
  }

  async function flushFillBackend(refreshView = false) {
    // Commit any pending debounced text values immediately.
    clearTextTimers();
    if (refreshView && lastWorkingB64) {
      const b64 = lastWorkingB64;
      lastWorkingB64 = null;
      await refreshBytes(b64);
    }
  }

  function checkRequired() {

      const bad = fields.filter((f) => f.required && ((f.kind === "checkbox" && !f.checked) || (f.kind !== "checkbox" && !(f.value || "").trim())));
      if (bad.length) setStatus(`有 ${bad.length} 个必填项未填写：${bad.map((b) => b.name).slice(0, 3).join("、")}`);
      else setStatus("所有必填项均已填写");
      document.querySelectorAll(".ff-item").forEach((el) => {
        const name = el.dataset.fieldName;
        const isBad = bad.some((b) => b.name === name);
        el.classList.toggle("ff-required-empty", isBad);
      });
      }

  function buildFillBar() {
    barFill = document.createElement("div");
    barFill.id = "form-fill-bar";
    const title = document.createElement("span");
    title.className = "fb-title";
    title.textContent = `填写表单（${fields.length} 个控件）`;
    barFill.appendChild(title);
    const mk = (id, label, fn, tip) => {
      const b = document.createElement("button");
      b.type = "button";
      b.id = id;
      b.textContent = label;
      if (tip) b.title = tip;
      b.onclick = (e) => { e.stopPropagation(); fn(); };
      barFill.appendChild(b);
    };
    mk("ff-check-required", "检查必填", checkRequired);
    mk("ff-reset-form", "重置表单", resetForm, "将所有表单域恢复为默认值");
    mk("ff-import-data", "导入数据", importData, "从 XFDF/XML 或 CSV 导入字段值");
    mk("ff-export-data", "导出数据", exportData, "导出字段数据为 XFDF 或 CSV");
    mk("ff-exit", "完成退出", () => exitFillMode(true), "退出填写模式并刷新页面外观");
    document.body.appendChild(barFill);
  }

  async function resetForm() {
    clearTextTimers();
    if (!S.docId) return;
    try {
      const res = await invoke("pdf_form_reset", { docId: S.docId });
      if (res && res.base64) {
        lastWorkingB64 = res.base64;
        await refreshBytes(res.base64);
        lastWorkingB64 = null;
        markDirty();
        await loadFields();
        if (fillMode) buildFillOverlays();
        setStatus(`表单已重置（${res.count} 个字段）`);
      }
    } catch (e) { setStatus("重置表单失败: " + e); }
  }

  async function importData() {
    clearTextTimers();
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    const path = await ctx.openDialog({ multiple: false, filters: [{ name: "表单数据文件", extensions: ["xfdf", "xml", "csv"] }] });
    if (!path) return;
    try {
      const b64 = await invoke("read_file_base64", { path });
      const text = decodeB64Text(b64);
      const isCsv = /\.csv$/i.test(path);
      const cmd = isCsv ? "pdf_form_import_csv" : "pdf_form_import_xfdf";
      const key = isCsv ? "csv" : "xml";
      const res = await invoke(cmd, { docId: S.docId, [key]: text });
      if (res && res.base64) {
        lastWorkingB64 = null;
        await refreshBytes(res.base64);
        markDirty();
      }
      await loadFields();
      if (fillMode) buildFillOverlays();
      if (designMode) buildDesignOverlays();
      setStatus(`已导入 ${res ? res.count : 0} 个字段的值`);
    } catch (e) { setStatus("导入表单数据失败: " + e); }
  }

  async function exportData() {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    const fmt = await openModal({
      title: "导出表单数据格式",
      fields: [{ key: "fmt", label: "导出格式", type: "select", value: "xfdf", options: [{ value: "xfdf", label: "XFDF（通用 XML 批注/表单数据格式）" }, { value: "csv", label: "CSV（表格/Excel 可打开）" }] }],
    });
    if (!fmt || fmt.__extra || !fmt.fmt) return;
    const isCsv = fmt.fmt === "csv";
    const path = await ctx.saveDialog({ defaultPath: isCsv ? "form-data.csv" : "form-data.xfdf", filters: [{ name: isCsv ? "CSV" : "XFDF", extensions: [isCsv ? "csv" : "xfdf"] }] });
    if (!path) return;
    try {
      await invoke(isCsv ? "pdf_form_export_csv" : "pdf_form_export_xfdf", { docId: S.docId, path });
      setStatus(`表单数据已导出 → ${path.split(/[\\/]/).pop()}`);
    } catch (e) { setStatus("导出表单数据失败: " + e); }
  }

  async function enterFillMode() {
    await exitDesignMode(false);
    if (fillMode) { await exitFillMode(true); return; }
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    await loadFields();
    fillMode = true;
    S._formFillMode = true;
    document.getElementById("btn-form-fill-mode")?.classList.add("active");
    buildFillOverlays();
    buildFillBar();
    setStatus(`交互填写模式：页面上 ${fields.length} 个表单控件可直接输入（Tab 切换），修改实时写入文档`);
  }

  async function exitFillMode(refreshView = false) {
    if (!fillMode) return;
    await flushFillBackend(refreshView);
    fillMode = false;
    S._formFillMode = false;
    document.getElementById("btn-form-fill-mode")?.classList.remove("active");
    cleanFillOverlays();
  }

  // -------------------------------------------------------------------- Designer mode
  function cleanDesignOverlays() {
    document.querySelectorAll(".form-design-layer").forEach((el) => el.remove());
    document.getElementById("form-design-bar")?.remove();
    barDesign = null;
  }

  function buildDesignOverlays() {
    document.querySelectorAll('.form-design-layer').forEach((el) => el.remove());
    if (!designMode) return;
    const pickedIds = tabPick ? tabPick.items.map((x) => x.widgetId) : [];
    for (const o of S.pageObjs) {
      if (!document.contains(o.wrapper)) continue;
      const layer = document.createElement("div");
      layer.className = "form-design-layer";
      layer.dataset.page = String(o.pageNumber);
      o.wrapper.appendChild(layer);
      const pageFields = fields.filter((f) => f.page === o.pageNumber && (f.annotFlags & 34) === 0);
      for (const f of pageFields) {
        const p = ptToCss(o, f.rect);
        const el = document.createElement("div");
        el.className = "fd-item" + (f.widgetId === selectedWidgetId ? " selected" : "");
        el.dataset.widgetId = f.widgetId;
        el.dataset.fieldKind = f.kind;
        el.style.left = `${p.left}px`;
        el.style.top = `${p.top}px`;
        el.style.width = `${Math.max(8, p.w)}px`;
        el.style.height = `${Math.max(8, p.h)}px`;
        const tag = document.createElement("span");
        tag.className = "fd-tag";
        tag.textContent = `${KIND_LABEL[f.kind] || f.kind}: ${f.name}`;
        el.appendChild(tag);
        const handle = document.createElement("div");
        handle.className = "fd-resize";
        el.appendChild(handle);
        const ti = pickedIds.indexOf(f.widgetId);
        if (ti >= 0) {
          const badge = document.createElement("div");
          badge.className = "fd-tab-badge";
          badge.textContent = String(ti + 1);
          el.appendChild(badge);
        }

        el.onpointerdown = (ev) => {
          if (ev.button !== 0) return;
          ev.stopPropagation();
          ev.preventDefault();
          if (pendingKind) return;
          if (tabPick) {
            if (!tabPick.items.some((x) => x.widgetId === f.widgetId)) tabPick.items.push({ widgetId: f.widgetId, page: f.page });
            buildDesignOverlays();
            updateTabButton();
            return;
          }
          selectDesignField(f.widgetId);
          const isResize = ev.target === handle;
          startFieldDrag(ev, o, f, el, isResize);
        };
        el.ondblclick = (ev) => {
          ev.stopPropagation();
          if (!pendingKind && !tabPick) openFieldProps(f);
        };
        layer.appendChild(el);
      }
    }
  }

  function selectDesignField(widgetId) {
    selectedWidgetId = widgetId;
    document.querySelectorAll(".fd-item").forEach((el) => el.classList.toggle("selected", el.dataset.widgetId === widgetId));
  }

  function startFieldDrag(e, o, f, el, isResize) {
    const sx = e.clientX, sy = e.clientY;
    const origLeftCss = parseFloat(el.style.left) || 0;
    const origTopCss = parseFloat(el.style.top) || 0;
    const origWcss = parseFloat(el.style.width) || 10;
    const origHcss = parseFloat(el.style.height) || 10;
    let moved = false;
    const onMove = (ev) => {
      const dx = ev.clientX - sx, dy = ev.clientY - sy;
      if (Math.abs(dx) > 3 || Math.abs(dy) > 3) moved = true;
      if (moved) {
        if (!isResize) {
          el.style.left = `${origLeftCss + dx}px`;
          el.style.top = `${origTopCss + dy}px`;
        } else {
          el.style.width = `${Math.max(12, origWcss + dx)}px`;
          el.style.height = `${Math.max(12, origHcss + dy)}px`;
        }
      }
    };
    const cleanupDrag = () => {
      window.removeEventListener("pointermove", onMove, true);
      window.removeEventListener("pointerup", onUp, true);
      window.removeEventListener("pointercancel", onCancel, true);
    };
    const onCancel = () => {
      cleanupDrag();
      el.style.left = `${origLeftCss}px`;
      el.style.top = `${origTopCss}px`;
      el.style.width = `${origWcss}px`;
      el.style.height = `${origHcss}px`;
    };
    const onUp = async (ev) => {
      cleanupDrag();
      if (!moved) return;
      const [bx, by] = o.viewport.convertToPdfPoint(0, 0);
      const [tx, ty] = o.viewport.convertToPdfPoint(ev.clientX - sx, ev.clientY - sy);
      const dxPt = tx - bx;
      const dyPt = ty - by;
      const newRect = isResize
        ? [f.rect[0], f.rect[1] + dyPt, Math.max(10, f.rect[2] + dxPt), Math.max(10, f.rect[3] - dyPt)]
        : [f.rect[0] + dxPt, f.rect[1] + dyPt, f.rect[2], f.rect[3]];
      await patchField(selectedWidgetId || f.id, { rect: newRect }, isResize ? "已调整字段大小" : "已移动表单域");
    };
    window.addEventListener("pointermove", onMove, true);
    window.addEventListener("pointerup", onUp, true);
    window.addEventListener("pointercancel", onCancel, true);
  }

  async function patchField(id, patch, okMsg) {
    try {
      const res = await invoke("pdf_form_update", { docId: S.docId, id: selectedWidgetId || id, patch });
      if (res && res.base64) {
        lastWorkingB64 = null;
        await refreshBytes(res.base64);
        markDirty();
      }
      await loadFields();
      buildDesignOverlays();
      if (okMsg) setStatus(okMsg);
    } catch (e) { setStatus("更新表单域失败: " + e); }
  }

  function buildDesignBar() {
    barDesign = document.createElement("div");
    barDesign.id = "form-design-bar";
    const t = document.createElement("span");
    t.className = "fb-title";
    t.textContent = "表单设计";
    barDesign.appendChild(t);

    const palette = [
      ["fd-new-text", "+文本", "text"], ["fd-new-checkbox", "+复选", "checkbox"], ["fd-new-radio", "+单选", "radio"],
      ["fd-new-combo", "+下拉", "combo"], ["fd-new-list", "+列表", "list"], ["fd-new-button", "+按钮", "button"], ["fd-new-signature", "+签名", "signature"],
    ];
    for (const [id, label, kind] of palette) {
      const b = document.createElement("button");
      b.type = "button";
      b.id = id;
      b.textContent = label;
      b.title = `在画布上点击放置${KIND_LABEL[kind]}`;
      b.onclick = (e) => {
        e.stopPropagation();
        pendingKind = pendingKind === kind ? null : kind;
        barDesign.querySelectorAll("button").forEach((x) => x.classList.toggle("active", x === b && !!pendingKind));
        setStatus(pendingKind ? `在页面上点击放置「${KIND_LABEL[kind]}」（Esc 取消放置）` : "已取消放置类型");
      };
      barDesign.appendChild(b);
    }

    const add = (id, label, fn, title) => {
      const b = document.createElement("button");
      b.type = "button";
      b.id = id;
      b.textContent = label;
      if (title) b.title = title;
      b.onclick = (e) => { e.stopPropagation(); fn(b); };
      barDesign.appendChild(b);
      return b;
    };
    add("fd-props", "属性", async () => {
      const f = fields.find((x) => x.widgetId === selectedWidgetId);
      if (!f) { setStatus("请先点击选中一个表单域"); return; }
      await openFieldProps(f);
    });
    add("fd-delete", "删除", async () => {
      if (!selectedWidgetId) { setStatus("请先选中要删除的表单域"); return; }
      const c = await openConfirmModal({ title: "删除表单域", message: "确定从 PDF 中删除选中的表单域吗？页面内容不受影响。", buttons: [{ label: "删除", value: "yes", primary: true }, { label: "取消", value: null }] });
      if (c !== "yes") return;
      try {
        const res = await invoke("pdf_form_delete", { docId: S.docId, id: selectedWidgetId });
        selectedWidgetId = "";
        if (res && res.base64) { await refreshBytes(res.base64); markDirty(); }
        await loadFields();
        buildDesignOverlays();
        setStatus("已删除表单域");
      } catch (e) { setStatus("删除表单域失败: " + e); }
    });
    add("fd-tab-order", "Tab顺序", toggleTabPick, "按点击顺序设置当前页表单 Tab 切换顺序，再次点击完成");
    add("fd-import-data", "导入数据", importData);
    add("fd-export-data", "导出数据", exportData);
    add("fd-exit", "退出", () => exitDesignMode(true));
    document.body.appendChild(barDesign);
  }

  function updateTabButton() {
    const b = document.getElementById("fd-tab-order");
    if (b && tabPick) b.textContent = `完成(${tabPick.items.length})`;
    else if (b) b.textContent = "Tab顺序";
  }

  async function toggleTabPick() {
    if (!tabPick) {
      tabPick = { items: [], origText: "Tab顺序" };
      updateTabButton();
      buildDesignOverlays();
      setStatus("Tab 顺序设置：在页面上按期望切换顺序依次点击表单域，点「完成」按钮生效");
      return;
    }
    const items = tabPick.items.slice();
    tabPick = null;
    updateTabButton();
    buildDesignOverlays();
    if (!items.length) { setStatus("已取消 Tab 顺序修改"); return; }
    try {
      const byPage = new Map();
      for (const it of items) {
        if (!byPage.has(it.page)) byPage.set(it.page, []);
        byPage.get(it.page).push(it.widgetId);
      }
      let lastB64 = null;
      for (const [page, wids] of byPage.entries()) {
        const res = await invoke("pdf_form_tab_order", { docId: S.docId, page, widgetIds: wids });
        if (res && res.base64) lastB64 = res.base64;
      }
      if (lastB64) { await refreshBytes(lastB64); markDirty(); }
      await loadFields();
      buildDesignOverlays();
      setStatus(`已更新 ${items.length} 个表单域的 Tab 顺序`);
    } catch (e) { setStatus("设置 Tab 顺序失败: " + e); }
  }

  async function openFieldProps(f) {
    const r = await openModal({
      title: `表单域属性：${f.name}`,
      fields: [
        { key: "name", label: "名称", type: "text", value: f.name, required: true, span: 2 },
        { key: "tooltip", label: "提示文字 (Tooltip)", type: "text", value: f.tooltip || "", span: 2 },
        { key: "fontSize", label: "字号 (pt)", type: "number", value: f.fontSize || 11, min: 4, max: 72, span: 1 },
        { key: "optionsText", label: "选项列表（逗号分隔）", type: "text", value: (f.options || []).join(","), span: 1, visibleIf: () => f.kind === "combo" || f.kind === "list" },
        { key: "required", label: "必填", type: "checkbox", value: !!f.required },
        { key: "readOnly", label: "只读", type: "checkbox", value: !!f.readOnly },
        { key: "multiline", label: "多行输入", type: "checkbox", value: !!f.multiline, visibleIf: () => f.kind === "text" },
      ],
    });
    if (!r || r.__extra || !r.name) return;
    const patch = {
      name: String(r.name), tooltip: String(r.tooltip || ""), fontSize: Number(r.fontSize) || 11,
      required: !!r.required, readOnly: !!r.readOnly, multiline: !!r.multiline, password: !!f.password, rect: null, options: null,
    };
    if ((f.kind === "combo" || f.kind === "list") && typeof r.optionsText === "string") {
      patch.options = r.optionsText.split(/[,，]/).map((s) => s.trim()).filter(Boolean);
    }
    await patchField(f.id, patch, "表单域属性已更新");
  }

  async function placeFieldOnPage(e, o) {
    const kind = pendingKind;
    pendingKind = null;
    document.querySelectorAll("#form-design-bar button.active").forEach((b) => b.classList.remove("active"));
    if (!kind) return;
    const r = o.wrapper.getBoundingClientRect();
    const vx = (e.clientX - r.left) * (o.viewport.width / r.width);
    const vy = (e.clientY - r.top) * (o.viewport.height / r.height);
    const [px, py] = o.viewport.convertToPdfPoint(vx, vy);
    const [w, h] = DEFAULT_SIZES[kind] || [120, 22];
    const rect = [Math.round(px), Math.round(py - h * 0.5), w, h];

    const autoName = `${kind}_${fields.filter((f) => f.kind === kind).length + 1}`;
    const res = await openModal({
      title: `新建${KIND_LABEL[kind]}`,
      fields: [
        { key: "name", label: kind === "radio" ? "单选组名称（同组同名）" : "字段名称", type: "text", value: autoName, required: true, span: 2 },
        { key: "exportValue", label: "导出值（单选按钮导出值）", type: "text", value: "Choice1", span: 2, visibleIf: () => kind === "radio" },
        { key: "value", label: kind === "button" ? "按钮文字" : "默认值", type: "text", value: kind === "button" ? "提交" : "", span: 2, visibleIf: () => kind !== "radio" && kind !== "signature" },
        { key: "optionsText", label: "选项（用逗号分隔）", type: "text", value: "选项一,选项二,选项三", span: 2, visibleIf: () => kind === "combo" || kind === "list" },
        { key: "required", label: "必填项", type: "checkbox", value: false },
        { key: "multiline", label: "允许多行", type: "checkbox", value: false, visibleIf: () => kind === "text" },
      ],
    });
    if (!res || res.__extra || !res.name) return;
    const opts = (kind === "combo" || kind === "list") ? String(res.optionsText || "").split(/[,，]/).map((s) => s.trim()).filter(Boolean) : [];
    try {
      const out = await invoke("pdf_form_add_field", {
        docId: S.docId,
        spec: {
          page: o.pageNumber, name: String(res.name), kind, rect, value: String(res.value || ""), options: opts,
          exportValue: String(res.exportValue || ""), tooltip: "", multiline: !!res.multiline, password: false,
          required: !!res.required, readOnly: false, editable: false, fontSize: 11,
        },
      });
      if (out && out.base64) { await refreshBytes(out.base64); markDirty(); }
      await loadFields();
      const created = fields.find((x) => x.name === String(res.name));
      selectedWidgetId = created ? created.widgetId : "";
      buildDesignOverlays();
      setStatus(`已创建${KIND_LABEL[kind]}「${res.name}」`);
    } catch (err) { setStatus("创建表单域失败: " + err); }
  }

  // Listen clicks on viewer when placing new field (capture so canvas annotation tools don't draw)
  document.getElementById("viewer")?.addEventListener("pointerdown", (e) => {
    if (!designMode || !pendingKind) return;
    const w = e.target.closest(".page-wrapper");
    if (!w) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    const o = S.pageObjs.find((pg) => pg.pageNumber === Number(w.dataset.page));
    if (o) placeFieldOnPage(e, o);
  }, true);

  async function enterDesignMode() {
    if (designMode) { await exitDesignMode(true); return; }
    await exitFillMode(true);
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    await loadFields();
    designMode = true;
    S._formDesignMode = true;
    pendingKind = null;
    tabPick = null;
    selectedWidgetId = "";
    document.getElementById("btn-form-design-mode")?.classList.add("active");
    buildDesignOverlays();
    buildDesignBar();
    setStatus(`表单设计器（${fields.length} 个表单域）：点击选中拖动/缩放，双击改属性，点上方「+」后在页面点击新建`);
  }

  async function exitDesignMode(refreshView = false) {
    if (!designMode) return;
    if (tabPick) tabPick = null;
    designMode = false;
    S._formDesignMode = false;
    pendingKind = null;
    document.getElementById("btn-form-design-mode")?.classList.remove("active");
    cleanDesignOverlays();
    if (refreshView && lastWorkingB64) {
      const b = lastWorkingB64; lastWorkingB64 = null;
      await refreshBytes(b);
    }
  }

  // Keep overlay DOM fresh on zoom/re-render and clean on tab switch/modal open.
  const viewer = document.getElementById("viewer");
  if (viewer && typeof MutationObserver !== "undefined") {
    new MutationObserver(() => {
      if (fillMode) buildFillOverlays();
      else if (designMode) buildDesignOverlays();
    }).observe(viewer, { childList: true });
  }
  const tm = document.getElementById("text-modal");
  if (tm && typeof MutationObserver !== "undefined") {
    new MutationObserver(() => {
      const open = !tm.classList.contains("hidden");
      if (barFill) barFill.style.display = open ? "none" : "flex";
      if (barDesign) barDesign.style.display = open ? "none" : "flex";
    }).observe(tm, { attributes: true, attributeFilter: ["class"] });
  }
  document.querySelectorAll(".rtab").forEach((tb) => {
    tb.addEventListener("click", () => {
      if (tb.dataset.tab !== "edit" && tb.dataset.tab !== "form" && (fillMode || designMode)) {
        exitFillMode(true);
        exitDesignMode(true);
      }
    });
  });
  window.addEventListener("keydown", (e) => {
    if (e.key !== "Escape") return;
    if (pendingKind) { pendingKind = null; setStatus("已取消放置表单域"); return; }
    if (tabPick) { tabPick = null; updateTabButton(); buildDesignOverlays(); setStatus("已取消 Tab 顺序设置"); return; }
    const modalOpen = tm && !tm.classList.contains("hidden");
    if (!modalOpen && (fillMode || designMode)) {
      if (fillMode) exitFillMode(true);
      if (designMode) exitDesignMode(true);
    }
  });

  // Expose hooks for M10 JS integration and external triggers
  async function openFillMode() { if (!fillMode) await enterFillMode(); }
  async function openDesignMode() { if (!designMode) await enterDesignMode(); }
  UI.formFillControl = {
    enterFillMode,
    enterDesignMode,
    openFillMode,
    openDesignMode,
    refreshFields: async () => { await loadFields(); if (fillMode) buildFillOverlays(); },
    importData,
    exportData,
    resetForm,
    checkRequired,
    isDesignMode: () => designMode,
    isFillMode: () => fillMode,
    placeFieldKind: async (kind) => {
      await openDesignMode();
      const b = barDesign ? barDesign.querySelector(`#fd-new-${kind}`) : null;
      if (b) b.click(); else setStatus("表单设计栏尚未就绪，请确认已打开 PDF 后重试");
    },
    editSelectedProps: async () => {
      await openDesignMode();
      const fld = fields.find((x) => x.widgetId === selectedWidgetId);
      if (!fld) { setStatus("请先点击页面上的表单域选中后，再点击「域属性」"); return; }
      await openFieldProps(fld);
    },
    deleteSelectedField: () => {
      if (!designMode || !barDesign) { setStatus("请先进入「设计表单」模式并点击选中一个表单域"); return; }
      const b = barDesign.querySelector("#fd-delete");
      if (b) b.click();
    },
    toggleTabOrder: async () => {
      await openDesignMode();
      await toggleTabPick();
    },
    exitMode: () => {
      if (fillMode) { const b = document.getElementById("ff-exit"); if (b) b.click(); }
      else if (designMode) { const b = document.getElementById("fd-exit"); if (b) b.click(); }
      else setStatus("当前不在表单填写或设计模式中");
    },
    listFieldsSummary: async () => {
      if (!S.docId) { setStatus("请先打开 PDF"); return []; }
      await loadFields();
      return fields.map((x) => ({ name: x.name, kindLabel: KIND_LABEL[x.kind] || x.kind, value: x.value, required: !!x.required }));
    },
  };

  const bFill = document.getElementById("btn-form-fill-mode");
  const bDes = document.getElementById("btn-form-design-mode");
  if (bFill) bFill.onclick = () => { enterFillMode(); };
  if (bDes) bDes.onclick = () => { enterDesignMode(); };
}
