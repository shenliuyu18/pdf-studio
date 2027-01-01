// Pinch-to-zoom (touchscreen two-finger + trackpad pinch) and non-white-flash zoom engine.
// Preview phase: single GPU scale transform on #viewer + focal scroll compensation (zero PDF renders).
// Sharp phase: renders into detached canvases, swaps pages atomically once visible pages are ready,
// and fills remaining pages from background queue using fresh-canvas swaps (never clears visible pixels).

export const MIN_ZOOM = 0.2;
export const MAX_ZOOM = 6.0;
const MAX_CANVAS_PIXELS = 16 * 1024 * 1024;
const MAX_CANVAS_EDGE = 8192;
const IDLE_COMMIT_MS = 105;
const BG_PAUSE_WHILE_INPUT_MS = 90;
const PAGE_GET_BATCH = 24;
const NATIVE_CHUNK = 4;

export function clampScale(s) {
  const n = Number(s);
  if (!Number.isFinite(n)) return 1;
  return Math.max(MIN_ZOOM, Math.min(MAX_ZOOM, n));
}

export function normalizeWheelDelta(deltaY, deltaMode, viewportHeight = 800) {
  let dy = Number(deltaY) || 0;
  if (deltaMode === 1) dy *= 16;
  else if (deltaMode === 2) dy *= Math.max(200, viewportHeight || 800);
  return Math.max(-120, Math.min(120, dy));
}

export function isFineWheelDelta(deltaY, deltaMode = 0) {
  if (deltaMode !== 0) return false;
  const dy = Number(deltaY) || 0;
  return dy !== 0 && !Number.isInteger(dy);
}

export function wheelZoomFactor(dyPx, fine = false) {
  return Math.exp(-(Number(dyPx) || 0) * (fine ? 0.01 : 0.0018));
}

export function touchMidAndDist(t0, t1) {
  const x0 = t0.clientX, y0 = t0.clientY, x1 = t1.clientX, y1 = t1.clientY;
  return {
    mid: { x: (x0 + x1) / 2, y: (y0 + y1) / 2 },
    dist: Math.hypot(x1 - x0, y1 - y0),
  };
}

export function effectivePixelRatio(cssW, cssH, dpr = 1) {
  const base = Math.max(0.25, Number(dpr) || 1);
  const w = Math.max(1, cssW), h = Math.max(1, cssH);
  const areaRatio = Math.sqrt(MAX_CANVAS_PIXELS / (w * h));
  const edgeRatio = Math.min(MAX_CANVAS_EDGE / w, MAX_CANVAS_EDGE / h);
  return Math.min(base, areaRatio, edgeRatio);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function loadDataUrlImage(b64) {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.decoding = "async";
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error("image decode failed"));
    img.src = "data:image/png;base64," + b64;
  });
}

export function initSmoothZoom(deps) {
  const { S, invoke } = deps;
  const wrap = () => document.getElementById("viewer-wrap");
  const viewer = () => document.getElementById("viewer");

  let appliedK = 1; // CSS preview scale currently applied to #viewer relative to committed DOM scale
  let curML = 0; // #viewer horizontal margin-left used for unclamped focal horizontal anchoring
  let activeAnchor = null; // { pageNumber, fracX, fracY } content anchor shared by preview & commit
  let previewFocal = null; // {x, y} client coords corresponding to current DOM transform & scroll
  let nextFocal = null;
  let previewRaf = 0;
  let commitTimer = 0;
  let pinch = null;
  let pinchSession = false;
  let ignoreTouchUntil = 0;
  let pinchClassTimer = 0;
  let lastInputTs = 0;
  let recenterRequested = false;
  let regionDeferCount = 0;

  let zoomEpoch = 0; // bumped to cancel all pending/in-flight renders on document/full render change
  let zoomTargetSeq = 0; // bumped on every new target scale request (latest-wins)
  let commitRunning = false;
  const commitWaiters = [];
  let pumpSeq = 0;
  let pumpRunning = false;
  let pumpRerunRequested = false;
  const priorityQueue = [];
  const normalQueue = [];
  const activePdfTasks = new Set();
  const touchPointerIds = new Set();
  let io = null;

  const committedScale = () => {
    const objs = S.pageObjs || [];
    const o = objs.find((x) => x && x.viewport && x.wrapper && x.wrapper.offsetWidth > 0) || objs[0];
    return o && o.viewport ? o.viewport.scale || S.viewScale || 1 : (S.viewScale || 1);
  };

  function flushWaiters() {
    const list = commitWaiters.splice(0);
    for (const r of list) r();
  }

  function updateZoomChrome() {
    const pct = Math.round(S.viewScale * 100);
    const lbl = document.getElementById("zoom-label");
    if (lbl) lbl.textContent = pct + "%";
    const zslider = document.getElementById("zoom-slider");
    if (zslider) zslider.value = pct;
  }

  function defaultFocal() {
    const w = wrap();
    if (!w) return { x: window.innerWidth / 2, y: window.innerHeight / 2 };
    const r = w.getBoundingClientRect();
    return { x: r.left + w.clientWidth / 2, y: r.top + w.clientHeight / 2 };
  }

  function cancelPdfTasks() {
    for (const t of Array.from(activePdfTasks)) {
      try { t.cancel(); } catch {}
    }
    activePdfTasks.clear();
  }

  function clearPreviewTransform() {
    const v = viewer();
    if (v) {
      v.style.transform = "";
      v.style.marginBottom = "";
      v.style.willChange = "";
    }
    appliedK = 1;
  }

  function resetViewerGeometry() {
    clearPreviewTransform();
    curML = 0;
    const v = viewer();
    if (v) {
      v.style.marginLeft = "";
      v.style.width = "";
    }
  }

  function clearSchedulers() {
    if (previewRaf) { cancelAnimationFrame(previewRaf); previewRaf = 0; }
    if (commitTimer) { clearTimeout(commitTimer); commitTimer = 0; }
  }

  function disconnectObserver() {
    if (io) { try { io.disconnect(); } catch {} io = null; }
  }

  function isTouchDrawSuppressed() {
    return !!pinch || pinchSession || touchPointerIds.size >= 2 || performance.now() < ignoreTouchUntil;
  }

  function resetPinchState() {
    pinch = null;
    pinchSession = false;
    S._pinchActive = false;
    S._pinchTouchBlock = false;
    if (pinchClassTimer) { clearTimeout(pinchClassTimer); pinchClassTimer = 0; }
    const w = wrap();
    if (w) w.classList.remove("pinch-zoom-active");
  }


  function clampHorizontalMargin(mL, vW) {
    return Math.min(vW * 2, Math.max(-vW, mL));
  }

  function captureAnchorAtFocal(focal) {
    let best = null, bestDist = Infinity;
    for (const o of S.pageObjs || []) {
      const wEl = o.wrapper;
      if (!wEl || !wEl.offsetWidth) continue;
      const r = wEl.getBoundingClientRect();
      if (!r.width || !r.height) continue;
      const fx = Math.min(1, Math.max(0, (focal.x - r.left) / r.width));
      const fy = Math.min(1, Math.max(0, (focal.y - r.top) / r.height));
      const cx = r.left + fx * r.width, cy = r.top + fy * r.height;
      const d = (focal.x - cx) ** 2 + (focal.y - cy) ** 2;
      if (d === 0) return { pageNumber: o.pageNumber, fracX: fx, fracY: fy };
      if (d < bestDist) { bestDist = d; best = { pageNumber: o.pageNumber, fracX: fx, fracY: fy }; }
    }
    return best;
  }

  function wrapperForAnchor(anchorInfo) {
    if (!anchorInfo) return null;
    return (S.pageObjs || []).find((o) => o.pageNumber === anchorInfo.pageNumber && o.wrapper.offsetWidth > 0)?.wrapper
      || (S.pageObjs || []).find((o) => o.wrapper.offsetWidth > 0)?.wrapper
      || null;
  }

  // Restore horizontal via unclamped #viewer margin-left delta and vertical via scrollTop delta.
  function restoreAnchorScroll(anchorInfo, focal, recenter = false) {
    const w = wrap(), v = viewer();
    if (!w || !v) return;
    v.style.marginLeft = "0px";
    curML = 0;
    if (recenter || !anchorInfo) {
      v.style.marginLeft = "";
      v.style.width = "";
      w.scrollLeft = 0;
      const wEl = wrapperForAnchor(anchorInfo);
      if (wEl && anchorInfo) {
        const r = wEl.getBoundingClientRect();
        w.scrollTop = w.scrollTop - (focal.y - (r.top + anchorInfo.fracY * r.height));
      }
      return;
    }
    const wEl = wrapperForAnchor(anchorInfo);
    if (!wEl) return;
    const vW = v.offsetWidth;
    v.style.width = `${vW}px`;
    const r = wEl.getBoundingClientRect();
    const curAX = r.left + anchorInfo.fracX * r.width;
    const curAY = r.top + anchorInfo.fracY * r.height;
    const mL = clampHorizontalMargin(focal.x - curAX, vW);
    v.style.marginLeft = `${mL}px`;
    curML = mL;
    w.scrollTop = w.scrollTop - (focal.y - curAY);
  }

  function applyPreviewFrameNow() {
    if (previewRaf) { cancelAnimationFrame(previewRaf); previewRaf = 0; }
    if (!S.pdf || !S.numPages || !(S.pageObjs || []).length) return;
    const w = wrap(), v = viewer();
    if (!w || !v) return;
    const committed = committedScale();
    const target = clampScale(S.viewScale);
    const k = target / committed;
    const vH = v.offsetHeight, vW = v.offsetWidth;
    const focal = nextFocal || previewFocal || defaultFocal();

    v.style.width = `${vW}px`;
    v.style.transformOrigin = "50% 0";
    v.style.willChange = Math.abs(k - 1) > 1e-4 ? "transform" : "";
    v.style.transform = Math.abs(k - 1) > 1e-4 ? `scale(${k})` : "";
    v.style.marginBottom = Math.abs(k - 1) > 1e-4 ? `${(k - 1) * vH}px` : "";

    if (recenterRequested) {
      v.style.marginLeft = "0px";
      curML = 0;
      w.scrollLeft = 0;
      const wEl = wrapperForAnchor(activeAnchor) || S.pageObjs[0]?.wrapper;
      if (wEl) {
        const r = wEl.getBoundingClientRect();
        w.scrollTop = w.scrollTop - (focal.y - (r.top + r.height / 2));
      }
    } else {
      if (!activeAnchor) activeAnchor = captureAnchorAtFocal(previewFocal || focal);
      const wEl = wrapperForAnchor(activeAnchor);
      if (wEl) {
        const r = wEl.getBoundingClientRect();
        const curAX = r.left + activeAnchor.fracX * r.width;
        const curAY = r.top + activeAnchor.fracY * r.height;
        const mL = clampHorizontalMargin(curML + (focal.x - curAX), vW);
        v.style.marginLeft = `${mL}px`;
        curML = mL;
        w.scrollTop = w.scrollTop - (focal.y - curAY);
      }
    }

    appliedK = k;
    previewFocal = { x: focal.x, y: focal.y };
  }

  function schedulePreview() {
    if (previewRaf) return;
    previewRaf = requestAnimationFrame(() => {
      previewRaf = 0;
      applyPreviewFrameNow();
    });
  }

  function isRegionOverlayOpen() {
    return !!document.querySelector("#viewer .region-overlay");
  }

  function scheduleCommit(delay = IDLE_COMMIT_MS) {
    if (commitTimer) clearTimeout(commitTimer);
    commitTimer = setTimeout(() => {
      commitTimer = 0;
      runCommit().catch(() => { flushWaiters(); });
    }, delay);
  }

  async function getAllPagesParallel(pdf0, count, isValid) {
    const pages = new Array(count);
    for (let start = 1; start <= count; start += PAGE_GET_BATCH) {
      const jobs = [];
      for (let p = start; p <= Math.min(count, start + PAGE_GET_BATCH - 1); p++) {
        jobs.push(pdf0.getPage(p).then((pg) => { pages[p - 1] = pg; }).catch(() => {}));
      }
      await Promise.all(jobs);
      if (!isValid()) return null;
    }
    for (let p = 1; p <= count; p++) {
      if (!isValid()) return null;
      if (!pages[p - 1]) pages[p - 1] = await pdf0.getPage(p);
    }
    return pages;
  }

  function createShell(page, pageNumber, scale, ratio) {
    const viewport = page.getViewport({ scale });
    const bw = Math.max(1, Math.round(viewport.width * ratio));
    const bh = Math.max(1, Math.round(viewport.height * ratio));
    const wrapper = document.createElement("div");
    wrapper.className = "page-wrapper";
    wrapper.dataset.page = String(pageNumber);
    wrapper.dataset._i = String(pageNumber - 1);
    const canvas = document.createElement("canvas");
    canvas.className = "page-canvas";
    canvas.width = bw;
    canvas.height = bh;
    canvas.style.width = viewport.width + "px";
    canvas.style.height = viewport.height + "px";
    const annotCanvas = document.createElement("canvas");
    annotCanvas.className = "annot-canvas";
    annotCanvas.width = bw;
    annotCanvas.height = bh;
    annotCanvas.style.width = viewport.width + "px";
    annotCanvas.style.height = viewport.height + "px";
    wrapper.appendChild(canvas);
    wrapper.appendChild(annotCanvas);
    const obj = { pageNumber, wrapper, canvas, annotCanvas, viewport, page, dpr: ratio, pixelRatio: ratio, bw, bh, ctx: canvas.getContext("2d"), rendered: false, queued: false, rendering: false };
    deps.setupAnnotCanvas(obj);
    return obj;
  }

  // Moves previous rendered canvas into an unrendered new shell (stretched via CSS only, never resized/cleared).
  function attachFallbackCanvas(obj, oldObj) {
    if (!oldObj || !oldObj.canvas || oldObj.canvas.width <= 0 || oldObj.wrapper === obj.wrapper) return false;
    if (oldObj.canvas === obj.canvas || oldObj.canvas.parentNode !== oldObj.wrapper) return false;
    const oldCanvas = oldObj.canvas;
    oldCanvas.style.width = obj.viewport.width + "px";
    oldCanvas.style.height = obj.viewport.height + "px";
    obj.wrapper.replaceChild(oldCanvas, obj.canvas);
    obj.canvas = oldCanvas;
    obj.ctx = oldCanvas.getContext("2d");
    obj.rendered = false;
    return true;
  }

  function installFreshCanvas(o, nc) {
    nc.className = "page-canvas";
    nc.style.width = o.viewport.width + "px";
    nc.style.height = o.viewport.height + "px";
    if (o.canvas !== nc && o.canvas.parentNode === o.wrapper) {
      o.wrapper.replaceChild(nc, o.canvas);
    } else if (!nc.parentNode) {
      o.wrapper.insertBefore(nc, o.annotCanvas);
    }
    o.canvas = nc;
    o.ctx = nc.getContext("2d");
    o.dpr = o.pixelRatio;
    o.rendered = true;
  }

  function makeFreshCanvas(o) {
    const nc = document.createElement("canvas");
    nc.width = o.bw;
    nc.height = o.bh;
    return { nc, nctx: nc.getContext("2d") };
  }

  async function renderOnePdfJs(o, isValid) {
    if (!isValid() || o.rendered) return false;
    const { nc, nctx } = makeFreshCanvas(o);
    const ratio = o.pixelRatio || o.dpr || 1;
    let task = null;
    try {
      task = o.page.render({
        canvasContext: nctx,
        viewport: o.viewport,
        transform: [ratio, 0, 0, ratio, 0, 0],
        background: "#ffffff",
      });
      activePdfTasks.add(task);
      await task.promise;
      activePdfTasks.delete(task);
    } catch {
      if (task) activePdfTasks.delete(task);
      return false;
    }
    if (!isValid() || o.rendered) return false;
    installFreshCanvas(o, nc);
    return true;
  }

  // Renders shells offscreen into fresh canvases and swaps each on completion when valid.
  async function renderShellsSharp(list, isValid) {
    const todo = list.filter((o) => o && !o.rendered);
    if (!todo.length) return 0;
    let done = 0;
    const useNative = !!(S.nativeRender && S.pdfiumReady && S.docId);

    if (useNative) {
      for (let i = 0; i < todo.length; i += NATIVE_CHUNK) {
        if (!isValid()) return done;
        const chunk = todo.slice(i, i + NATIVE_CHUNK).filter((o) => !o.rendered);
        if (!chunk.length) continue;
        const docId0 = S.docId;
        let imgsB64 = null;
        try {
          const jobs = chunk.map((o) => [o.pageNumber - 1, o.bw, o.bh]);
          imgsB64 = await invoke("render_pages_png", { docId: docId0, jobs });
        } catch { imgsB64 = null; }
        if (!isValid()) return done;
        await Promise.all(
          chunk.map(async (o, idx) => {
            if (!isValid() || o.rendered) return;
            const b64 = Array.isArray(imgsB64) ? imgsB64[idx] : null;
            if (b64) {
              try {
                const img = await loadDataUrlImage(b64);
                if (!isValid() || o.rendered) return;
                const { nc, nctx } = makeFreshCanvas(o);
                nctx.setTransform(1, 0, 0, 1, 0, 0);
                nctx.drawImage(img, 0, 0, o.bw, o.bh);
                installFreshCanvas(o, nc);
                done++;
                return;
              } catch { /* fall through to pdf.js */ }
            }
            if (!o.rendered && isValid()) {
              if (await renderOnePdfJs(o, isValid)) done++;
            }
          })
        );
      }
      return done;
    }

    for (const o of todo) {
      if (!isValid()) return done;
      if (o.rendered) continue;
      if (await renderOnePdfJs(o, isValid)) done++;
      await sleep(0);
    }
    return done;
  }

  function isNearViewport(o) {
    if (!o || !o.wrapper) return false;
    if (!o.wrapper.offsetWidth && !o.wrapper.offsetHeight) return false; // hidden in single mode
    const w = wrap();
    if (!w) return true;
    const top = o.wrapper.offsetTop;
    const h = o.wrapper.offsetHeight || 800;
    return top <= w.scrollTop + w.clientHeight + 1400 && top + h >= w.scrollTop - 1400;
  }

  function ensureObserverAndPump() {
    disconnectObserver();
    const w = wrap();
    if (w && typeof IntersectionObserver !== "undefined") {
      io = new IntersectionObserver(
        (entries) => {
          let added = false;
          for (const en of entries) {
            if (!en.isIntersecting) continue;
            const o = S.pageObjs[Number(en.target.dataset._i)];
            if (o && !o.rendered && !o.queued) {
              o.queued = true;
              priorityQueue.push(o);
              added = true;
            }
          }
          if (added) ensurePump();
        },
        { root: w, rootMargin: "1000px 500px" }
      );
      for (const o of S.pageObjs || []) {
        if (!o.rendered) io.observe(o.wrapper);
      }
    }
    const cur = S.currentPage || 1;
    for (let p = Math.max(1, cur - 2); p <= Math.min(S.numPages || 1, cur + 3); p++) {
      const o = S.pageObjs[p - 1];
      if (o && !o.rendered && !o.queued) { o.queued = true; priorityQueue.push(o); }
    }
    // Also queue pages close to the current viewport that are not in cur±3 range.
    for (const o of S.pageObjs || []) {
      if (o && !o.rendered && !o.queued && isNearViewport(o)) { o.queued = true; normalQueue.push(o); }
    }
    ensurePump();
  }

  function ensurePump() {
    if (pumpRunning) { pumpRerunRequested = true; return; }
    pumpRunning = true;
    pumpRerunRequested = false;
    const myPump = pumpSeq;
    (async () => {
      try {
        while (myPump === pumpSeq) {
          if (!priorityQueue.length && !normalQueue.length) break;
          if (isNearInput()) { await sleep(40); continue; }
          let next = priorityQueue.shift();
          if (!next) {
            const cur = S.currentPage || 1;
            normalQueue.sort((a, b) => Math.abs(a.pageNumber - cur) - Math.abs(b.pageNumber - cur));
            const idx = normalQueue.findIndex((o) => Math.abs(o.pageNumber - cur) <= 4 || isNearViewport(o));
            if (idx === -1) break;
            next = normalQueue.splice(idx, 1)[0];
          }
          if (!next || next.rendered || S.pageObjs[next.pageNumber - 1] !== next) { if (next) next.queued = false; continue; }
          next.queued = false;
          next.rendering = true;
          const docId0 = S.docId, epoch0 = S._docViewEpoch, pdf0 = S.pdf, byteSeq0 = S._renderSeq;
          const valid = () => myPump === pumpSeq && S.docId === docId0 && S._docViewEpoch === epoch0 && S.pdf === pdf0 && S._renderSeq === byteSeq0 && S.pageObjs[next.pageNumber - 1] === next;
          try {
            await renderShellsSharp([next], valid);
          } finally {
            next.rendering = false;
          }
          await sleep(0);
        }
      } finally {
        pumpRunning = false;
        if (myPump === pumpSeq) for (const o of normalQueue.splice(0)) o.queued = false;
        if (pumpRerunRequested || priorityQueue.some((o) => !o.rendered && S.pageObjs[o.pageNumber - 1] === o)) {
          pumpRerunRequested = false;
          ensurePump();
        }
      }
    })();
  }

  const isNearInput = () => !!pinch || performance.now() - lastInputTs < BG_PAUSE_WHILE_INPUT_MS;

  async function runCommit() {
    if (!S.pdf || !S.numPages) { flushWaiters(); return; }
    if (isRegionOverlayOpen()) {
      if (regionDeferCount++ < 40) scheduleCommit(300);
      else { regionDeferCount = 0; flushWaiters(); }
      return;
    }
    regionDeferCount = 0;
    if (commitRunning) { scheduleCommit(90); return; }
    const target = clampScale(S.viewScale);
    const doRecenter = recenterRequested;
    const committed = committedScale();
    if (Math.abs(target - committed) < 0.0005 && Math.abs(appliedK - 1) < 1e-4 && (S.pageObjs || []).every((o) => o.rendered) && (!doRecenter || !curML)) {
      clearPreviewTransform();
      if (doRecenter) resetViewerGeometry();
      recenterRequested = false;
      flushWaiters();
      return;
    }

    commitRunning = true;
    const myZoom = zoomEpoch;
    const myTargetSeq = zoomTargetSeq;
    const pdf0 = S.pdf, docId0 = S.docId, epoch0 = S._docViewEpoch, byteSeq0 = S._renderSeq;
    const isValid = () => myZoom === zoomEpoch && myTargetSeq === zoomTargetSeq && S.pdf === pdf0 && S.docId === docId0 && S._docViewEpoch === epoch0 && S._renderSeq === byteSeq0;

    try {
      cancelPdfTasks();
      pumpSeq++; // invalidate background pump's current jobs; pump loop will exit on stale myPump
      const pages = await getAllPagesParallel(pdf0, S.numPages, isValid);
      if (!pages || !isValid()) return;
      const dpr = window.devicePixelRatio || 1;
      const shells = [];
      for (let p = 1; p <= S.numPages; p++) {
        const vp = pages[p - 1].getViewport({ scale: target });
        const ratio = effectivePixelRatio(vp.width, vp.height, dpr);
        shells.push(createShell(pages[p - 1], p, target, ratio));
      }
      if (!isValid()) return;

      const w = wrap();
      const focal = doRecenter ? defaultFocal() : (nextFocal || previewFocal || defaultFocal());
      const rawAnchorInfo = activeAnchor || captureAnchorAtFocal(focal);
      const anchorInfo = (S._viewRot && rawAnchorInfo) ? { ...rawAnchorInfo, fracX: 0.5, fracY: 0.5 } : rawAnchorInfo;

      const beforeSwap = selectPriorityShells(shells, anchorInfo);
      await renderShellsSharp(beforeSwap, isValid);
      if (!isValid()) return;

      // Build fragment with fallback old canvases for not-yet-rendered pages (all DOM ops offscreen until swap).
      const oldObjs = (S.pageObjs || []).slice();
      const oldByPage = new Map(oldObjs.map((o) => [o.pageNumber, o]));
      const frag = document.createDocumentFragment();
      for (const o of shells) {
        if (!o.rendered) attachFallbackCanvas(o, oldByPage.get(o.pageNumber));
        frag.appendChild(o.wrapper);
      }
      if (!isValid()) return;

      const savedPage = S.currentPage;
      // Atomic swap + preview removal + anchor scroll restore in ONE synchronous turn before paint.
      clearPreviewTransform();
      const liveViewer = viewer();
      liveViewer.replaceChildren(frag);
      S.pageObjs = shells;
      S.viewScale = target;
      S.currentPage = Math.min(Math.max(1, savedPage || 1), S.numPages);
      updateZoomChrome();
      deps.updatePageLabel();
      deps.applyToolCursor();
      deps.applyViewRotation?.();
      recenterRequested = false;
      restoreAnchorScroll(anchorInfo, focal, doRecenter);
      activeAnchor = null;
      for (const o of shells) deps.redrawAnnots(o);
      previewFocal = null;
      nextFocal = null;

      for (const oldO of oldObjs) { oldO.wrapper.replaceChildren(); }

      ensureObserverAndPump();
      for (const o of shells) {
        if (!o.rendered && Math.abs(o.pageNumber - (S.currentPage || 1)) <= 4 && !o.queued) {
          o.queued = true;
          normalQueue.push(o);
        }
      }
      ensurePump();
      deps.onCommit?.(target);
    } finally {
      commitRunning = false;
      flushWaiters();
    }
  }

  function selectPriorityShells(shells, anchorInfo) {
    const chosen = [];
    const seen = new Set();
    const add = (idx) => {
      if (idx >= 0 && idx < shells.length && !seen.has(idx)) { seen.add(idx); chosen.push(shells[idx]); }
    };
    if (S.viewMode === "single") {
      add((S.currentPage || 1) - 1);
    } else {
      const w = wrap();
      const wr = w ? w.getBoundingClientRect() : { top: 0, bottom: 0 };
      for (const o of (S.pageObjs || [])) {
        if (!o.wrapper || !o.wrapper.offsetWidth) continue;
        const r = o.wrapper.getBoundingClientRect();
        if (r.bottom >= wr.top - 1000 && r.top <= wr.bottom + 1000) add(o.pageNumber - 1);
      }
    }
    if (anchorInfo) {
      add(anchorInfo.pageNumber - 1);
      add(anchorInfo.pageNumber - 2);
      add(anchorInfo.pageNumber);
      chosen.sort((a, b) => Math.abs(a.pageNumber - anchorInfo.pageNumber) - Math.abs(b.pageNumber - anchorInfo.pageNumber));
    }
    if (!chosen.length) for (let i = 0; i < Math.min(4, shells.length); i++) add(i);
    return chosen;
  }

  async function handleFullRender({ resetScroll = true } = {}) {
    resetPinchState();
    recenterRequested = false;
    const focal = previewFocal || defaultFocal();
    const anchorInfo = !resetScroll ? (activeAnchor || captureAnchorAtFocal(focal)) : null;
    activeAnchor = null;

    zoomEpoch++;
    const myTargetSeq = ++zoomTargetSeq;
    const byteSeq0 = S._renderSeq;
    clearSchedulers();
    cancelPdfTasks();
    pumpSeq++;
    priorityQueue.length = 0;
    normalQueue.length = 0;
    disconnectObserver();
    for (const o of S.pageObjs || []) { o.rendering = false; o.queued = false; }

    const pdf0 = S.pdf;
    const numPages = S.numPages || (pdf0 ? pdf0.numPages : 0);
    const myZoom = zoomEpoch;
    const epoch0 = S._docViewEpoch;
    const isValid = () => myZoom === zoomEpoch && myTargetSeq === zoomTargetSeq && S._renderSeq === byteSeq0 && S.pdf === pdf0 && S._docViewEpoch === epoch0;
    const w = wrap();

    if (!pdf0 || !numPages) {
      resetViewerGeometry();
      viewer().replaceChildren();
      S.pageObjs = [];
      flushWaiters();
      return;
    }
    const scale = clampScale(S.viewScale || 1);
    S.viewScale = scale;
    const pages = await getAllPagesParallel(pdf0, numPages, isValid);
    if (!pages || !isValid()) { flushWaiters(); return; }

    const dpr = window.devicePixelRatio || 1;
    const shells = [];
    for (let p = 1; p <= numPages; p++) {
      const vp = pages[p - 1].getViewport({ scale });
      shells.push(createShell(pages[p - 1], p, scale, effectivePixelRatio(vp.width, vp.height, dpr)));
    }

    const beforeSwap = selectPriorityShells(shells, anchorInfo || { pageNumber: S.currentPage || 1 });
    await renderShellsSharp(beforeSwap, isValid);
    if (!isValid()) { flushWaiters(); return; }

    // Visible pages are already sharp-rendered above; offscreen pages render via IO/pump with fresh canvases.
    const oldObjs = (S.pageObjs || []).slice();
    const frag = document.createDocumentFragment();
    for (const o of shells) frag.appendChild(o.wrapper);

    resetViewerGeometry();
    viewer().replaceChildren(frag);
    S.pageObjs = shells;
    S.currentPage = Math.min(Math.max(1, S.currentPage || 1), numPages);
    updateZoomChrome();
    deps.updatePageLabel();
    deps.applyToolCursor();
    deps.applyViewRotation?.();
    for (const o of shells) deps.redrawAnnots(o);

    if (w) {
      if (resetScroll || !anchorInfo) w.scrollTop = 0;
      else restoreAnchorScroll(anchorInfo, focal, false);
    }
    previewFocal = null;
    nextFocal = null;
    activeAnchor = null;
    for (const oldO of oldObjs) { oldO.wrapper.replaceChildren(); }

    ensureObserverAndPump();
    ensurePump();
    deps.onFullRenderDone?.();
    flushWaiters();
  }

  function requestScale(newScale, opts = {}) {
    const target = clampScale(newScale);
    S.viewScale = target;
    zoomTargetSeq++;
    updateZoomChrome();
    if (!S.pdf || !S.numPages) { flushWaiters(); return Promise.resolve(); }
    lastInputTs = performance.now();
    recenterRequested = !opts.focal;
    nextFocal = opts.focal || nextFocal || previewFocal || defaultFocal();
    if (!previewFocal) {
      previewFocal = nextFocal;
      if (!activeAnchor) activeAnchor = captureAnchorAtFocal(nextFocal);
    }
    schedulePreview();
    scheduleCommit(opts.delay ?? 40);
    return new Promise((resolve) => { commitWaiters.push(resolve); });
  }

  function zoomByFactor(factor, focal = null) {
    return requestScale(S.viewScale * factor, { focal, delay: IDLE_COMMIT_MS });
  }

  function prewarmAround(cur) {
    if (!S.pdf || !(S.pageObjs || []).length) return;
    for (let p = Math.max(1, cur - 2); p <= Math.min(S.numPages || cur, cur + 3); p++) {
      const o = S.pageObjs[p - 1];
      if (o && !o.rendered && !o.queued) { o.queued = true; priorityQueue.push(o); }
    }
    ensurePump();
  }

  function invalidate() {
    zoomEpoch++;
    zoomTargetSeq++;
    clearSchedulers();
    cancelPdfTasks();
    pumpSeq++;
    priorityQueue.length = 0;
    normalQueue.length = 0;
    disconnectObserver();
    resetPinchState();
    touchPointerIds.clear();
    recenterRequested = false;
    previewFocal = null;
    nextFocal = null;
    activeAnchor = null;
    resetViewerGeometry();
    flushWaiters();
  }

  let fineWheelUntil = 0;
  const wEl = wrap();
  if (wEl) {
    wEl.addEventListener("wheel", (e) => {
      if (!e.ctrlKey && !e.metaKey) return;
      if (!S.pdf || !S.numPages) return;
      e.preventDefault();
      const now = performance.now();
      const fine = e.deltaMode === 0 && (isFineWheelDelta(e.deltaY, e.deltaMode) || (fineWheelUntil > now && Math.abs(e.deltaY || 0) < 40));
      if (fine) fineWheelUntil = now + 200;
      else fineWheelUntil = 0;
      const dy = normalizeWheelDelta(e.deltaY, e.deltaMode, wEl.clientHeight);
      if (!dy) return;
      requestScale(S.viewScale * wheelZoomFactor(dy, fine), { focal: { x: e.clientX, y: e.clientY }, delay: IDLE_COMMIT_MS });
    }, { passive: false });

    wEl.addEventListener("touchstart", (e) => {
      if (e.touches.length < 2 || !S.pdf || !S.numPages || isRegionOverlayOpen()) return;
      e.preventDefault();
      for (const pid of Array.from(touchPointerIds)) {
        try { window.dispatchEvent(new PointerEvent("pointercancel", { pointerId: pid, pointerType: "touch", bubbles: true })); } catch {}
      }
      try { deps.cancelAnnotationDrag?.(); } catch {}
      const { mid, dist } = touchMidAndDist(e.touches[0], e.touches[1]);
      pinch = { lastDist: Math.max(2, dist) };
      pinchSession = true;
      S._pinchActive = true;
      lastInputTs = performance.now();
      nextFocal = mid;
      if (!previewFocal) previewFocal = mid;
      if (pinchClassTimer) { clearTimeout(pinchClassTimer); pinchClassTimer = 0; }
      wEl.classList.add("pinch-zoom-active");
      schedulePreview();
      scheduleCommit(IDLE_COMMIT_MS);
    }, { passive: false });

    wEl.addEventListener("touchmove", (e) => {
      if (!pinch || e.touches.length < 2) return;
      e.preventDefault();
      const { mid, dist } = touchMidAndDist(e.touches[0], e.touches[1]);
      lastInputTs = performance.now();
      nextFocal = mid;
      if (pinch.lastDist >= 2 && dist >= 2) {
        let ratio = dist / pinch.lastDist;
        if (Number.isFinite(ratio) && ratio > 0) {
          ratio = Math.min(2, Math.max(0.5, ratio));
          requestScale(S.viewScale * ratio, { focal: mid, delay: IDLE_COMMIT_MS });
        }
      }
      pinch.lastDist = dist;
      schedulePreview();
    }, { passive: false });

    const endTouch = (e) => {
      if (!pinch) return;
      if (e.touches && e.touches.length >= 2) return;
      pinch = null;
      S._pinchActive = false;
      ignoreTouchUntil = performance.now() + 300;
      lastInputTs = performance.now();
      pinchClassTimer = setTimeout(() => {
        pinchClassTimer = 0;
        wEl.classList.remove("pinch-zoom-active");
      }, 280);
      schedulePreview();
      scheduleCommit(80);
    };
    wEl.addEventListener("touchend", endTouch, { passive: true });
    wEl.addEventListener("touchcancel", endTouch, { passive: true });

    for (const type of ["gesturestart", "gesturechange", "gestureend"]) {
      wEl.addEventListener(type, (e) => { e.preventDefault(); }, { passive: false });
    }
  }

  // Registered in capture phase before tool overlays so multi-touch never starts/commits edits on tools.
  window.addEventListener("pointerdown", (e) => {
    if (e.pointerType !== "touch") return;
    touchPointerIds.add(e.pointerId);
    S._pinchTouchBlock = isTouchDrawSuppressed();
    if (S._pinchTouchBlock && !isRegionOverlayOpen()) {
      e.stopImmediatePropagation();
      e.preventDefault();
    }
  }, { capture: true });
  window.addEventListener("pointermove", (e) => {
    if (e.pointerType !== "touch") return;
    if (isTouchDrawSuppressed() && !isRegionOverlayOpen()) e.stopImmediatePropagation();
  }, { capture: true });
  window.addEventListener("pointerup", (e) => {
    if (e.pointerType !== "touch") return;
    const block = isTouchDrawSuppressed() && !isRegionOverlayOpen();
    touchPointerIds.delete(e.pointerId);
    if (touchPointerIds.size === 0) {
      pinchSession = false;
      ignoreTouchUntil = performance.now() + 120;
    }
    S._pinchTouchBlock = isTouchDrawSuppressed();
    if (block) e.stopImmediatePropagation();
  }, { capture: true });
  window.addEventListener("pointercancel", (e) => {
    if (e.pointerType !== "touch") return;
    touchPointerIds.delete(e.pointerId);
    if (touchPointerIds.size === 0 && !pinch) pinchSession = false;
  }, { capture: true });
  window.addEventListener("blur", () => {
    touchPointerIds.clear();
    ignoreTouchUntil = performance.now() + 250;
    resetPinchState();
  });

  let resizeTimer = 0;
  window.addEventListener("resize", () => {
    if (!S.pdf || !S.numPages) return;
    if (resizeTimer) clearTimeout(resizeTimer);
    resizeTimer = setTimeout(() => {
      resizeTimer = 0;
      if (pinch || commitRunning) return;
      handleFullRender({ resetScroll: false }).catch(() => {});
    }, 200);
  });

  return {
    setScale: (s, opts) => requestScale(s, opts),
    zoomByFactor,
    renderAll: handleFullRender,
    prewarmAround,
    invalidate,
    isTouchDrawSuppressed,
    getDebugInfo: () => ({
      viewScale: S.viewScale,
      committedScale: committedScale(),
      appliedK,
      previewTransform: viewer()?.style.transform || "",
      pinching: !!pinch,
      pageCount: S.pageObjs?.length || 0,
      renderedCount: (S.pageObjs || []).filter((o) => o.rendered).length,
      commitRunning,
    }),
    math: { clampScale, normalizeWheelDelta, isFineWheelDelta, wheelZoomFactor, touchMidAndDist, effectivePixelRatio },
  };
}
