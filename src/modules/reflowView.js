// Streaming reflow reading view: renders backend paragraph blocks into a continuous screen-width reading pane.

import "../styles/reflowView.css";

export function initReflowView(ctx) {
  const { S, invoke, setStatus } = ctx;
  const btn = document.getElementById("btn-reflow-view");
  const host = document.getElementById("viewer-wrap");
  if (!host) return null;

  const overlay = document.createElement("div");
  overlay.id = "reflow-view";
  overlay.className = "reflow-view hidden";
  overlay.setAttribute("role", "region");
  overlay.setAttribute("aria-label", "流式重排阅读视图");
  overlay.innerHTML = `
    <div class="rv-toolbar">
      <span class="rv-title">流式重排阅读</span>
      <select class="rv-scope" aria-label="重排范围">
        <option value="all">全部页面</option>
        <option value="current">仅当前页</option>
      </select>
      <button type="button" class="rv-tool-btn rv-font-dec" title="减小正文字号">A-</button>
      <span class="rv-font-val">18px</span>
      <button type="button" class="rv-tool-btn rv-font-inc" title="增大正文字号">A+</button>
      <select class="rv-lh" aria-label="行距">
        <option value="1.5">紧凑行距</option>
        <option value="1.85" selected>舒适行距</option>
        <option value="2.2">宽松行距</option>
      </select>
      <button type="button" class="rv-tool-btn rv-close-btn">返回分页视图 (Esc)</button>
    </div>
    <div class="rv-body"><div class="rv-column"></div></div>`;
  document.body.appendChild(overlay);

  const bodyEl = overlay.querySelector(".rv-body");
  const colEl = overlay.querySelector(".rv-column");
  const scopeEl = overlay.querySelector(".rv-scope");
  const fontValEl = overlay.querySelector(".rv-font-val");
  const lhEl = overlay.querySelector(".rv-lh");

  let open = false;
  let fontSize = 18;
  let blocks = [];
  let totalPages = 0;
  let loadToken = 0;
  let boundsTimer = null;

  function syncBounds() {
    if (!open) return;
    const r = host.getBoundingClientRect();
    overlay.style.left = `${r.left}px`;
    overlay.style.top = `${r.top}px`;
    overlay.style.width = `${r.width}px`;
    overlay.style.height = `${r.height}px`;
  }

  function applyTypography() {
    colEl.style.fontSize = `${fontSize}px`;
    colEl.style.lineHeight = String(lhEl.value || "1.85");
    fontValEl.textContent = `${fontSize}px`;
  }

  function isOtherModalOpen() {
    return !document.getElementById("text-modal")?.classList.contains("hidden")
      || !document.getElementById("confirm-modal")?.classList.contains("hidden")
      || !!document.getElementById("fr-preview-modal")
      || !!document.getElementById("link-manager-modal");
  }

  function renderBlocks() {
    const scopeCurrent = scopeEl.value === "current";
    const curPage = S.currentPage || 1;
    const list = scopeCurrent ? blocks.filter((b) => b.page === curPage) : blocks;
    colEl.textContent = "";
    let lastPage = null;
    for (const b of list) {
      if (b.page !== lastPage) {
        lastPage = b.page;
        const mark = document.createElement("div");
        mark.className = "rv-page-mark";
        mark.dataset.page = String(b.page);
        mark.textContent = `第 ${b.page} 页`;
        colEl.appendChild(mark);
      }
      const el = document.createElement(b.kind === "heading" ? "h2" : "p");
      el.className = b.kind === "heading" ? `rv-heading rv-h${b.level || 1}` : "rv-para";
      el.textContent = b.text;
      colEl.appendChild(el);
    }
    const title = overlay.querySelector(".rv-title");
    title.textContent = scopeCurrent
      ? `流式重排阅读 — 第 ${curPage} 页（${list.length} 段）`
      : `流式重排阅读 — 共 ${list.length} 段（全文 ${totalPages} 页）`;
    if (!list.length) {
      const empty = document.createElement("div");
      empty.className = "rv-empty";
      empty.textContent = "当前范围未提取到可重排的正文文字（若为扫描件请先在「转换」页执行 OCR 识别）";
      colEl.appendChild(empty);
    }
  }

  function isOpen() { return open; }

  async function openView() {
    if (open) return;
    if (!S.docId) { setStatus("请先打开 PDF 再使用流式重排阅读"); return; }
    open = true;
    const token = ++loadToken;
    const docId0 = S.docId;
    overlay.classList.remove("hidden");
    btn?.classList.add("active");
    syncBounds();
    if (boundsTimer) clearInterval(boundsTimer);
    boundsTimer = setInterval(syncBounds, 200);
    colEl.textContent = "";
    const loading = document.createElement("div");
    loading.className = "rv-empty";
    loading.textContent = "正在分析正文字号与段落结构…";
    colEl.appendChild(loading);
    applyTypography();
    try {
      const res = await invoke("pdf_reflow_blocks", { docId: docId0 });
      if (!open || token !== loadToken || S.docId !== docId0) return;
      blocks = Array.isArray(res) ? res : [];
      totalPages = S.numPages || 0;
      const pagesWithBlocks = new Set(blocks.map((b) => b.page)).size;
      scopeEl.querySelector('option[value="all"]').textContent = `全部页面（${pagesWithBlocks} 页有文本）`;
      scopeEl.querySelector('option[value="current"]').textContent = `仅当前页`;
      renderBlocks();
      bodyEl.scrollTop = 0;
      setStatus(`已进入流式重排阅读（按 Esc 或「返回分页视图」返回原排版）`);
    } catch (e) {
      if (open && token === loadToken) {
        colEl.textContent = "";
        const err = document.createElement("div");
        err.className = "rv-empty";
        err.textContent = "重排阅读加载失败: " + String(e);
        colEl.appendChild(err);
        setStatus("重排阅读加载失败: " + e);
      }
    }
  }

  function closeView() {
    if (!open) return;
    open = false;
    loadToken++;
    overlay.classList.add("hidden");
    btn?.classList.remove("active");
    if (boundsTimer) { clearInterval(boundsTimer); boundsTimer = null; }
  }

  btn.onclick = () => { if (open) closeView(); else openView(); };
  overlay.querySelector(".rv-close-btn").onclick = () => closeView();
  overlay.querySelector(".rv-font-dec").onclick = () => { fontSize = Math.max(13, fontSize - 1); applyTypography(); };
  overlay.querySelector(".rv-font-inc").onclick = () => { fontSize = Math.min(28, fontSize + 1); applyTypography(); };
  lhEl.addEventListener("change", applyTypography);
  scopeEl.addEventListener("change", renderBlocks);
  window.addEventListener("resize", syncBounds);
  window.addEventListener("pdfstudio:doc-context-change", closeView);
  window.addEventListener("keydown", (e) => {
    if (!open || e.key !== "Escape" || isOtherModalOpen()) return;
    e.preventDefault();
    e.stopPropagation();
    closeView();
  }, true);

  window.addEventListener("pagehide", () => { if (boundsTimer) clearInterval(boundsTimer); });
  const ctl = { open: openView, close: closeView, isOpen };
  return ctl;
}
