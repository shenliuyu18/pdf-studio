// Professional page utilities (reverse, interleave merge, background, PageLabels, auto bookmarks) and Find & Replace wizard.

import "../styles/proProductivity.css";

function parsePageNums(str, maxPage) {
  const s = String(str || "").trim();
  if (!s) return null;
  const out = new Set();
  for (const part of s.split(/[,，;；\s]+/)) {
    if (!part) continue;
    const m = part.match(/^(\d+)\s*[-–]\s*(\d+)$/);
    if (m) {
      let a = parseInt(m[1], 10), b = parseInt(m[2], 10);
      if (a > b) [a, b] = [b, a];
      for (let i = a; i <= b; i++) if (i >= 1 && i <= maxPage) out.add(i);
    } else if (/^\d+$/.test(part)) {
      const n = parseInt(part, 10);
      if (n >= 1 && n <= maxPage) out.add(n);
    }
  }
  return out.size ? [...out].sort((a, b) => a - b) : null;
}

function escapeHtml(s) {
  return String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}

export function initProProductivity(ctx) {
  const { S, invoke, setStatus, openModal, openConfirmModal, openDialog, refreshBytes, markDirty } = ctx;
  const needDoc = () => { if (!S.docId) { setStatus("请先打开 PDF"); return false; } return true; };
  const commitAndRefresh = async (res, msg) => {
    await refreshBytes(res.base64);
    if (res.count !== 0) markDirty(true);
    setStatus(msg);
  };

  const bind = (id, fn) => { const b = document.getElementById(id); if (b) b.onclick = fn; };

  bind("btn-page-reverse", async () => {
    if (!needDoc()) return;
    const ok = await openConfirmModal({
      title: "逆序全部页序",
      message: `将把整个文档的页序完全反转（共 ${S.numPages} 页）。此操作可通过 Ctrl+Z 撤销。`,
      buttons: [{ label: "逆序页序", value: "ok", primary: true }, { label: "取消", value: null }],
    });
    if (ok !== "ok") return;
    try {
      const res = await invoke("pdf_reverse_pages", { docId: S.docId });
      await commitAndRefresh(res, `已将全部 ${res.count} 页逆序排列（可撤销）`);
    } catch (e) { setStatus("逆序失败: " + e); }
  });

  bind("btn-page-interleave", async () => {
    if (!needDoc()) return;
    const path = await openDialog({ multiple: false, filters: [{ name: "PDF", extensions: ["pdf"] }] });
    if (!path) return;
    const v = await openModal({
      title: "交叉间隔合并",
      fields: [
        { key: "info", label: "另一份 PDF", type: "text", span: 2, value: path.split(/[\\/]/).pop(), required: false },
        { key: "reverseSecond", label: "第二份 PDF 页序倒序交错（适合背页反序扫描）", type: "checkbox", value: false },
      ],
      okText: "交叉合并",
    });
    if (!v) return;
    try {
      const res = await invoke("pdf_interleave_merge", { docId: S.docId, otherPath: path, reverseSecond: !!v.reverseSecond });
      await commitAndRefresh(res, `交叉合并完成，当前文档共 ${res.count} 页`);
    } catch (e) { setStatus("交叉合并失败: " + e); }
  });

  bind("btn-page-background", async () => {
    if (!needDoc()) return;
    const v = await openModal({
      title: "设置页面背景色",
      fields: [
        { key: "colorHex", label: "背景颜色 (#RRGGBB)", type: "color", value: "#fff8e7", required: true },
        { key: "opacity", label: "不透明度 (0.05 ~ 1.0)", type: "number", value: 0.35, min: 0.05, max: 1 },
        { key: "range", label: "页码范围（留空为全部页）", type: "text", value: "", placeholder: "例如：1-3,5", span: 2 },
      ],
      validate: (vals) => (!/^#[0-9a-fA-F]{6}$/.test(String(vals.colorHex || "").trim()) ? "颜色须为 #RRGGBB 格式，例如 #fff8e7" : null),
      okText: "应用背景",
    });
    if (!v) return;
    const pages = parsePageNums(v.range, S.numPages);
    if (String(v.range || "").trim() && !pages) { setStatus("页码范围格式无效"); return; }
    try {
      const res = await invoke("pdf_page_background", { docId: S.docId, colorHex: String(v.colorHex).trim(), opacity: v.opacity || 0.35, pages });
      await commitAndRefresh(res, `已为 ${res.count} 页设置背景色（可撤销）`);
    } catch (e) { setStatus("设置背景失败: " + e); }
  });

  bind("btn-page-labels", async () => {
    if (!needDoc()) return;
    const v = await openModal({
      title: "页码标签格式 (PageLabels)",
      fields: [
        {
          key: "style", label: "主体页码格式", type: "select", value: "decimal", span: 2,
          options: [
            { value: "decimal", label: "阿拉伯数字 (1, 2, 3…)" },
            { value: "lower-roman", label: "小写罗马数字 (i, ii, iii…)" },
            { value: "upper-roman", label: "大写罗马数字 (I, II, III…)" },
          ],
        },
        { key: "frontRomanPages", label: "前置罗马页数（如封面目录 0 表示无）", type: "number", value: 0, min: 0 },
        { key: "start", label: "主体起始页码", type: "number", value: 1, min: 1 },
        { key: "prefix", label: "页码前缀（可留空，如 A-）", type: "text", value: "", span: 2 },
      ],
      okText: "写入页码标签",
    });
    if (!v) return;
    try {
      const res = await invoke("pdf_set_page_labels", {
        docId: S.docId,
        style: v.style || "decimal",
        frontRomanPages: Math.max(0, Math.round(v.frontRomanPages || 0)),
        start: Math.max(1, Math.round(v.start || 1)),
        prefix: (v.prefix || "").trim() || null,
      });
      await commitAndRefresh(res, `已为 ${res.count} 页写入页码标签（支持阅读器按罗马/字母显示）`);
    } catch (e) { setStatus("写入页码标签失败: " + e); }
  });

  bind("btn-auto-bookmarks", async () => {
    if (!needDoc()) return;
    const v = await openModal({
      title: "按标题字号自动生成目录书签",
      fields: [
        { key: "replaceExisting", label: "替换现有全部书签（不勾选则在现有书签后追加）", type: "checkbox", value: false },
      ],
      okText: "自动识别生成",
    });
    if (!v) return;
    setStatus("正在按字体层级分析标题…");
    try {
      const res = await invoke("pdf_auto_bookmarks", { docId: S.docId, replaceExisting: !!v.replaceExisting });
      if (res.count > 0) {
        await commitAndRefresh(res, `已自动识别并生成 ${res.count} 条多级书签（可撤销）`);
        try { if (ctx.refreshBookmarks) ctx.refreshBookmarks(); } catch {}
      } else {
        setStatus("未检测到明显大于正文的标题字号文本，未生成书签");
      }
    } catch (e) { setStatus("自动生成书签失败: " + e); }
  });

  // ---- Find & Replace ----
  let frModal = null;
  let frEscHandler = null;

  function closeFrModal() {
    if (frModal) { frModal.remove(); frModal = null; }
    if (frEscHandler) { window.removeEventListener("keydown", frEscHandler, true); frEscHandler = null; }
  }

  function showFrPreview(preview, query, replacement, matchCase) {
    closeFrModal();
    frModal = document.createElement("div");
    frModal.id = "fr-preview-modal";
    frModal.setAttribute("role", "dialog");
    frModal.setAttribute("aria-modal", "true");
    const rows = preview.items.slice(0, 150).map((it) =>
      `<div class="fr-row"><span class="fr-pg">第 ${it.page} 页</span><span class="fr-old">${escapeHtml(it.oldText)}</span><span class="fr-arrow">→</span><span class="fr-new">${escapeHtml(it.newText)}</span></div>`
    ).join("");
    frModal.innerHTML = `
      <div class="modal-card fr-card">
        <div class="modal-head"><div class="modal-title">查找并替换 — 共 ${preview.total} 处匹配（涉及 ${preview.pagesWithMatches} 页）</div></div>
        <div class="modal-body">
          <div class="fr-summary">查找「${escapeHtml(query)}」→ 替换为「${escapeHtml(replacement || "")}」${matchCase ? "（区分大小写）" : ""}</div>
          <div class="fr-list">${rows}</div>
          ${preview.items.length > 150 ? `<div class="fr-more">列表仅显示前 150 条，替换将覆盖全部 ${preview.total} 处匹配</div>` : ""}
          <div class="modal-hint">按原字体与位置改写文本段；较长的新文本可能超出原行宽。</div>
        </div>
        <div class="modal-actions">
          <button id="fr-apply-btn" class="office-primary-btn" type="button">全部替换</button>
          <button id="fr-cancel-btn" class="office-secondary-btn" type="button">取消</button>
        </div>
      </div>`;
    document.body.appendChild(frModal);
    document.getElementById("fr-cancel-btn").onclick = () => closeFrModal();
    frModal.addEventListener("mousedown", (e) => { if (e.target === frModal) closeFrModal(); });
    frEscHandler = (e) => { if (e.key === "Escape") { e.stopPropagation(); e.preventDefault(); closeFrModal(); } };
    window.addEventListener("keydown", frEscHandler, true);

    document.getElementById("fr-apply-btn").onclick = async () => {
      const applyB = document.getElementById("fr-apply-btn");
      const cancelB = document.getElementById("fr-cancel-btn");
      if (applyB) { applyB.disabled = true; applyB.textContent = "正在替换…"; }
      if (cancelB) cancelB.disabled = true;
      try {
        const res = await invoke("pdf_find_replace_apply", { docId: S.docId, query, replacement, matchCase });
        closeFrModal();
        if (res.replaced > 0) {
          await refreshBytes(res.base64);
          markDirty(true);
          setStatus(`已替换 ${res.replaced} 处文字（一次 Ctrl+Z 可全部撤销）`);
        } else {
          setStatus("未执行替换（文档内容已变化，原匹配不再存在）");
        }
      } catch (e) {
        closeFrModal();
        setStatus("替换失败: " + e);
      }
    };
  }

  bind("btn-find-replace", async () => {
    if (!needDoc()) return;
    const v = await openModal({
      title: "查找并替换文字",
      fields: [
        { key: "query", label: "查找内容", type: "text", span: 2, value: S.searchQuery || "", placeholder: "输入要查找的文字（非正则）", required: true },
        { key: "replacement", label: "替换为（留空表示删除匹配文字）", type: "text", span: 2, value: "", required: false },
        { key: "matchCase", label: "区分大小写", type: "checkbox", value: false },
      ],
      okText: "查找预览",
    });
    if (!v || !String(v.query || "").trim()) return;
    try {
      const preview = await invoke("pdf_find_replace_preview", { docId: S.docId, query: v.query, replacement: v.replacement || "", matchCase: !!v.matchCase });
      if (preview.total === 0) {
        setStatus(`未找到匹配文字「${v.query}」`);
        return;
      }
      showFrPreview(preview, v.query, v.replacement || "", !!v.matchCase);
    } catch (e) { setStatus("查找预览失败: " + e); }
  });
}
