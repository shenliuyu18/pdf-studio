// Professional Ribbon completion: Form tab, comment exchange/flatten, bookmarks, layer/attachment panels, measure & Windows Open With registration.

export function initRibbonProExtras(ctx) {
  const { S, UI, invoke, setStatus, openConfirmModal } = ctx;
  const $b = (id) => document.getElementById(id);
  const bind = (id, fn) => { const b = $b(id); if (b) b.onclick = fn; };
  const sp = (panel) => { if (typeof ctx.switchPanel === "function") ctx.switchPanel(panel); else if (UI.switchPanel) UI.switchPanel(panel); };
  const needDoc = (fn) => (...args) => { if (!S.docId) { setStatus("请先打开 PDF"); return; } return fn(...args); };
  const fc = () => UI.formFillControl || null;

  // ---- Form tab ----
  bind("btn-form-tab-fill", () => { const m = fc(); if (m) m.openFillMode(); });
  bind("btn-form-tab-design", () => { const m = fc(); if (m) m.openDesignMode(); });
  const kinds = { text: "文本域", checkbox: "复选框", radio: "单选框", combo: "下拉框", list: "列表框", button: "按钮域", signature: "签名域" };
  for (const k of Object.keys(kinds)) {
    bind(`btn-fd-tab-${k}`, needDoc(() => fc() && fc().placeFieldKind(k)));
  }
  bind("btn-fd-tab-exit", () => { const m = fc(); if (m) m.exitMode(); });
  bind("btn-fd-tab-fields", needDoc(async () => {
    const m = fc();
    if (!m) return;
    const list = await m.listFieldsSummary();
    if (!list) return;
    const preview = list.slice(0, 20).map((f) => `${f.name}（${f.kindLabel}${f.required ? "·必填" : ""}）`).join("、");
    await openConfirmModal({
      title: `表单域清单（共 ${list.length} 个）`,
      message: list.length ? preview + (list.length > 20 ? ` …等共 ${list.length} 个` : "") : "当前 PDF 暂无 AcroForm 表单域，可用左侧「表单域类型」添加。",
      buttons: [{ label: "知道了", value: "ok", primary: true }],
    });
  }));
  bind("btn-fd-tab-props", needDoc(() => fc() && fc().editSelectedProps()));
  bind("btn-fd-tab-delete", needDoc(() => fc() && fc().deleteSelectedField()));
  bind("btn-fd-tab-order", needDoc(() => fc() && fc().toggleTabOrder()));
  bind("btn-form-data-import", needDoc(() => fc() && fc().importData()));
  bind("btn-form-data-export", needDoc(() => fc() && fc().exportData()));
  bind("btn-form-reset", needDoc(() => fc() && fc().resetForm()));
  bind("btn-form-check-required", needDoc(() => fc() && fc().checkRequired()));
  bind("btn-form-legacy-fill", () => { const b = $b("btn-form"); if (b) b.click(); });
  bind("btn-form-legacy-add", needDoc(() => { const b = $b("btn-field-text"); if (b) b.click(); }));

  // ---- Comment management & exchange ----
  const ar = () => UI.annotReviewActions || {};
  bind("btn-annot-import-xfdf", needDoc(() => ar().importXfdf && ar().importXfdf()));
  bind("btn-annot-export-xfdf", needDoc(() => ar().exportXfdf && ar().exportXfdf()));
  bind("btn-annot-summary", needDoc(() => ar().exportSummary && ar().exportSummary()));
  bind("btn-annot-flatten", needDoc(() => ar().flatten && ar().flatten()));
  bind("btn-commit-session", needDoc(() => ar().commitSession && ar().commitSession()));
  bind("btn-annot-open-panel", () => sp("comments"));

  // ---- Bookmark management ----
  bind("btn-bm-add-current", needDoc(() => { if (UI.bookmarkActions && UI.bookmarkActions.addTop) UI.bookmarkActions.addTop(); }));
  bind("btn-bm-open-panel", () => sp("bookmarks"));

  // ---- Panels & Engineering measure ----
  bind("btn-panel-layers", () => sp("layers"));
  bind("btn-panel-attach", () => sp("attach"));
  const measureToggle = (kind) => () => {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    if (typeof UI._proMeasureState !== "function" || typeof UI._setMeasureKindForTest !== "function") return;
    const cur = UI._proMeasureState().kind;
    UI._setMeasureKindForTest(cur === kind ? null : kind);
  };
  bind("btn-measure-perimeter", measureToggle("perimeter"));
  bind("btn-measure-angle", measureToggle("angle"));
  bind("btn-measure-exit", () => {
    if (typeof UI._setMeasureKindForTest === "function") { UI._setMeasureKindForTest(null); setStatus("已退出工程测量模式"); }
  });

  // ---- Windows Open With registration in Backstage Options ----
  const fmtAssocStatus = (st) => {
    if (!st) return "";
    const state = st.registered ? "已注册到 Windows「打开方式」" : "尚未注册到「打开方式」";
    const cmd = st.commandMatchesExe ? "命令路径与当前程序一致" : (st.registered ? "已注册命令指向其他路径，点击「更新为当前程序路径」可修正" : "");
    return `${state}${cmd ? "（" + cmd + "）" : ""}；当前程序：${st.exePath}；系统默认 .pdf 程序：${st.currentDefaultProgId || "未设置"}（本操作不会修改系统默认程序）`;
  };
  const refreshAssocStatus = async () => {
    const el = $b("assoc-status-text");
    try {
      const st = await invoke("pdf_open_with_status");
      if (el) el.textContent = fmtAssocStatus(st);
    } catch {
      if (el) el.textContent = "当前环境未连接 Windows 文件关联接口（浏览器预览模式下不可用；安装包或桌面程序内可用）。";
    }
  };
  bind("btn-assoc-register", async () => {
    try {
      const st = await invoke("pdf_register_open_with");
      const el = $b("assoc-status-text");
      if (el) el.textContent = fmtAssocStatus(st);
      setStatus("已将 PDF Studio 添加到 .pdf 打开方式（右键任意 PDF →「打开方式」即可选择 PDF Studio）");
    } catch (e) { setStatus("注册打开方式失败: " + e); }
  });
  bind("btn-assoc-unregister", async () => {
    try {
      const st = await invoke("pdf_unregister_open_with");
      const el = $b("assoc-status-text");
      if (el) el.textContent = fmtAssocStatus(st);
      setStatus("已从 Windows 打开方式移除 PDF Studio");
    } catch (e) { setStatus("移除打开方式失败: " + e); }
  });
  document.querySelectorAll('.bs-nav-item[data-bspage="options"]').forEach((b) => b.addEventListener("click", refreshAssocStatus));
  if ($b("assoc-status-text")) refreshAssocStatus();

  S._ribbonProExtrasReady = true;
}
