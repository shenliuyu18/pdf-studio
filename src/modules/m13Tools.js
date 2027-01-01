// M13 productivity alignment: auto form detection wizard, HTML/RTF/EPUB/SVG export, clipboard-image PDF, hot-folder batch.

import "../styles/m13Tools.css";

export function initM13Tools(ctx) {
  const { S, UI, invoke, setStatus, openModal, refreshBytes, markDirty, openDialog, saveDialog, openResultAsNewDoc } = ctx;
  const needDoc = () => { if (!S.docId) { setStatus("请先打开 PDF"); return false; } return true; };
  const stillOnDoc = (docId0, epoch0) => S.docId === docId0 && S._docViewEpoch === epoch0;

  // ---- 1. Auto form detection ----
  let fdModal = null;
  let fdEsc = null;

  function closeFdModal() {
    if (fdModal) { fdModal.remove(); fdModal = null; }
    if (fdEsc) { window.removeEventListener("keydown", fdEsc, true); fdEsc = null; }
  }
  window.addEventListener("pdfstudio:doc-context-change", closeFdModal);

  async function runFormAutoDetect() {
    if (!needDoc()) return;
    const docId0 = S.docId, epoch0 = S._docViewEpoch;
    setStatus("正在识别页面下划线填空位与标签…");
    let cands = [];
    try { cands = await invoke("pdf_detect_form_fields", { docId: docId0 }); }
    catch (e) { setStatus("表单识别失败: " + e); return; }
    if (!stillOnDoc(docId0, epoch0)) { setStatus("文档标签已切换，已放弃表单识别结果"); return; }
    if (!Array.isArray(cands) || !cands.length) {
      setStatus("未检测到可识别的下划线填空位（需为 PDF 可选文本中的下划线，或已存在对应表单域）");
      return;
    }
    closeFdModal();
    fdModal = document.createElement("div");
    fdModal.id = "fd-detect-modal";
    fdModal.setAttribute("role", "dialog");
    fdModal.setAttribute("aria-modal", "true");
    fdModal.innerHTML = `
      <div class="modal-card fd-card">
        <div class="modal-head"><div class="modal-title"></div></div>
        <div class="modal-body">
          <div class="fd-bar">
            <button type="button" id="fd-check-all" class="fd-mini-btn">全选</button>
            <button type="button" id="fd-uncheck-all" class="fd-mini-btn">全不选</button>
            <span class="fd-hint-text">勾选要生成的文本表单域（标签将作为域提示文字）</span>
          </div>
          <div class="fd-list"></div>
          <div class="fd-err" style="display:none"></div>
        </div>
        <div class="modal-actions">
          <button id="fd-apply-btn" class="office-primary-btn" type="button">生成所选表单域</button>
          <button id="fd-cancel-btn" class="office-secondary-btn" type="button">取消</button>
        </div>
      </div>`;
    document.body.appendChild(fdModal);
    fdModal.querySelector(".modal-title").textContent = `自动识别表单域 — 发现 ${cands.length} 个候选填空位`;
    const listEl = fdModal.querySelector(".fd-list");
    const errEl = fdModal.querySelector(".fd-err");

    cands.forEach((c, i) => {
      const row = document.createElement("label");
      row.className = "fd-row";
      const cb = document.createElement("input");
      cb.type = "checkbox"; cb.checked = true; cb.className = "fd-cb"; cb.dataset.idx = String(i);
      const label = document.createElement("span"); label.className = "fd-label"; label.textContent = c.label || `字段${i + 1}`;
      const meta = document.createElement("span"); meta.className = "fd-meta";
      meta.textContent = `第 ${c.page} 页 · 位置 (${Math.round(c.rect[0])}, ${Math.round(c.rect[1])}) · 宽 ${Math.round(c.rect[2])}pt`;
      row.append(cb, label, meta);
      listEl.appendChild(row);
    });

    fdModal.querySelector("#fd-check-all").onclick = () => { fdModal.querySelectorAll(".fd-cb").forEach((cb) => { cb.checked = true; }); errEl.style.display = "none"; };
    fdModal.querySelector("#fd-uncheck-all").onclick = () => { fdModal.querySelectorAll(".fd-cb").forEach((cb) => { cb.checked = false; }); };
    fdModal.querySelector("#fd-cancel-btn").onclick = closeFdModal;
    fdModal.addEventListener("mousedown", (e) => { if (e.target === fdModal) closeFdModal(); });
    fdEsc = (e) => {
      if (e.key !== "Escape" || !document.getElementById("confirm-modal").classList.contains("hidden")) return;
      e.stopPropagation(); e.preventDefault(); closeFdModal();
    };
    window.addEventListener("keydown", fdEsc, true);

    fdModal.querySelector("#fd-apply-btn").onclick = async () => {
      const chosen = cands.filter((_, i) => fdModal.querySelector(`.fd-cb[data-idx="${i}"]`)?.checked).map((c) => ({ page: c.page, rect: c.rect, label: c.label }));
      if (!chosen.length) { errEl.textContent = "请至少勾选一个候选表单域"; errEl.style.display = ""; return; }
      const applyB = fdModal.querySelector("#fd-apply-btn");
      if (applyB) { applyB.disabled = true; applyB.textContent = "正在生成…"; }
      try {
        const res = await invoke("pdf_create_detected_form_fields", { docId: docId0, items: chosen });
        closeFdModal();
        if (stillOnDoc(docId0, epoch0)) {
          await refreshBytes(res.base64);
          if (S.docId === docId0) {
            markDirty(true);
            try { if (UI.formFillControl && UI.formFillControl.refreshFields) UI.formFillControl.refreshFields(); } catch {}
            setStatus(`已生成 ${res.count} 个可填写的文本表单域（一次 Ctrl+Z 可全部撤销）`);
          }
        } else {
          UI.docTabs?.noteBackgroundUpdate?.(docId0, res.base64, true);
          setStatus(`已在原标签生成 ${res.count} 个表单域（当前标签未受影响）`);
        }
      } catch (e) {
        if (applyB) { applyB.disabled = false; applyB.textContent = "生成所选表单域"; }
        errEl.textContent = "生成失败: " + String(e);
        errEl.style.display = "";
      }
    };
  }

  document.getElementById("btn-form-auto-detect")?.addEventListener("click", () => { runFormAutoDetect(); });

  // ---- 2. Export HTML / RTF / EPUB / SVG ----
  const FMT_META = {
    html: { ext: "html", label: "HTML 网页" },
    rtf: { ext: "rtf", label: "RTF 富文本" },
    epub: { ext: "epub", label: "EPUB 3 电子书" },
    svg: { ext: "svg", label: "SVG 矢量图（单页）" },
  };

  async function exportExtraDirect(format, savePath, page) {
    if (!S.docId) { setStatus("请先打开 PDF"); return 0; }
    const docId0 = S.docId;
    if (!FMT_META[format]) { setStatus("不支持的导出格式"); return 0; }
    try {
      const n = await invoke("pdf_export_extra_format", { docId: docId0, format, savePath, page: page || S.currentPage || 1 });
      const m = FMT_META[format];
      setStatus(`已导出 ${m.label} → ${String(savePath).split(/[\\/]/).pop()}（${n} 字节）`);
      return n;
    } catch (e) { setStatus("导出失败: " + e); return 0; }
  }

  async function runExtraExportFlow(presetFormatArg) {
    const presetFormat = typeof presetFormatArg === "string" ? presetFormatArg : "";
    if (!needDoc()) return;
    const v = await openModal({
      title: "导出为其他格式（HTML / RTF / EPUB / SVG）",
      fields: [
        {
          key: "format", label: "目标格式", type: "select", value: FMT_META[presetFormat] ? presetFormat : "html", span: 2,
          options: [
            { value: "html", label: "HTML 网页 (.html) — 流式段落与标题结构" },
            { value: "rtf", label: "RTF 富文本 (.rtf) — Word 可直接打开编辑" },
            { value: "epub", label: "EPUB 3 电子书 (.epub) — 标准电子书阅读器格式" },
            { value: "svg", label: "SVG 矢量图 (.svg) — 按原文字位置排版单页" },
          ],
        },
        { key: "svgPage", label: "SVG 导出页码", type: "number", value: S.currentPage || 1, min: 1, max: S.numPages || 1, span: 2, visibleIf: (vals) => vals.format === "svg" },
      ],
      validate: (vals) => (vals.format === "svg" && (!Number.isFinite(vals.svgPage) || vals.svgPage < 1 || vals.svgPage > S.numPages) ? `SVG 页码须在 1-${S.numPages} 之间` : null),
      okText: "选择保存位置",
    });
    if (!v) return;
    const meta = FMT_META[v.format] || FMT_META.html;
    const stem = (S.filePath || S._ofdSourcePath || "document.pdf").split(/[\\/]/).pop().replace(/\.(pdf|ofd)$/i, "");
    const savePath = await saveDialog({ defaultPath: `${stem}.${meta.ext}`, filters: [{ name: meta.label, extensions: [meta.ext] }] });
    if (!savePath) { setStatus("已取消导出"); return; }
    await exportExtraDirect(v.format, savePath, v.svgPage || S.currentPage || 1);
  }

  document.getElementById("btn-export-extra")?.addEventListener("click", () => { runExtraExportFlow(); });
  UI.runExtraExportPreset = (fmt) => runExtraExportFlow(fmt);

  // ---- 3. Clipboard image -> new PDF document ----
  async function blobToBase64(blob) {
    return new Promise((resolve, reject) => {
      const fr = new FileReader();
      fr.onload = () => resolve(String(fr.result || ""));
      fr.onerror = () => reject(new Error("读取剪贴板图片失败"));
      fr.readAsDataURL(blob);
    });
  }

  async function importImageBlobAsPdf(blob) {
    const mime = (blob.type || "image/png").toLowerCase();
    if (!mime.startsWith("image/")) { setStatus("剪贴板内容不是图片"); return false; }
    const b64 = await blobToBase64(blob);
    const ext = mime.includes("jpeg") || mime.includes("jpg") ? "jpg" : "png";
    try {
      const res = await invoke("pdf_create_doc_from_image", { imageBase64: b64, filename: `clipboard-image.${ext}` });
      if (res && res.doc_id && openResultAsNewDoc) {
        await openResultAsNewDoc(res, "剪贴板图片.pdf");
        return true;
      }
      setStatus("生成 PDF 失败（后端未返回新文档）");
      return false;
    } catch (e) { setStatus("剪贴板生成 PDF 失败: " + e); return false; }
  }

  async function runClipboardToPdf() {
    if (navigator.clipboard && typeof navigator.clipboard.read === "function") {
      try {
        const items = await navigator.clipboard.read();
        for (const item of items) {
          const t = item.types.find((x) => x === "image/png" || x === "image/jpeg" || x.startsWith("image/"));
          if (t) {
            const blob = await item.getType(t);
            await importImageBlobAsPdf(blob);
            return true;
          }
        }
      } catch { /* fall back to Ctrl+V paste prompt */ }
    }
    // Fallback: prompt user to press Ctrl+V (paste event is always allowed by browser gesture model)
    setStatus("请按 Ctrl+V 粘贴剪贴板图片（将自动新建 PDF），按 Esc 取消");
    return new Promise((resolve) => {
      let done = false;
      const finish = (val) => {
        if (done) return; done = true;
        window.removeEventListener("paste", onPaste, true);
        window.removeEventListener("keydown", onKey, true);
        resolve(val);
      };
      const onPaste = async (e) => {
        const items = e.clipboardData?.items || [];
        for (const it of items) {
          if (it.type && it.type.startsWith("image/")) {
            e.preventDefault();
            const file = it.getAsFile();
            if (file) { finish(await importImageBlobAsPdf(file)); return; }
          }
        }
      };
      const onKey = (e) => { if (e.key === "Escape") { e.preventDefault(); finish(false); } };
      window.addEventListener("paste", onPaste, true);
      window.addEventListener("keydown", onKey, true);
      setTimeout(() => finish(false), 30000);
    });
  }

  document.getElementById("btn-clipboard-to-pdf")?.addEventListener("click", () => { runClipboardToPdf(); });

  // Direct Ctrl+V anywhere outside text inputs opens a new PDF from clipboard image
  window.addEventListener("paste", (e) => {
    const ae = document.activeElement;
    const tag = ae ? (ae.tagName || "") : "";
    if (/^(INPUT|TEXTAREA|SELECT)$/.test(tag) || (ae && ae.isContentEditable)) return;
    if (!document.getElementById("text-modal").classList.contains("hidden") || !document.getElementById("confirm-modal").classList.contains("hidden")) return;
    const items = e.clipboardData?.items || [];
    for (const it of items) {
      if (it.type && it.type.startsWith("image/")) {
        const file = it.getAsFile();
        if (file) { e.preventDefault(); importImageBlobAsPdf(file); return; }
      }
    }
  });

  // ---- 4. Hot-folder auto batch ----
  let hfModal = null;
  let hfEsc = null;
  let hfTimer = null;

  function closeHotModal() {
    if (hfTimer) { clearInterval(hfTimer); hfTimer = null; }
    if (hfModal) { hfModal.remove(); hfModal = null; }
    if (hfEsc) { window.removeEventListener("keydown", hfEsc, true); hfEsc = null; }
  }

  async function renderHotStatus() {
    if (!hfModal) return;
    try {
      const st = await invoke("hotfolder_status");
      if (!hfModal || !st) return;
      const badge = hfModal.querySelector(".hf-state");
      badge.textContent = st.running ? "正在监视" : "已停止";
      badge.classList.toggle("is-on", !!st.running);
      const meta = hfModal.querySelector(".hf-meta");
      meta.textContent = st.dir ? `目录：${st.dir} ｜ 已自动处理：${st.processed} 个 ｜ ${st.lastMessage || ""}` : (st.lastMessage || "未启动监视");
      const log = hfModal.querySelector(".hf-log");
      const rows = (st.recent || []).slice(0, 15);
      if (rows.length !== Number(log.dataset.n || -1) || log.dataset.state !== String(st.running)) {
        log.dataset.n = String(rows.length);
        log.dataset.state = String(st.running);
        log.textContent = "";
        if (!rows.length) {
          const d = document.createElement("div"); d.className = "hf-empty"; d.textContent = "暂无处理记录。启动后把 PDF 文件复制进监视目录即可自动处理（结果写入其 PDFStudio输出 子目录）";
          log.appendChild(d);
        } else {
          for (const r of rows) { const d = document.createElement("div"); d.className = "hf-log-row"; d.textContent = r; log.appendChild(d); }
        }
      }
      const startB = hfModal.querySelector("#hf-start-btn"), stopB = hfModal.querySelector("#hf-stop-btn");
      if (startB) startB.disabled = !!st.running;
      if (stopB) stopB.disabled = !st.running;
    } catch {}
  }

  async function openHotFolderModal() {
    closeHotModal();
    hfModal = document.createElement("div");
    hfModal.id = "hotfolder-modal";
    hfModal.setAttribute("role", "dialog");
    hfModal.setAttribute("aria-modal", "true");
    hfModal.innerHTML = `
      <div class="modal-card hf-card">
        <div class="modal-head"><div class="modal-title">热文件夹自动批处理</div></div>
        <div class="modal-body">
          <div class="hf-controls">
            <label class="hf-label">监视文件夹</label>
            <div class="hf-dir-row">
              <input type="text" id="hf-dir-input" class="hf-dir-input" readonly placeholder="点击「选择目录…」选择要监视的文件夹" />
              <button type="button" id="hf-pick-btn" class="office-secondary-btn">选择目录…</button>
            </div>
            <label class="hf-label">自动处理动作</label>
            <select id="hf-action-sel" class="hf-select">
              <option value="optimize">无损压缩优化（合并流并清理无用对象）</option>
              <option value="pdfa">PDF/A-2b 预处理（转 PDF/A 基础规则）</option>
              <option value="reverse">页序逆序整理</option>
            </select>
            <div class="hf-note">处理结果写入监视目录下的「PDFStudio输出」子目录（子目录不会被重复监视）；文件大小稳定后自动处理，避免读取未复制完的文件。</div>
            <div class="hf-status-row"><span class="hf-state">已停止</span><span class="hf-meta"></span></div>
            <div class="hf-log"></div>
          </div>
        </div>
        <div class="modal-actions hf-actions">
          <button id="hf-start-btn" class="office-primary-btn" type="button">启动自动监视</button>
          <button id="hf-stop-btn" class="office-secondary-btn" type="button">停止监视</button>
          <button id="hf-close-btn" class="office-secondary-btn" type="button">关闭面板</button>
        </div>
      </div>`;
    document.body.appendChild(hfModal);

    hfModal.querySelector("#hf-pick-btn").onclick = async () => {
      try {
        const dir = await openDialog({ multiple: false, directory: true });
        const d = Array.isArray(dir) ? dir[0] : dir;
        if (d && hfModal) hfModal.querySelector("#hf-dir-input").value = d;
      } catch (e) { setStatus("选择目录失败: " + e); }
    };
    hfModal.querySelector("#hf-start-btn").onclick = async () => {
      const dir = hfModal.querySelector("#hf-dir-input").value.trim();
      const action = hfModal.querySelector("#hf-action-sel").value;
      if (!dir) { setStatus("请先选择要监视的文件夹"); return; }
      try {
        await invoke("hotfolder_start", { dir, action, intervalMs: 1200 });
        setStatus("已启动热文件夹自动批处理");
        await renderHotStatus();
      } catch (e) { setStatus("启动热文件夹失败: " + e); }
    };
    hfModal.querySelector("#hf-stop-btn").onclick = async () => {
      try { await invoke("hotfolder_stop"); setStatus("已停止热文件夹监视"); await renderHotStatus(); }
      catch (e) { setStatus("停止热文件夹失败: " + e); }
    };
    // Close panel keeps watcher running in background (status available when reopened); closing panel is non-destructive
    hfModal.querySelector("#hf-close-btn").onclick = closeHotModal;
    hfModal.querySelector(".modal-head").style.cursor = "default";
    hfEsc = (e) => { if (e.key === "Escape") { e.stopPropagation(); e.preventDefault(); closeHotModal(); } };
    window.addEventListener("keydown", hfEsc, true);
    await renderHotStatus();
    hfTimer = setInterval(renderHotStatus, 1500);
  }

  document.getElementById("btn-hotfolder")?.addEventListener("click", () => { openHotFolderModal(); });

  return {
    exportExtra: exportExtraDirect,
    importImageBase64: async (b64, name) => {
      try {
        const res = await invoke("pdf_create_doc_from_image", { imageBase64: b64, filename: name || "clipboard.png" });
        if (res && res.doc_id && openResultAsNewDoc) { await openResultAsNewDoc(res, "剪贴板图片.pdf"); return res.doc_id; }
      } catch (e) { setStatus("剪贴板生成 PDF 失败: " + e); }
      return null;
    },
    openHotFolder: openHotFolderModal,
    stopHotFolder: async () => { try { return await invoke("hotfolder_stop"); } catch { return null; } },
  };
}
