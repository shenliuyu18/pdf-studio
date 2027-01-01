import "../styles/convertStudio.css";

// M9: Offline format conversion studio (PDF -> DOCX/XLSX/PPTX, multi-format -> PDF, images -> PDF,
// PDF page images export, HTML/URL/TXT -> PDF, OFD <-> PDF and direct .ofd open).

export function initConvertStudio(ctx) {
  const { S, UI, invoke, setStatus, openModal, openConfirmModal, openDialog, saveDialog } = ctx;
  const $ = (id) => document.getElementById(id);

  async function exportPdfToOffice(kind, label, ext, presetMode) {
    if (!S.docId) { setStatus("请先打开 PDF 文档"); return; }
    let mode = presetMode || "layout";
    if (kind === "docx" && (typeof presetMode !== "string" || !presetMode)) {
      mode = "layout";
      const r = await openModal({
        title: "PDF 导出为 Word（.docx）",
        fields: [
          { key: "mode", label: "转换模式", type: "select", value: "layout", span: 2, options: [
            { value: "layout", label: "版式优先（按 PDF 分页与换行保留页面版式、内嵌原图）" },
            { value: "flow", label: "流式重排（合并段落连续排版，适合编辑文字内容）" },
          ] },
        ],
      });
      if (!r || r.__extra) return;
      mode = String(r.mode || "layout");
    }
    const savePath = await saveDialog({ defaultPath: `导出文档.${ext}`, filters: [{ name: `${label} 文档`, extensions: [ext] }] });
    if (!savePath) return;
    try {
      setStatus(`正在将 PDF 转换为 ${label}…`);
      const rep = await invoke("pdf_export_office", { docId: S.docId, kind, mode, savePath });
      setStatus(`已导出 ${label}：${rep.pageCount} 页内容 → ${rep.outputPath.split(/[\\/]/).pop()}`);
      void openModal({
        title: `${label} 导出完成`,
        value: `输出文件：${rep.outputPath}\n文件大小：${rep.sizeBytes.toLocaleString()} 字节\n生成页数/规模：${rep.pageCount}\n转换方式：${rep.method === "pure-rust-openxml" ? "纯 Rust 本地 OpenXML 写入（无需安装 Office、可离线跨平台运行）" : rep.method}\n\n可直接使用 Microsoft Word / Excel / PowerPoint 或 WPS 打开继续编辑。`,
      });
    } catch (e) {
      setStatus(`${label} 导出失败：` + e);
    }
  }

  async function exportPageImages() {
    if (!S.docId) { setStatus("请先打开 PDF 文档"); return; }
    const r = await openModal({
      title: "导出 PDF 页面为高清图像",
      fields: [
        { key: "format", label: "图像格式", type: "select", value: "png", span: 1, options: [
          { value: "png", label: "PNG（无损清晰度）" }, { value: "jpg", label: "JPEG（体积小）" },
        ] },
        { key: "dpi", label: "渲染精度 DPI", type: "select", value: "200", span: 1, options: [
          { value: "150", label: "150 DPI" }, { value: "200", label: "200 DPI（推荐）" }, { value: "300", label: "300 DPI（印刷级）" },
        ] },
      ],
    });
    if (!r || r.__extra) return;
    const outDir = await openDialog({ directory: true, multiple: false });
    if (!outDir || typeof outDir !== "string") return;
    try {
      setStatus("正在渲染导出页面图像…");
      const n = await invoke("pdf_export_pages_images", { docId: S.docId, outDir, format: String(r.format || "png"), dpi: Number(r.dpi || 200) });
      setStatus(`已导出 ${n} 页 ${String(r.format).toUpperCase()} 高清图像到目录：${outDir}`);
    } catch (e) { setStatus("导出页面图像失败：" + e); }
  }

  async function imagesToPdf() {
    const paths = await openDialog({ multiple: true, filters: [{ name: "图片文件", extensions: ["png", "jpg", "jpeg", "bmp", "webp", "gif", "tif", "tiff"] }] });
    const list = Array.isArray(paths) ? paths.filter(Boolean) : (paths ? [paths] : []);
    if (!list.length) return;
    const r = await openModal({
      title: `将 ${list.length} 张图片合成为 PDF`,
      fields: [
        { key: "fitA4", label: "页面排版方式", type: "select", value: "a4", span: 2, options: [
          { value: "a4", label: "A4 页面等比居中适应（推荐打印/归档）" },
          { value: "native", label: "按每张图片原始尺寸建页" },
        ] },
      ],
    });
    if (!r || r.__extra) return;
    const savePath = await saveDialog({ defaultPath: "图片合集.pdf", filters: [{ name: "PDF 文件", extensions: ["pdf"] }] });
    if (!savePath) return;
    try {
      setStatus("正在合成图片 PDF…");
      const rep = await invoke("images_to_pdf_cmd", { paths: list, savePath, fitA4: r.fitA4 !== false && r.fitA4 !== "false" });
      setStatus(`已将 ${list.length} 张图片合成为 ${rep.pageCount} 页 PDF：${rep.outputPath}`);
    } catch (e) { setStatus("图片合成 PDF 失败：" + e); }
  }

  async function filesToPdfBatch() {
    const paths = await openDialog({
      multiple: true,
      filters: [{ name: "Office/文本/网页/图片", extensions: ["docx", "doc", "rtf", "xlsx", "xls", "csv", "pptx", "ppt", "txt", "html", "htm", "png", "jpg", "jpeg", "bmp", "webp"] }],
    });
    const list = Array.isArray(paths) ? paths.filter(Boolean) : (paths ? [paths] : []);
    if (!list.length) return;
    const opt = await openModal({
      title: `批量转换 ${list.length} 个文件为 PDF`,
      fields: [
        { key: "preferPure", label: "优先使用纯 Rust 离线解析器（不调用本机 Office，跨格式一致）", type: "checkbox", value: false },
      ],
    });
    if (!opt || opt.__extra) return;
    const outDir = await openDialog({ directory: true, multiple: false });
    if (!outDir || typeof outDir !== "string") return;
    try {
      setStatus(`正在批量转换 ${list.length} 个文件为 PDF…`);
      const rep = await invoke("convert_files_batch", { paths: list, outDir, preferPure: !!opt.preferPure });
      const lines = [
        `输出目录：${outDir}`,
        `成功：${rep.succeeded.length} 个    失败：${rep.failed.length} 个`,
        "",
      ];
      rep.succeeded.slice(0, 30).forEach((s) => lines.push(`✓ ${s.inputPath.split(/[\\/]/).pop()} → ${s.pageCount} 页（${s.method}）`));
      if (rep.failed.length) {
        lines.push("", "失败详情（其余文件已继续处理不受影响）：");
        rep.failed.slice(0, 20).forEach((f) => lines.push(`✗ ${f.inputPath}：${f.error}`));
      }
      void openModal({ title: "批量格式转换结果报告", value: lines.join("\n") });
      setStatus(`批量转 PDF 完成：成功 ${rep.succeeded.length} 个，失败 ${rep.failed.length} 个`);
    } catch (e) {
      setStatus("批量转 PDF 失败：" + e);
    }
  }

  async function htmlTxtToPdf(presetModeArg) {
    const presetMode = typeof presetModeArg === "string" ? presetModeArg : "";
    let r;
    if (presetMode === "url") {
      r = await openModal({
        title: "网页 URL 转 PDF",
        fields: [{ key: "url", label: "网页地址（http:// 或 https://）", type: "text", value: "", span: 2 }],
      });
    } else if (presetMode === "html" || presetMode === "txt") {
      r = { mode: presetMode, url: "" };
    } else {
      r = await openModal({
      title: "网页 / HTML / TXT 离线转 PDF",
      fields: [
        { key: "mode", label: "输入类型", type: "select", value: "url", span: 2, options: [
          { value: "url", label: "网页 URL（本机 Edge 无头打印，隔离配置目录）" },
          { value: "html", label: "本地 HTML 文件（Edge 优先，纯 Rust 回退）" },
          { value: "txt", label: "本地 TXT 文本文件（UTF-8/GBK/UTF-16 编码自动识别）" },
        ] },
        { key: "url", label: "网页地址（http:// 或 https://）", type: "text", value: "", span: 2, visibleIf: (v) => v.mode === "url" },
      ],
      });
    }
    if (!r || r.__extra) return;
    const mode = String(r.mode || "url");
    let input = String(r.url || "").trim();
    if (mode === "html" || mode === "txt") {
      const picked = await openDialog({
        multiple: false,
        filters: [{ name: mode === "html" ? "HTML 网页文件" : "TXT 文本文件", extensions: mode === "html" ? ["html", "htm"] : ["txt"] }],
      });
      if (!picked || typeof picked !== "string") return;
      input = picked;
    }
    if (!input) { setStatus("未提供有效的输入地址或文件"); return; }
    const savePath = await saveDialog({ defaultPath: "网页或文本.pdf", filters: [{ name: "PDF 文件", extensions: ["pdf"] }] });
    if (!savePath) return;
    try {
      setStatus("正在离线转换为 PDF…");
      const rep = await invoke("html_or_txt_to_pdf", { input, savePath, mode });
      setStatus(`转换完成（${rep.method}，${rep.pageCount} 页）：${rep.outputPath.split(/[\\/]/).pop()}`);
    } catch (e) { setStatus("网页/文本转 PDF 失败：" + e); }
  }

  async function ofdConvertDialog(presetDirArg) {
    const presetDir = typeof presetDirArg === "string" ? presetDirArg : "";
    const r = presetDir ? { dir: presetDir } : await openModal({
      title: "OFD 与 PDF 互转（GB/T 33190 纯离线）",
      fields: [
        { key: "dir", label: "转换方向", type: "select", value: "ofd_to_pdf", span: 2, options: [
          { value: "ofd_to_pdf", label: "OFD 文件 → PDF（转换后可在阅读器中查看）" },
          { value: "pdf_to_ofd", label: "当前打开的 PDF 文档 → OFD 文件" },
        ] },
      ],
    });
    if (!r || r.__extra || !r.dir) return;
    if (r.dir === "ofd_to_pdf") {
      const ofdPath = await openDialog({ multiple: false, filters: [{ name: "OFD 文档", extensions: ["ofd"] }] });
      if (!ofdPath || typeof ofdPath !== "string") return;
      const savePath = await saveDialog({ defaultPath: ofdPath.split(/[\\/]/).pop().replace(/\.ofd$/i, ".pdf"), filters: [{ name: "PDF 文件", extensions: ["pdf"] }] });
      if (!savePath) return;
      try {
        setStatus("正在离线解析 OFD 并转换为 PDF…");
        const rep = await invoke("ofd_convert_cmd", { direction: "ofd_to_pdf", inputPath: ofdPath, docId: null, savePath });
        setStatus(`OFD → PDF 完成（${rep.pageCount} 页）：${rep.outputPath}`);
      } catch (e) { setStatus("OFD 转 PDF 失败：" + e); }
    } else {
      if (!S.docId) { setStatus("请先打开 PDF 文档再转换为 OFD"); return; }
      const savePath = await saveDialog({ defaultPath: "导出文档.ofd", filters: [{ name: "OFD 文档", extensions: ["ofd"] }] });
      if (!savePath) return;
      try {
        setStatus("正在生成 GB/T 33190 OFD 文件…");
        const rep = await invoke("ofd_convert_cmd", { direction: "pdf_to_ofd", inputPath: null, docId: S.docId, savePath });
        setStatus(`PDF → OFD 完成（${rep.pageCount} 页）：${rep.outputPath}`);
      } catch (e) { setStatus("PDF 转 OFD 失败：" + e); }
    }
  }

  const bind = (id, fn) => { const b = $(id); if (b) b.onclick = fn; };
  bind("btn-pdf-to-docx", () => exportPdfToOffice("docx", "Word", "docx"));
  bind("btn-pdf-to-xlsx", () => exportPdfToOffice("xlsx", "Excel", "xlsx"));
  bind("btn-pdf-to-pptx", () => exportPdfToOffice("pptx", "PowerPoint", "pptx"));
  bind("btn-export-page-images", exportPageImages);
  bind("btn-images-to-pdf", imagesToPdf);
  bind("btn-to-pdf-from-files", filesToPdfBatch);
  bind("btn-ofd-convert", () => ofdConvertDialog());
  bind("btn-html-txt-to-pdf", () => htmlTxtToPdf());
  UI.convertPresets = {
    docx: (mode) => exportPdfToOffice("docx", "Word", "docx", typeof mode === "string" ? mode : undefined),
    htmlTxt: (mode) => htmlTxtToPdf(mode),
    ofd: (dir) => ofdConvertDialog(dir),
  };
}
