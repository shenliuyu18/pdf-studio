// Professional page utilities (reverse, interleave merge, background, PageLabels, auto bookmarks) and Find & Replace wizard.

import "../styles/proProductivity.css";

function parsePageNums(str, maxPage) {
  const s = String(str || "").trim();
  if (!s) return null;
  const out = new Set();
  for (const rawPart of s.split(/[,，;；]/)) {
    const part = rawPart.trim();
    if (!part) return null;
    const m = part.match(/^(\d+)\s*[-–]\s*(\d+)$/);
    if (m) {
      let a = parseInt(m[1], 10), b = parseInt(m[2], 10);
      if (a > b) [a, b] = [b, a];
      if (a < 1 || b > maxPage) return null;
      for (let i = a; i <= b; i++) out.add(i);
    } else if (/^\d+$/.test(part)) {
      const n = parseInt(part, 10);
      if (n < 1 || n > maxPage) return null;
      out.add(n);
    } else {
      return null;
    }
  }
  return out.size ? [...out].sort((a, b) => a - b) : null;
}

function appendHighlighted(parent, text, needle) {
  const src = String(text || "");
  const q = String(needle || "");
  if (!q) { parent.textContent = src; return; }
  const lowerSrc = src.toLowerCase();
  const lowerQ = q.toLowerCase();
  let pos = 0;
  while (pos < src.length) {
    const idx = lowerSrc.indexOf(lowerQ, pos);
    if (idx < 0) { parent.appendChild(document.createTextNode(src.slice(pos))); break; }
    if (idx > pos) parent.appendChild(document.createTextNode(src.slice(pos, idx)));
    const mk = document.createElement("mark");
    mk.className = "fr-hit";
    mk.textContent = src.slice(idx, idx + q.length);
    parent.appendChild(mk);
    pos = idx + q.length;
  }
}

export function initProProductivity(ctx) {
  const { S, UI, invoke, setStatus, openModal, openConfirmModal, openDialog, refreshBytes, markDirty } = ctx;
  const needDoc = () => { if (!S.docId) { setStatus("请先打开 PDF"); return false; } return true; };

  const stillOnDoc = (docId0, epoch0) => S.docId === docId0 && S._docViewEpoch === epoch0;

  const applyToolResult = async (res, docId0, epoch0, msg, forceDirty = true) => {
    const dirtyFlag = forceDirty && (res.count !== 0 || forceDirty === "always");
    const doMarkDirty = res.count !== 0;
    void dirtyFlag;
    if (stillOnDoc(docId0, epoch0)) {
      await refreshBytes(res.base64);
      if (S.docId === docId0) {
        if (doMarkDirty) markDirty(true);
        setStatus(msg);
      }
    } else {
      const name = UI.docTabs?.list?.().find((t) => t.docId === docId0)?.name || "原标签";
      UI.docTabs?.noteBackgroundUpdate?.(docId0, res.base64, doMarkDirty);
      setStatus(`${msg}（已在标签「${name}」中生效，切换到该标签查看）`);
    }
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
    const docId0 = S.docId, epoch0 = S._docViewEpoch;
    try {
      const res = await invoke("pdf_reverse_pages", { docId: docId0 });
      await applyToolResult(res, docId0, epoch0, `已将全部 ${res.count} 页逆序排列（可撤销）`);
    } catch (e) { setStatus("逆序失败: " + e); }
  });

  bind("btn-page-interleave", async () => {
    if (!needDoc()) return;
    const path = await openDialog({ multiple: false, filters: [{ name: "PDF", extensions: ["pdf"] }] });
    if (!path) return;
    const v = await openModal({
      title: "交叉间隔合并",
      fields: [
        { key: "reverseSecond", label: "第二份 PDF 页序倒序交错（适合背页反序扫描）", type: "checkbox", value: false, hint: `已选择另一份 PDF：${path.split(/[\\/]/).pop()}` },
      ],
      okText: "交叉合并",
    });
    if (!v) return;
    const docId0 = S.docId, epoch0 = S._docViewEpoch;
    try {
      const res = await invoke("pdf_interleave_merge", { docId: docId0, otherPath: path, reverseSecond: !!v.reverseSecond });
      await applyToolResult(res, docId0, epoch0, `交叉合并完成，当前文档共 ${res.count} 页`);
    } catch (e) { setStatus("交叉合并失败: " + e); }
  });

  bind("btn-page-background", async () => {
    if (!needDoc()) return;
    const v = await openModal({
      title: "设置页面背景色",
      fields: [
        { key: "colorHex", label: "背景颜色 (#RRGGBB)", type: "color", value: "#fff8e7", required: true },
        { key: "opacity", label: "不透明度 (0.05 ~ 1.0)", type: "number", value: 0.35, min: 0.05, max: 1, step: 0.05 },
        { key: "range", label: "页码范围（留空为全部页）", type: "text", value: "", placeholder: "例如：1-3, 5（空格分隔范围也可识别）", span: 2 },
      ],
      validate: (vals) => {
        if (!/^#[0-9a-fA-F]{6}$/.test(String(vals.colorHex || "").trim())) return "颜色须为 #RRGGBB 格式，例如 #fff8e7";
        const r = String(vals.range || "").trim();
        if (r && !parsePageNums(r, S.numPages)) return `页码范围无效或超出第 1-${S.numPages} 页（示例：1-3, 5）`;
        return null;
      },
      okText: "应用背景",
    });
    if (!v) return;
    const pages = parsePageNums(v.range, S.numPages);
    const opacity = Number.isFinite(v.opacity) ? v.opacity : 0.35;
    const docId0 = S.docId, epoch0 = S._docViewEpoch;
    try {
      const res = await invoke("pdf_page_background", { docId: docId0, colorHex: String(v.colorHex).trim(), opacity, pages });
      await applyToolResult(res, docId0, epoch0, `已为 ${res.count} 页设置背景色（可撤销）`);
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
        { key: "prefix", label: "主体页码前缀（可留空，如 A-）", type: "text", value: "", span: 2 },
      ],
      validate: (vals) => {
        if (Number.isFinite(vals.frontRomanPages) && vals.frontRomanPages >= S.numPages) {
          return `前置罗马页数需小于总页数（当前共 ${S.numPages} 页；全部页用小写罗马请把主体格式也选为小写罗马、前置页数填 0）`;
        }
        return null;
      },
      okText: "写入页码标签",
    });
    if (!v) return;
    const docId0 = S.docId, epoch0 = S._docViewEpoch;
    try {
      const res = await invoke("pdf_set_page_labels", {
        docId: docId0,
        style: v.style || "decimal",
        frontRomanPages: Math.max(0, Math.round(v.frontRomanPages || 0)),
        start: Math.max(1, Math.round(v.start || 1)),
        prefix: (v.prefix || "").trim() || null,
      });
      await applyToolResult(res, docId0, epoch0, `已为文档写入页码标签规则（${res.count} 段编号规则，支持阅读器按罗马/数字显示）`);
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
    const docId0 = S.docId, epoch0 = S._docViewEpoch;
    try {
      const res = await invoke("pdf_auto_bookmarks", { docId: docId0, replaceExisting: !!v.replaceExisting });
      if (res.count > 0) {
        await applyToolResult(res, docId0, epoch0, `已自动识别并生成 ${res.count} 条多级书签（可撤销）`);
        if (stillOnDoc(docId0, epoch0)) {
          try { if (ctx.refreshBookmarks) ctx.refreshBookmarks(); } catch {}
        }
      } else {
        setStatus("未检测到明显大于正文的标题字号文本，未生成书签");
      }
    } catch (e) { setStatus("自动生成书签失败: " + e); }
  });

  bind("btn-page-bg-image", async () => {
    if (!needDoc()) return;
    const path = await openDialog({ multiple: false, filters: [{ name: "图片文件 (PNG/JPEG)", extensions: ["png", "jpg", "jpeg"] }] });
    if (!path) return;
    const v = await openModal({
      title: "设置页面背景图片",
      fields: [
        {
          key: "fit", label: "底图填充方式", type: "select", value: "fit", span: 2,
          options: [
            { value: "fit", label: "适应页面（保持原图比例居中）" },
            { value: "fill", label: "铺满整页（保持比例，超出部分裁边）" },
            { value: "stretch", label: "拉伸铺满（铺满整页，不保持比例）" },
          ],
        },
        { key: "opacity", label: "不透明度 (0.05 ~ 1.0)", type: "number", value: 0.25, min: 0.05, max: 1, step: 0.05 },
        { key: "range", label: "页码范围（留空为全部页）", type: "text", value: "", placeholder: "例如：1-3, 5", span: 2 },
      ],
      validate: (vals) => {
        const r = String(vals.range || "").trim();
        if (r && !parsePageNums(r, S.numPages)) return `页码范围无效或超出第 1-${S.numPages} 页（示例：1-3, 5）`;
        return null;
      },
      okText: "应用背景图片",
    });
    if (!v) return;
    const pages = parsePageNums(v.range, S.numPages);
    const opacity = Number.isFinite(v.opacity) ? v.opacity : 0.25;
    const docId0 = S.docId, epoch0 = S._docViewEpoch;
    try {
      const res = await invoke("pdf_page_background_image", { docId: docId0, imagePath: path, fit: v.fit || "fit", opacity, pages });
      await applyToolResult(res, docId0, epoch0, `已为 ${res.count} 页添加背景图片（可撤销）`);
    } catch (e) { setStatus("设置背景图片失败: " + e); }
  });

  // ---- Find & Replace ----
  const lastFr = { query: "", replacement: "", matchCase: false };
  let frModal = null;
  let frEscHandler = null;

  function closeFrModal() {
    if (frModal) { frModal.remove(); frModal = null; }
    if (frEscHandler) { window.removeEventListener("keydown", frEscHandler, true); frEscHandler = null; }
  }

  window.addEventListener("pdfstudio:doc-context-change", closeFrModal);

  function showFrPreview(preview, query, replacement, matchCase, docId0, epoch0) {
    closeFrModal();
    const skipped = preview.skippedUnencodable || 0;
    frModal = document.createElement("div");
    frModal.id = "fr-preview-modal";
    frModal.setAttribute("role", "dialog");
    frModal.setAttribute("aria-modal", "true");
    frModal.innerHTML = `
      <div class="modal-card fr-card">
        <div class="modal-head"><div class="modal-title"></div></div>
        <div class="modal-body">
          <div class="fr-summary"></div>
          <div class="fr-list"></div>
          <div class="fr-hints"></div>
        </div>
        <div class="modal-actions">
          <button id="fr-apply-btn" class="office-primary-btn" type="button"></button>
          <button id="fr-edit-btn" class="office-secondary-btn" type="button">修改条件</button>
          <button id="fr-cancel-btn" class="office-secondary-btn" type="button">取消</button>
        </div>
      </div>`;
    frModal.querySelector(".modal-title").textContent = `查找并替换 — 可替换 ${preview.total} 处（涉及 ${preview.pagesWithMatches} 页）`;
    frModal.querySelector(".fr-summary").textContent = `查找「${query}」→ 替换为「${replacement || ""}」${matchCase ? "（区分大小写）" : "（不区分大小写）"}`;
    frModal.querySelector("#fr-apply-btn").textContent = `全部替换 ${preview.total} 处`;
    const hintsBox = frModal.querySelector(".fr-hints");
    if (preview.items.length > 150 || preview.total > preview.items.length) {
      const m = document.createElement("div"); m.className = "fr-more";
      m.textContent = `列表仅显示前 150 条，确认替换将覆盖全部 ${preview.total} 处可替换匹配`;
      hintsBox.appendChild(m);
    }
    if (skipped > 0) {
      const sk = document.createElement("div"); sk.className = "fr-skipped";
      sk.textContent = `另有 ${skipped} 处匹配因原字体缺少替换所需字形而无法编码，已自动排除（不会写成问号乱码）。`;
      hintsBox.appendChild(sk);
    }
    const hint = document.createElement("div"); hint.className = "modal-hint";
    hint.textContent = "支持同一行内跨相邻文本段匹配（不跨行）；替换按原字体编码写入，执行后一次 Ctrl+Z 可全部撤销。";
    hintsBox.appendChild(hint);
    const listBox = frModal.querySelector(".fr-list");
    for (const it of preview.items.slice(0, 150)) {
      const row = document.createElement("div");
      row.className = "fr-row";
      const pg = document.createElement("span"); pg.className = "fr-pg"; pg.textContent = `第 ${it.page} 页`;
      const oldS = document.createElement("span"); oldS.className = "fr-old";
      appendHighlighted(oldS, it.oldText, it.oldMatch || query);
      const arrow = document.createElement("span"); arrow.className = "fr-arrow"; arrow.textContent = "→";
      const newS = document.createElement("span"); newS.className = "fr-new";
      appendHighlighted(newS, it.newText, replacement);
      row.append(pg, oldS, arrow, newS);
      listBox.appendChild(row);
    }
    document.body.appendChild(frModal);
    document.getElementById("fr-cancel-btn").onclick = () => closeFrModal();
    document.getElementById("fr-edit-btn").onclick = () => { closeFrModal(); openFrInputModal(); };
    frModal.addEventListener("mousedown", (e) => { if (e.target === frModal) closeFrModal(); });
    frEscHandler = (e) => { if (e.key === "Escape") { e.stopPropagation(); e.preventDefault(); closeFrModal(); } };
    window.addEventListener("keydown", frEscHandler, true);

    document.getElementById("fr-apply-btn").onclick = async () => {
      const applyB = document.getElementById("fr-apply-btn");
      if (!stillOnDoc(docId0, epoch0)) {
        closeFrModal();
        setStatus("文档标签已切换，已取消本次替换（未修改当前文档）");
        return;
      }
      if (applyB) { applyB.disabled = true; applyB.textContent = "正在替换…"; }
      const editB = document.getElementById("fr-edit-btn"), cancelB = document.getElementById("fr-cancel-btn");
      if (cancelB) cancelB.disabled = true;
      if (editB) editB.disabled = true;
      try {
        const res = await invoke("pdf_find_replace_apply", { docId: docId0, query, replacement, matchCase });
        closeFrModal();
        const skipNote = (res.skippedUnencodable > 0) ? `，另有 ${res.skippedUnencodable} 处因原字体缺字形跳过` : "";
        if (stillOnDoc(docId0, epoch0)) {
          if (res.replaced > 0) {
            await refreshBytes(res.base64);
            if (S.docId === docId0) {
              markDirty(true);
              setStatus(`已替换 ${res.replaced} 处文字${skipNote}（一次 Ctrl+Z 可全部撤销）`);
            }
          } else {
            setStatus(skipNote ? `未执行替换${skipNote}` : "未执行替换（文档内容已变化，原匹配不再存在）");
          }
        } else {
          UI.docTabs?.noteBackgroundUpdate?.(docId0, res.base64, res.replaced > 0);
          setStatus(`已在原标签完成 ${res.replaced} 处替换${skipNote}（当前标签未受影响）`);
        }
      } catch (e) {
        closeFrModal();
        setStatus("替换失败: " + e);
      }
    };
  }

  async function openFrInputModal() {
    const v = await openModal({
      title: "查找并替换文字",
      fields: [
        { key: "query", label: "查找内容", type: "text", span: 2, value: lastFr.query || S.searchQuery || "", placeholder: "输入要查找的文字（非正则，支持纯空格与同行跨段短语）", required: true },
        { key: "replacement", label: "替换为（留空表示删除匹配文字）", type: "text", span: 2, value: lastFr.replacement || "", required: false },
        { key: "matchCase", label: "区分大小写", type: "checkbox", value: lastFr.matchCase },
      ],
      validate: (vals) => (vals.query && vals.query.length > 0 ? null : "查找内容不能为空"),
      okText: "查找预览",
    });
    if (!v || !v.query || !v.query.length) return;
    lastFr.query = v.query;
    lastFr.replacement = v.replacement || "";
    lastFr.matchCase = !!v.matchCase;
    const docId0 = S.docId, epoch0 = S._docViewEpoch;
    try {
      const preview = await invoke("pdf_find_replace_preview", { docId: docId0, query: lastFr.query, replacement: lastFr.replacement, matchCase: lastFr.matchCase });
      if (!stillOnDoc(docId0, epoch0)) { setStatus("文档标签已切换，已放弃过期的查找预览"); return; }
      if (preview.total === 0) {
        const skipMsg = (preview.skippedUnencodable || 0) > 0
          ? `找到 ${preview.skippedUnencodable} 处匹配，但原字体均不含替换文字的字形（无法写入以避免乱码）`
          : `未找到匹配文字「${lastFr.query}」`;
        setStatus(skipMsg);
        return;
      }
      showFrPreview(preview, lastFr.query, lastFr.replacement, lastFr.matchCase, docId0, epoch0);
    } catch (e) { setStatus("查找预览失败: " + e); }
  }

  bind("btn-find-replace", () => openFrInputModal());
}
