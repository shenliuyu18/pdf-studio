// Fast Web View (PDF linearization) Save As option (P1-6).

export function initLinearizeWeb(ctx) {
  const { S, UI, invoke, setStatus, saveDialog } = ctx;
  const $ = (id) => document.getElementById(id);

  async function runLinearizeFlow(explicitSavePath) {
    if (!S.docId) { setStatus("请先打开 PDF 文档"); return null; }
    let savePath = explicitSavePath || null;
    if (!savePath) {
      const stem = (S.filePath || "document").split(/[\\/]/).pop().replace(/\.pdf$/i, "");
      savePath = await saveDialog({ defaultPath: `${stem}_Web优化.pdf`, filters: [{ name: "线性化 PDF 文档", extensions: ["pdf"] }] });
      if (!savePath) return null;
    }
    setStatus("正在执行 Fast Web View 线性化重排与提示表生成…");
    const res = await invoke("pdf_linearize_save", { docId: S.docId, savePath });
    const kb = (n) => `${(n / 1024).toFixed(1)} KB`;
    const msg = `Web 优化线性化完成：${res.pageCount} 页，${kb(res.originalSize)} → ${kb(res.outputSize)} → ${String(res.outputPath).split(/[\\/]/).pop()}`;
    setStatus(msg);
    UI.showInfoBar?.(`${msg}。文件已按 ISO 32000 线性化结构输出，首屏可边下载边渲染。`, { kind: "info" });
    return res;
  }

  UI.runLinearizeFlow = runLinearizeFlow;

  const saLayout = document.querySelector('section.bs-page[data-bspage="saveas"] .sa-layout');
  if (saLayout && !$("btn-linearize-web")) {
    const card = document.createElement("div");
    card.className = "bs-card";
    card.style.gridColumn = "1 / -1";
    card.innerHTML = `
      <h2>Web 优化与可信时间戳</h2>
      <p class="bs-card-desc">线性化（Fast Web View）生成符合 ISO 32000 附录 F 的两段交叉引用表与提示流，适合网页端边下载边显示第一页。含数字签名的文档建议另存副本，避免改变原签名的字节范围。可信文档时间戳（RFC 3161 / ETSI.RFC3161）使用 TSA 令牌对文档字节范围加盖权威时间证明。</p>
      <div class="bs-inline-actions">
        <button id="btn-linearize-web" class="office-secondary-btn" type="button">另存为 Web 优化线性化 PDF…</button>
        <button id="sa-doc-timestamp-btn" class="office-secondary-btn" type="button">添加可信文档时间戳…</button>
      </div>`;
    saLayout.appendChild(card);
    $("btn-linearize-web").onclick = () => { runLinearizeFlow().catch((e) => setStatus("线性化失败：" + e)); };
    $("sa-doc-timestamp-btn").onclick = () => { UI.openDocTimestampDialog?.(); };
  }

  if (window.__pdfStudioDebug) {
    window.__pdfStudioDebug.linearizeToFile = (savePath) => invoke("pdf_linearize_save", { docId: S.docId, savePath });
  }

  return { runLinearizeFlow };
}
