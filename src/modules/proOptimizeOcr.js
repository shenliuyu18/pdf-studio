import "../styles/proOptimize.css";

// M8: Whole-document offline OCR background job with progress/cancel, advanced image optimization
// with before/after size comparison, and interactive Preflight report panel.

export function initProOptimizeOcr(ctx) {
  const { S, UI, invoke, setStatus, openModal, openConfirmModal, saveDialog, refreshBytes, markDirty } = ctx;
  const $ = (id) => document.getElementById(id);

  // ------------------------------------------------------------ Whole document OCR job
  let pollTimer = null;
  let activeJobId = null;
  let progressModal = null;

  function stopPolling() {
    if (pollTimer) { clearInterval(pollTimer); pollTimer = null; }
  }

  function closeProgressModal() {
    stopPolling();
    progressModal?.classList.add("hidden");
  }

  function ensureProgressModal() {
    if (progressModal) return progressModal;
    const m = document.createElement("div");
    m.id = "ocr-job-modal";
    m.className = "ocrm-modal hidden";
    m.innerHTML = `
      <div class="ocrm-card" role="dialog" aria-label="全文 OCR 进度">
        <div class="ocrm-head"><span class="ocrm-title" id="ocrm-title">离线全文 OCR 识别中…</span></div>
        <div class="ocrm-body">
          <div id="ocrm-status-text">正在准备识别引擎…</div>
          <div class="ocrm-track"><div class="ocrm-fill" id="ocrm-fill"></div></div>
          <div style="font-size:11.5px;color:#666;">内置自包含 Tesseract 引擎 · 识别结果写入隐形可搜索文本层，不修改原始页面像素。</div>
          <div id="ocrm-error" style="color:#d92d20;margin-top:6px;display:none;"></div>
        </div>
        <div class="ocrm-actions">
          <button type="button" id="ocr-cancel-btn" class="danger">取消识别</button>
          <button type="button" id="ocr-close-btn" class="primary" style="display:none;">完成</button>
        </div>
      </div>`;
    document.body.appendChild(m);
    progressModal = m;
    $("ocr-close-btn").onclick = closeProgressModal;
    $("ocr-cancel-btn").onclick = async () => {
      if (!activeJobId) return;
      $("ocrm-status-text").textContent = "正在取消并终止 OCR 子进程…";
      try { await invoke("ocr_cancel_job", { jobId: activeJobId }); } catch {}
      stopPolling();
      S._ocrJobRunning = false;
      activeJobId = null;
      $("ocrm-title").textContent = "OCR 已取消";
      $("ocrm-status-text").textContent = "任务已取消，后台子进程正在退出并清理临时文件；未向 PDF 写入任何结果。";
      $("ocr-close-btn").style.display = "";
      $("ocr-cancel-btn").style.display = "none";
      setStatus("全文 OCR 已取消");
    };
    return m;
  }

  async function startBatchOcr() {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    const r = await openModal({
      title: "离线全文 OCR（内置自包含引擎）",
      fields: [
        { key: "lang", label: "识别语言包", type: "select", value: "chi_sim+eng", span: 2, options: [
          { value: "chi_sim+eng", label: "简体中文 + 英文（推荐，内置 tessdata_fast）" },
          { value: "chi_sim", label: "仅简体中文" },
          { value: "eng", label: "仅英文与数字" },
        ] },
        { key: "dpi", label: "页面栅格化精度", type: "select", value: "220", span: 1, options: [
          { value: "150", label: "150 DPI（快速）" },
          { value: "220", label: "220 DPI（均衡推荐）" },
          { value: "300", label: "300 DPI（小字高精度）" },
        ] },
        { key: "scope", label: "识别范围", type: "select", value: "all", span: 1, options: [
          { value: "all", label: `全部页面（共 ${S.numPages} 页）` },
          { value: "current", label: `仅当前第 ${S.currentPage} 页` },
        ] },
        { key: "skipText", label: "跳过已有可提取文字的页面（避免重复叠加文本层）", type: "checkbox", value: false, span: 2 },
      ],
    });
    if (!r || r.__extra) return;
    const pages = r.scope === "current" ? [S.currentPage || 1] : null;
    try {
      const jobId = await invoke("ocr_start_job", {
        docId: S.docId, lang: String(r.lang || "chi_sim+eng"), dpi: Number(r.dpi || 220),
        pages, skipText: !!r.skipText,
      });
      activeJobId = jobId;
      S._ocrJobRunning = true;
      ensureProgressModal().classList.remove("hidden");
      $("ocrm-status-text").textContent = "后台 OCR 任务已启动…";
      $("ocrm-error").style.display = "none";
      $("ocrm-fill").style.width = "0%";
      $("ocr-cancel-btn").style.display = "";
      $("ocr-close-btn").style.display = "none";
      $("ocrm-title").textContent = "离线全文 OCR 识别中…";
      setStatus("全文 OCR 已在后台启动");

      stopPolling();
      pollTimer = setInterval(async () => {
        if (!activeJobId) { stopPolling(); return; }
        try {
          const st = await invoke("ocr_job_status", { jobId: activeJobId });
          if (!progressModal || progressModal.classList.contains("hidden")) { stopPolling(); return; }
          if (st.state === "running") {
            const pct = st.totalPages > 0 ? Math.round((st.currentPage / st.totalPages) * 100) : 0;
            $("ocrm-fill").style.width = `${pct}%`;
            $("ocrm-status-text").textContent = `正在识别第 ${Math.min(st.totalPages, st.currentPage + 1)} / ${st.totalPages} 页（已完成 ${st.currentPage} 页）`;
          } else if (st.state === "done") {
            stopPolling();
            $("ocrm-status-text").textContent = "识别完成，正在写入 PDF 隐形文本层…";
            $("ocrm-fill").style.width = "100%";
            try {
              const b64 = await invoke("ocr_job_apply", { jobId: activeJobId, docId: S.docId });
              S._ocrJobRunning = false;
              activeJobId = null;
              await refreshBytes(b64);
              markDirty(true);
              $("ocrm-title").textContent = "OCR 完成";
              $("ocrm-status-text").textContent = `已成功写入 ${st.totalPages} 页的隐形中文可搜索文本层，原始页面图像保持不变。`;
              $("ocr-close-btn").style.display = "";
              $("ocr-cancel-btn").style.display = "none";
              setStatus("全文 OCR 完成：文本层已写入（可撤销，可直接搜索/复制）");
            } catch (e) {
              $("ocrm-error").style.display = "";
              $("ocrm-error").textContent = "应用 OCR 结果失败：" + e;
              $("ocr-close-btn").style.display = "";
              $("ocr-cancel-btn").style.display = "none";
              S._ocrJobRunning = false;
              activeJobId = null;
            }
          } else if (st.state === "cancelled") {
            stopPolling();
            S._ocrJobRunning = false;
            activeJobId = null;
            $("ocrm-title").textContent = "OCR 已取消";
            $("ocrm-status-text").textContent = "任务已取消，临时图像与未完成结果已清理。";
            $("ocr-close-btn").style.display = "";
            $("ocr-cancel-btn").style.display = "none";
            setStatus("全文 OCR 已取消");
          } else if (st.state === "error") {
            stopPolling();
            S._ocrJobRunning = false;
            activeJobId = null;
            $("ocrm-title").textContent = "OCR 出错";
            $("ocrm-error").style.display = "";
            $("ocrm-error").textContent = st.error || "识别过程出错";
            $("ocr-close-btn").style.display = "";
            $("ocr-cancel-btn").style.display = "none";
            setStatus("OCR 失败：" + (st.error || ""));
          }
        } catch (e) {
          // Job entry may already have been cleaned after apply.
          if (!activeJobId) stopPolling();
        }
      }, 500);
    } catch (e) {
      setStatus("启动全文 OCR 失败：" + e);
      S._ocrJobRunning = false;
    }
  }

  // ------------------------------------------------------------ Advanced image optimization
  async function openAdvancedOptimize() {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    const r = await openModal({
      title: "高级图像优化与压缩（真实重编码）",
      fields: [
        { key: "maxDim", label: "图像最大边像素上限（超出则等比降采样）", type: "select", value: "1600", span: 1, options: [
          { value: "1200", label: "1200 px（紧凑办公）" },
          { value: "1600", label: "1600 px（均衡推荐）" },
          { value: "2200", label: "2200 px（高清保留）" },
          { value: "0", label: "不缩小尺寸（仅按质量重编码）" },
        ] },
        { key: "quality", label: "JPEG 质量（30–95）", type: "range", value: 78, min: 30, max: 95, span: 1, showVal: (v) => `${v}%` },
        { key: "grayscale", label: "将彩色图像转为灰度（黑白打印/扫描归档适用）", type: "checkbox", value: false, span: 2 },
        { key: "cleanMeta", label: "同时清除元数据 Info 与 XMP（脱敏文档信息）", type: "checkbox", value: false, span: 1 },
        { key: "cleanJs", label: "同时移除 JavaScript 与附加动作", type: "checkbox", value: false, span: 1 },
      ],
    });
    if (!r || r.__extra) return;
    try {
      setStatus("正在执行高级图像优化…");
      const res = await invoke("optimize_advanced", {
        docId: S.docId,
        opts: {
          maxDimPx: Number(r.maxDim || 0), jpegQuality: Number(r.quality || 78),
          grayscale: !!r.grayscale, cleanMetadata: !!r.cleanMeta, cleanJavascript: !!r.cleanJs,
          compressStreams: true,
        },
      });
      await refreshBytes(res.base64);
      markDirty(true);
      const fmtMb = (n) => `${(n / 1048576).toFixed(2)} MB（${n.toLocaleString()} 字节）`;
      const lines = [
        `优化前大小：${fmtMb(res.originalBytes)}`,
        `优化后大小：${fmtMb(res.optimizedBytes)}`,
        `体积变化：${res.savedBytes >= 0 ? "减小" : "增大"} ${fmtMb(Math.abs(res.savedBytes))}（${Number(res.savedPercent).toFixed(2)}%）`,
        "",
        `共检查 ${res.totalImages} 个图像对象：成功重编码 ${res.processedImages} 个（其中降采样 ${res.downsampledImages} 个）。`,
        "已重编码图像全部转为标准 JPEG（/DCTDecode）嵌入 PDF 内容，兼容 PDFium 与其他阅读器。",
      ];
      void openModal({ title: "高级优化前后大小对比报告", value: lines.join("\n") });
      setStatus(`高级优化完成：大小变化 ${Number(res.savedPercent).toFixed(2)}%，重编码 ${res.processedImages} 个图像`);
    } catch (e) {
      setStatus("高级优化失败：" + e);
    }
  }

  // ------------------------------------------------------------ Preflight panel
  let pfModal = null;
  let pfLastReport = null;

  function ensurePfModal() {
    if (pfModal) return pfModal;
    const m = document.createElement("div");
    m.id = "preflight-modal";
    m.className = "ocrm-modal hidden";
    m.innerHTML = `
      <div class="ocrm-card pf-wide" role="dialog" aria-label="印前预检报告">
        <div class="ocrm-head">
          <span class="ocrm-title">印前预检（Preflight）与规则自检</span>
          <button type="button" class="ocrm-close-x" id="pf-close-x" title="关闭">×</button>
        </div>
        <div class="pf-note">基于 PDF 结构规则的自动检查与一键修复（可修复 XMP/sRGB ICC/PDF-A 标识/JavaScript）。规则自检不构成商业 ISO 认证。</div>
        <div class="pf-summary-bar" id="pf-summary"></div>
        <div class="pf-items" id="pf-items"></div>
        <div class="ocrm-actions" style="margin-top:12px;">
          <button type="button" id="pf-fix-btn" class="primary">一键修复可修项（PDF/A 规则+清 JS）</button>
          <button type="button" id="pf-export-btn">导出预检报告 PDF</button>
          <button type="button" id="pf-close-btn">关闭</button>
        </div>
      </div>`;
    document.body.appendChild(m);
    pfModal = m;
    $("pf-close-x").onclick = closePf;
    $("pf-close-btn").onclick = closePf;
    $("pf-fix-btn").onclick = applyPreflightFixes;
    $("pf-export-btn").onclick = exportPreflightPdf;
    return m;
  }

  function closePf() {
    pfModal?.classList.add("hidden");
  }

  function renderPfReport(r) {
    pfLastReport = r;
    const sum = $("pf-summary");
    sum.innerHTML = "";
    const mk = (cls, text) => { const s = document.createElement("span"); s.className = cls; s.textContent = text; sum.appendChild(s); };
    mk("ok", `通过 ${r.passCount}`);
    mk("warn", `警告 ${r.warningCount}`);
    mk("err", `问题 ${r.errorCount}`);
    const extra = document.createElement("span");
    extra.textContent = `PDF ${r.pdfVersion} · ${r.pageCount} 页`;
    sum.appendChild(extra);

    const box = $("pf-items");
    box.innerHTML = "";
    for (const it of r.items) {
      const card = document.createElement("div");
      card.className = `pf-item ${it.severity}`;
      card.dataset.pfId = it.id;
      const top = document.createElement("div");
      top.className = "pf-item-top";
      const t = document.createElement("span");
      t.textContent = `${it.title}（${it.category}）`;
      const badge = document.createElement("span");
      badge.className = "pf-badge";
      badge.textContent = it.severity === "pass" ? "通过" : it.severity === "warning" ? "警告" : "问题";
      top.appendChild(t); top.appendChild(badge);
      const d = document.createElement("div");
      d.className = "pf-detail";
      d.textContent = it.detail + (it.fixable ? "（可一键修复）" : "");
      card.appendChild(top); card.appendChild(d);
      box.appendChild(card);
    }
  }

  async function refreshPf() {
    try {
      const r = await invoke("pdf_preflight", { docId: S.docId });
      renderPfReport(r);
      return r;
    } catch (e) {
      setStatus("印前预检失败：" + e);
      return null;
    }
  }

  async function openPreflightPanel() {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    ensurePfModal().classList.remove("hidden");
    const r = await refreshPf();
    if (r) setStatus(`印前预检完成：通过 ${r.passCount} · 警告 ${r.warningCount} · 问题 ${r.errorCount}`);
  }

  async function applyPreflightFixes() {
    if (!S.docId) return;
    try {
      const res = await invoke("pdf_preflight_fix", { docId: S.docId, fixes: ["pdfa", "js", "remove_js", "compress"] });
      await refreshBytes(res.base64);
      markDirty(true);
      await refreshPf();
      setStatus("预检修复已应用：" + (res.applied || []).join("；"));
    } catch (e) {
      setStatus("预检一键修复失败：" + e);
    }
  }

  async function exportPreflightPdf() {
    if (!S.docId) return;
    const path = await saveDialog({ defaultPath: "印前预检报告.pdf", filters: [{ name: "PDF 文件", extensions: ["pdf"] }] });
    if (!path) return;
    try {
      const n = await invoke("pdf_preflight_export_pdf", { docId: S.docId, savePath: path });
      setStatus(`预检报告 PDF 已导出（${n} 字节）：${path}`);
    } catch (e) {
      setStatus("导出预检报告失败：" + e);
    }
  }

  const bind = (id, fn) => { const b = $(id); if (b) b.onclick = fn; };
  bind("btn-ocr-batch", startBatchOcr);
  bind("btn-adv-optimize", openAdvancedOptimize);
  bind("btn-preflight", openPreflightPanel);

  UI._closeProOcrPanelsForTest = () => { closeProgressModal(); closePf(); };
}
