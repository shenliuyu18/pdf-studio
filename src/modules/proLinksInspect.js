// Visual link creation/management (URI & internal GoTo) and interactive Document Inspector cleanup wizard.

import "../styles/proLinksInspect.css";

export function initProLinksInspect(ctx) {
  const { S, UI, invoke, setStatus, openModal, openConfirmModal, refreshBytes, markDirty, redrawAll } = ctx;
  const needDoc = () => { if (!S.docId) { setStatus("请先打开 PDF"); return false; } return true; };
  const stillOnDoc = (docId0, epoch0) => S.docId === docId0 && S._docViewEpoch === epoch0;

  async function applyResultBase64(b64, docId0, epoch0, msg) {
    if (stillOnDoc(docId0, epoch0)) {
      await refreshBytes(b64);
      if (S.docId === docId0) {
        markDirty(true);
        try { redrawAll(); } catch {}
        setStatus(msg);
      }
    } else {
      UI.docTabs?.noteBackgroundUpdate?.(docId0, b64, true);
      setStatus(`${msg}（已在原标签生效，当前标签未受影响）`);
    }
  }

  function validateLinkTarget(v, maxPage) {
    const t = String(v.target || "").trim();
    if (!t) return "请填写目标网址或目标页码";
    if (v.kind === "uri") {
      const l = t.toLowerCase();
      if (!(l.startsWith("http://") || l.startsWith("https://") || l.startsWith("mailto:"))) {
        return "网页链接须以 http://、https:// 或 mailto: 开头";
      }
      return null;
    }
    if (!/^\d+$/.test(t) || parseInt(t, 10) < 1 || parseInt(t, 10) > maxPage) {
      return `目标页码须为 1-${maxPage} 之间的整数`;
    }
    return null;
  }

  function linkModalFields(prefillKind, prefillTarget) {
    return [
      {
        key: "kind", label: "链接类型", type: "select", value: prefillKind || "uri", span: 2,
        options: [
          { value: "uri", label: "网页链接（http/https 网址或 mailto 邮件地址）" },
          { value: "goto", label: "本文档内跳转（跳到指定页）" },
        ],
      },
      { key: "target", label: "目标网址或页码", type: "text", value: prefillTarget || "", span: 2, placeholder: "例如 https://example.com 或页码数字", required: true },
    ];
  }

  // ---- Link creation via region pick ----
  async function promptAddLinkForRect(page, rect) {
    const v = await openModal({
      title: `添加链接 — 第 ${page} 页框选区域`,
      fields: linkModalFields("uri", ""),
      validate: (vals) => validateLinkTarget(vals, S.numPages || 1),
      okText: "创建链接",
    });
    if (!v) return false;
    const docId0 = S.docId, epoch0 = S._docViewEpoch;
    try {
      const b64 = await invoke("pdf_add_link", { docId: docId0, page, rect, kind: v.kind || "uri", target: String(v.target || "").trim() });
      await applyResultBase64(b64, docId0, epoch0, "已添加链接批注（可 Ctrl+Z 撤销；点「管理链接」可查看或修改）");
      return true;
    } catch (e) { setStatus("添加链接失败: " + e); return false; }
  }

  async function runLinkAddFlow() {
    if (!needDoc()) return false;
    UI.reflowView?.close?.();
    if (!ctx.pickRegion) { setStatus("框选组件不可用"); return false; }
    const res = await ctx.pickRegion({
      title: "框选要添加链接的区域",
      hint: "在页面上按住左键拖动框选（松开鼠标即完成选择），Esc 取消",
      mode: "rect",
      multi: false,
    });
    if (!res || !Array.isArray(res.rects) || !res.rects.length) { setStatus("已取消链接框选"); return false; }
    return promptAddLinkForRect(res.page, res.rects[0]);
  }

  document.getElementById("btn-link-add")?.addEventListener("click", () => { runLinkAddFlow(); });

  // ---- Link manager modal ----
  let lmEl = null;
  let lmEsc = null;
  let lmScope = "all";

  function closeManager() {
    if (lmEl) { lmEl.remove(); lmEl = null; }
    if (lmEsc) { window.removeEventListener("keydown", lmEsc, true); lmEsc = null; }
  }

  window.addEventListener("pdfstudio:doc-context-change", closeManager);

  async function openManager() {
    if (!needDoc()) return;
    closeManager();
    const docId0 = S.docId;
    lmEl = document.createElement("div");
    lmEl.id = "link-manager-modal";
    lmEl.setAttribute("role", "dialog");
    lmEl.setAttribute("aria-modal", "true");
    lmEl.innerHTML = `
      <div class="modal-card lm-card">
        <div class="modal-head">
          <div class="modal-title">链接管理</div>
          <button type="button" class="lm-x" title="关闭链接管理">×</button>
        </div>
        <div class="modal-body">
          <div class="lm-bar">
            <select class="lm-scope" aria-label="链接显示范围">
              <option value="all">全部页面</option>
              <option value="page">仅当前页</option>
            </select>
            <span class="lm-count"></span>
          </div>
          <div class="lm-list"></div>
        </div>
        <div class="modal-actions lm-actions">
          <button id="lm-new-btn" class="office-primary-btn" type="button">框选新建链接</button>
          <button id="lm-close-btn" class="office-secondary-btn" type="button">关闭</button>
        </div>
      </div>`;
    document.body.appendChild(lmEl);
    lmEl.querySelector(".lm-scope").value = lmScope;
    lmEl.querySelector(".lm-scope").addEventListener("change", (e) => { lmScope = e.target.value; renderRows(); });

    let cached = [];
    const listEl = lmEl.querySelector(".lm-list");
    const countEl = lmEl.querySelector(".lm-count");

    function renderRows() {
      if (!lmEl) return;
      const curPage = S.currentPage || 1;
      const rows = lmScope === "page" ? cached.filter((x) => x.page === curPage) : cached;
      countEl.textContent = `显示 ${rows.length} / 共 ${cached.length} 个链接`;
      listEl.textContent = "";
      if (!rows.length) {
        const empty = document.createElement("div");
        empty.className = "lm-empty";
        empty.textContent = "当前范围内没有链接批注，可点击「框选新建链接」添加";
        listEl.appendChild(empty);
        return;
      }
      for (const item of rows) {
        const row = document.createElement("div");
        row.className = "lm-row";
        row.dataset.linkId = item.id;
        const pg = document.createElement("span"); pg.className = "lm-pg"; pg.textContent = `第 ${item.page} 页`;
        const kd = document.createElement("span"); kd.className = `lm-kind ${item.kind === "goto" ? "is-goto" : "is-uri"}`;
        kd.textContent = item.kind === "goto" ? "跳转" : "网页";
        const tgt = document.createElement("span"); tgt.className = "lm-target"; tgt.textContent = item.kind === "goto" ? `跳转到第 ${item.target} 页` : item.target; tgt.title = item.target;
        const eb = document.createElement("button"); eb.type = "button"; eb.className = "lm-btn lm-edit-btn"; eb.textContent = "修改";
        const db = document.createElement("button"); db.type = "button"; db.className = "lm-btn lm-del-btn"; db.textContent = "删除";
        eb.onclick = async () => {
          const v = await openModal({
            title: `修改链接 — 第 ${item.page} 页`,
            fields: linkModalFields(item.kind, item.target),
            validate: (vals) => validateLinkTarget(vals, S.numPages || 1),
            okText: "保存修改",
          });
          if (!v) return;
          const epoch0 = S._docViewEpoch;
          try {
            const b64 = await invoke("pdf_update_link", { docId: docId0, page: item.page, id: item.id, kind: v.kind || "uri", target: String(v.target || "").trim() });
            await applyResultBase64(b64, docId0, epoch0, "已更新链接目标（可撤销）");
            await reload();
          } catch (e) { setStatus("修改链接失败: " + e); }
        };
        db.onclick = async () => {
          const ok = await openConfirmModal({
            title: "删除链接批注",
            message: `确定删除第 ${item.page} 页的链接「${item.kind === "uri" ? item.target : "跳转到第 " + item.target + " 页"}」吗？（可 Ctrl+Z 撤销）`,
            buttons: [{ label: "删除", value: "yes", primary: true }, { label: "取消", value: "cancel" }],
          });
          if (ok !== "yes") return;
          const epoch0 = S._docViewEpoch;
          try {
            const b64 = await invoke("pdf_delete_link", { docId: docId0, page: item.page, id: item.id });
            await applyResultBase64(b64, docId0, epoch0, "已删除链接批注（可撤销）");
            await reload();
          } catch (e) { setStatus("删除链接失败: " + e); }
        };
        row.append(pg, kd, tgt, eb, db);
        listEl.appendChild(row);
      }
    }

    async function reload() {
      try {
        const res = await invoke("pdf_list_links", { docId: docId0 });
        if (!lmEl) return;
        cached = Array.isArray(res) ? res : [];
        renderRows();
      } catch (e) {
        if (lmEl) countEl.textContent = "加载链接失败: " + String(e);
      }
    }

    lmEl.querySelector(".lm-x").onclick = closeManager;
    lmEl.querySelector("#lm-close-btn").onclick = closeManager;
    lmEl.querySelector("#lm-new-btn").onclick = () => { closeManager(); runLinkAddFlow(); };
    lmEl.addEventListener("mousedown", (e) => { if (e.target === lmEl) closeManager(); });
    lmEsc = (e) => {
      if (e.key !== "Escape") return;
      if (!document.getElementById("text-modal")?.classList.contains("hidden")) return;
      if (!document.getElementById("confirm-modal")?.classList.contains("hidden")) return;
      e.stopPropagation(); e.preventDefault(); closeManager();
    };
    window.addEventListener("keydown", lmEsc, true);
    await reload();
  }

  document.getElementById("btn-link-list")?.addEventListener("click", () => { openManager(); });

  // ---- Interactive Document Inspector ----
  async function openInspector() {
    if (!needDoc()) return;
    const docId0 = S.docId, epoch0 = S._docViewEpoch;
    setStatus("正在扫描文档隐藏信息与可清理对象…");
    let rep;
    try {
      rep = await invoke("pdf_inspect_document", { docId: docId0 });
    } catch (e) { setStatus("文档审查扫描失败: " + e); return; }
    if (!stillOnDoc(docId0, epoch0)) { setStatus("文档标签已切换，已取消审查结果"); return; }
    const v = await openModal({
      title: "文档审查 — 勾选要清理的隐藏信息（一次撤销可恢复）",
      fields: [
        { key: "clearMetadata", label: `清除文档元数据与 XMP（Info ${rep.infoFields} 项${rep.hasXmp ? "，含 XMP" : ""}）`, type: "checkbox", value: true, hint: `另检测到表单域 ${rep.formFields} 个；审查清理会保留表单结构与填写值。` },
        { key: "removeJavascript", label: `移除 JavaScript 脚本与自动执行动作（检测到 ${rep.jsScripts} 处脚本）`, type: "checkbox", value: true },
        { key: "removeAttachments", label: `移除嵌入附件（${rep.attachments} 个）`, type: "checkbox", value: false },
        { key: "removeAnnotations", label: `移除页面批注（${rep.annotations} 条，保留链接与表单域）`, type: "checkbox", value: false },
        { key: "removeLinks", label: `移除网页与跳转链接（${rep.links} 个）`, type: "checkbox", value: false },
        { key: "removeOutline", label: `移除全部书签大纲（${rep.outlineItems} 个条目）`, type: "checkbox", value: false },
      ],
      validate: (vals) => (
        !vals.clearMetadata && !vals.removeJavascript && !vals.removeAttachments && !vals.removeAnnotations && !vals.removeLinks && !vals.removeOutline
          ? "请至少勾选一项要清理的内容" : null
      ),
      okText: "执行所选清理",
    });
    if (!v || !stillOnDoc(docId0, epoch0)) return;
    try {
      const res = await invoke("pdf_apply_inspect_clean", {
        docId: docId0,
        opts: {
          clearMetadata: !!v.clearMetadata,
          removeJavascript: !!v.removeJavascript,
          removeAttachments: !!v.removeAttachments,
          removeAnnotations: !!v.removeAnnotations,
          removeLinks: !!v.removeLinks,
          removeOutline: !!v.removeOutline,
        },
      });
      if (stillOnDoc(docId0, epoch0)) {
        await refreshBytes(res.base64);
        if (S.docId === docId0) {
          markDirty(true);
          try { if (UI.refreshAttachPanel) UI.refreshAttachPanel(); } catch {}
          const summary = res.removed && res.removed.length ? res.removed.join("、") : "所选项目";
          setStatus(`文档审查清理完成：已清理 ${summary}（一次 Ctrl+Z 可全部撤销）`);
        }
      } else {
        UI.docTabs?.noteBackgroundUpdate?.(docId0, res.base64, true);
        setStatus("文档审查清理已在原标签完成（当前标签未受影响）");
      }
    } catch (e) { setStatus("文档审查清理失败: " + e); }
  }

  document.getElementById("btn-doc-inspector")?.addEventListener("click", () => { openInspector(); });

  return { openManager, openInspector, runLinkAddFlow, promptAddLinkForRect };
}
