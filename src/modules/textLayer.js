// PDFium-backed selectable text layer and precise search UI.

import "../styles/textLayer.css";

export function initTextLayer(ctx) {
  const { S, UI, invoke, setStatus, redrawAll, jumpToMatch } = ctx;
  const geoCache = new Map();
  let queue = [];
  let running = 0;
  let pumping = false;

  function buildLineGroups(boxes) {
    const groups = [];
    let cur = null;
    for (const b of boxes) {
      if (!b || typeof b.ch !== "string" || b.ch === "\r" || b.ch === "\n") continue;
      const midY = (b.y0 + b.y1) / 2;
      const size = b.size || 10;
      if (!cur || Math.abs(midY - cur.y) > Math.max(2.5, size * 0.4) || b.x0 - cur.right > Math.max(14, size * 2.2)) {
        cur = { y: midY, minX: b.x0, maxX: b.x1, minY: b.y0, maxY: b.y1, right: b.x1, chars: [b.ch] };
        groups.push(cur);
      } else {
        cur.chars.push(b.ch);
        cur.minX = Math.min(cur.minX, b.x0);
        cur.maxX = Math.max(cur.maxX, b.x1);
        cur.minY = Math.min(cur.minY, b.y0);
        cur.maxY = Math.max(cur.maxY, b.y1);
        cur.right = b.x1;
      }
    }
    return groups;
  }

  function paintLayer(layer, o, boxes) {
    layer.innerHTML = "";
    const frag = document.createDocumentFragment();
    for (const g of buildLineGroups(boxes)) {
      const s = g.chars.join("");
      if (!s) continue;
      const [vx1, vy1] = o.viewport.convertToViewportPoint(g.minX, g.maxY);
      const [vx2, vy2] = o.viewport.convertToViewportPoint(g.maxX, g.minY);
      const vx = Math.min(vx1, vx2);
      const vy = Math.min(vy1, vy2);
      const w = Math.abs(vx2 - vx1);
      const h = Math.max(4, Math.abs(vy2 - vy1));
      const span = document.createElement("span");
      span.className = "text-line-span";
      span.textContent = s;
      span.style.left = `${vx}px`;
      span.style.top = `${vy}px`;
      span.style.width = `${w}px`;
      span.style.height = `${h}px`;
      span.style.fontSize = `${Math.max(4, h * 0.85)}px`;
      span.style.lineHeight = `${h}px`;
      frag.appendChild(span);
    }
    const hasGeo = frag.childNodes.length > 0;
    layer.appendChild(frag);
    layer.classList.toggle("has-geo", hasGeo);
    layer.dataset.geoKey = `${S.docId}:${S.docRev || 0}:${o.pageNumber}:${Math.round((o.viewport?.scale || 1) * 1000)}`;
  }

  async function loadPageLayer(o) {
    if (!S.docId || !o || !document.contains(o.wrapper)) return;
    const layer = o.wrapper.querySelector(".text-select-layer");
    if (!layer) return;
    const key = `${S.docId}:${S.docRev || 0}:${o.pageNumber}:${Math.round((o.viewport?.scale || 1) * 1000)}`;
    if (layer.dataset.geoKey === key) return;
    const cacheKey = `${S.docId}:${S.docRev || 0}:${o.pageNumber}`;
    let boxes = geoCache.get(cacheKey);
    if (!boxes) {
      try {
        const res = await invoke("page_text_geometry", { docId: S.docId, pageIndex: o.pageNumber - 1 });
        if (Array.isArray(res)) boxes = res;
      } catch { /* backend/mock without geometry command */ }
      if (boxes) geoCache.set(cacheKey, boxes);
    }
    if (!document.contains(o.wrapper) || !layer.isConnected) return;
    if (boxes) paintLayer(layer, o, boxes);
    else layer.dataset.geoKey = key;
  }

  function pump() {
    if (pumping) return;
    pumping = true;
    const runNext = () => {
      while (running < 4 && queue.length) {
        const o = queue.shift();
        running++;
        loadPageLayer(o).finally(() => { running--; runNext(); });
      }
      if (!queue.length && running === 0) pumping = false;
    };
    runNext();
  }

  function scheduleAll() {
    if (!S.docId || !Array.isArray(S.pageObjs)) return;
    queue = S.pageObjs.filter((o) => {
      const l = o.wrapper?.querySelector(".text-select-layer");
      const wantKey = `${S.docId}:${S.docRev || 0}:${o.pageNumber}:${Math.round((o.viewport?.scale || 1) * 1000)}`;
      return l && l.dataset.geoKey !== wantKey;
    });
    pump();
  }

  function attachWrappers() {
    document.querySelectorAll("#viewer .page-wrapper").forEach((w) => {
      if (!w.querySelector(".text-select-layer")) {
        const layer = document.createElement("div");
        layer.className = "text-select-layer";
        layer.dataset.page = w.dataset.page || "";
        w.appendChild(layer);
      }
    });
    scheduleAll();
  }

  function setSelectMode(on) {
    const next = !!on;
    if (next && S.tool && S.tool !== "none") {
      document.querySelector('#annotbar .tool[data-tool="none"]')?.click();
    }
    S._selectTextMode = next;
    document.body.classList.toggle("select-text-mode", next);
    document.getElementById("btn-select-text")?.classList.toggle("active", next);
    if (next) {
      attachWrappers();
      setStatus("选择文本模式：在页面上拖选文字后按 Ctrl+C 复制");
    }
  }

  const btn = document.getElementById("btn-select-text");
  if (btn) {
    btn.onclick = () => setSelectMode(!S._selectTextMode);
  }
  document.querySelectorAll("#annotbar .tool").forEach((b) => {
    b.addEventListener("click", () => { if (S._selectTextMode) setSelectMode(false); });
  });

  const viewer = document.getElementById("viewer");
  if (viewer && typeof MutationObserver !== "undefined") {
    const obs = new MutationObserver(() => attachWrappers());
    obs.observe(viewer, { childList: true });
  }
  attachWrappers();

  // Search results popup (only shown on user click of #search-count).
  let pop = document.getElementById("search-results-panel");
  if (!pop) {
    pop = document.createElement("div");
    pop.id = "search-results-panel";
    pop.className = "search-results-pop";
    pop.style.display = "none";
    document.body.appendChild(pop);
  }
  const hidePop = () => { pop.style.display = "none"; };
  document.addEventListener("pointerdown", (e) => {
    if (pop.style.display !== "none" && !pop.contains(e.target) && e.target?.id !== "search-count") hidePop();
  }, true);
  window.addEventListener("keydown", (e) => { if (e.key === "Escape") hidePop(); });
  const scount = document.getElementById("search-count");
  if (scount) {
    scount.title = "查看搜索结果列表";
    scount.addEventListener("click", () => {
      if (pop.style.display !== "none") { hidePop(); return; }
      if (!S.matches.length) return;
      const r = scount.getBoundingClientRect();
      pop.style.top = `${Math.round(r.bottom + 6)}px`;
      pop.style.left = `${Math.round(Math.min(window.innerWidth - 310, r.left))}px`;
      pop.style.display = "block";
    });
  }

  function renderResultItems() {
    pop.innerHTML = "";
    const head = document.createElement("div");
    head.className = "srp-head";
    head.textContent = `搜索结果（${S.matches.length} 处）`;
    pop.appendChild(head);
    S.matches.slice(0, 200).forEach((m, i) => {
      const row = document.createElement("button");
      row.type = "button";
      row.className = "srp-item";
      row.textContent = `第 ${m.page} 页 · 第 ${i + 1} 处`;
      row.onclick = () => jumpToMatch(i);
      pop.appendChild(row);
    });
  }

  UI._preciseSearch = async (q) => {
    if (!S.docId) return false;
    let hits;
    try {
      hits = await invoke("search_text_precise", { docId: S.docId, query: q, caseSensitive: false, wholeWord: false });
    } catch {
      return false;
    }
    if (!Array.isArray(hits)) return false;
    S.matches = hits
      .filter((h) => h && typeof h.page === "number" && Array.isArray(h.rect) && h.rect.length === 4)
      .map((h) => ({ page: h.page, rect: h.rect }));
    const countEl = document.getElementById("search-count");
    if (S.matches.length) {
      renderResultItems();
      S.searchIndex = 0;
      if (countEl) countEl.textContent = `${S.matches.length} 处`;
      redrawAll();
      jumpToMatch(0);
    } else {
      hidePop();
      if (countEl) countEl.textContent = "无结果";
      redrawAll();
    }
    return true;
  };
}
