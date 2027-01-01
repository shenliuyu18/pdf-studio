// View-only modes: hand/pan tool (spacebar temporary), spread pages, view rotation, rulers/guides, loupe.

import "../styles/navPages.css";

export function initViewModes(ctx) {
  const { S, setStatus, UI } = ctx;
  S._handMode = false;
  S._viewRot = 0;
  S._spread = false;
  let rulersOn = false;
  let loupeOn = false;
  let loupeEl = null;
  let loupeCanvas = null;
  let rulerTop = null;
  let rulerLeft = null;
  const guides = [];

  function viewerWrap() { return document.getElementById("viewer-wrap"); }

  function applyHandMode(on) {
    S._handMode = !!on;
    document.getElementById("btn-view-hand")?.classList.toggle("active", S._handMode);
    const vw = viewerWrap();
    if (vw) vw.classList.toggle("hand-tool-on", S._handMode);
  }

  // Pan via pointer drag on viewer-wrap when hand mode active (or spacebar held).
  let panState = null;
  let spaceHeld = false;
  const vwInit = viewerWrap();
  if (vwInit) {
    vwInit.addEventListener("pointerdown", (e) => {
      if (e.button !== 0) return;
      if (e.pointerType === "touch") return;
      if (!(S._handMode || spaceHeld)) return;
      // Do not block form inputs / interactive controls when hand tool on? Hand tool intentionally grabs everywhere except inputs.
      if (e.target.closest("input, textarea, select, button, .form-fill-layer")) return;
      panState = { x: e.clientX, y: e.clientY, sl: vwInit.scrollLeft, st: vwInit.scrollTop };
      vwInit.classList.add("panning");
      e.preventDefault();
    });
    window.addEventListener("pointermove", (e) => {
      if (!panState) return;
      vwInit.scrollLeft = panState.sl - (e.clientX - panState.x);
      vwInit.scrollTop = panState.st - (e.clientY - panState.y);
    });
    window.addEventListener("pointerup", () => {
      if (!panState) return;
      panState = null;
      vwInit.classList.remove("panning");
    });
  }

  window.addEventListener("keydown", (e) => {
    if (e.code !== "Space" || e.repeat) return;
    const tag = (document.activeElement && document.activeElement.tagName) || "";
    const modalOpen = !document.getElementById("text-modal")?.classList.contains("hidden") || !document.getElementById("confirm-modal")?.classList.contains("hidden");
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || modalOpen) return;
    if (S.pdf && !spaceHeld) {
      spaceHeld = true;
      vwInit?.classList.add("space-pan-on");
      e.preventDefault();
    }
  });
  window.addEventListener("keyup", (e) => {
    if (e.code !== "Space" || !spaceHeld) return;
    spaceHeld = false;
    vwInit?.classList.remove("space-pan-on");
  });

  // View rotation: rotate whole page-wrapper rigidly (canvas + annot overlay rotate together).
  function applyRotToWrappers() {
    const deg = S._viewRot % 360;
    document.querySelectorAll("#viewer .page-wrapper").forEach((w) => {
      if (!deg) {
        w.style.transform = "";
        w.style.marginTop = "";
        w.style.marginBottom = "";
      } else {
        const rectH = w.offsetHeight || 792;
        const rectW = w.offsetWidth || 612;
        const visualH = deg % 180 === 0 ? rectH : rectW;
        w.style.transform = `rotate(${deg}deg)`;
        const extra = (visualH - rectH) / 2;
        w.style.marginTop = `${extra}px`;
        w.style.marginBottom = `${extra}px`;
      }
    });
    document.getElementById("btn-view-rot")?.classList.toggle("active", deg !== 0);
    try { updateRulers(); } catch {}
    const lbl = document.getElementById("btn-view-rot")?.querySelector("span");
    if (lbl) lbl.textContent = deg ? `旋转${deg}°` : "旋转视图";
  }

  document.getElementById("viewer") && new MutationObserver(() => { requestAnimationFrame(applyRotToWrappers); })
    .observe(document.getElementById("viewer"), { childList: true });

  // Rulers + guides
  function buildRulers() {
    const wrap = viewerWrap();
    if (!wrap || rulerTop) return;
    rulerTop = document.createElement("canvas");
    rulerTop.id = "ruler-top";
    rulerLeft = document.createElement("canvas");
    rulerLeft.id = "ruler-left";
    wrap.appendChild(rulerTop);
    wrap.appendChild(rulerLeft);
    drawRulers();
    rulerTop.onclick = (e) => {
      const r = wrap.getBoundingClientRect();
      addGuide("h", e.clientY - r.top, r);
    };
    rulerLeft.onclick = (e) => {
      const r = wrap.getBoundingClientRect();
      addGuide("v", e.clientX - r.left, r);
    };
  }

  window.addEventListener("resize", () => { if (rulersOn) drawRulers(); });

  function drawRulers() {
    if (!rulersOn || !rulerTop || !rulerLeft) return;
    const wrap = viewerWrap();
    if (!wrap) return;
    const wr = wrap.getBoundingClientRect();
    rulerTop.style.top = `${wr.top}px`;
    rulerTop.style.left = `${wr.left + 20}px`;
    rulerLeft.style.top = `${wr.top + 20}px`;
    rulerLeft.style.left = `${wr.left}px`;
    const w = wrap.clientWidth - 20, h = wrap.clientHeight - 20;
    rulerTop.width = w; rulerTop.height = 20;
    rulerLeft.width = 20; rulerLeft.height = h;
    const scale = S.viewScale || 1;
    const firstW = document.querySelector("#viewer .page-wrapper");
    const pr = firstW ? firstW.getBoundingClientRect() : null;
    const pageLeftLocal = pr ? pr.left - (wr.left + 20) : 28;
    const c2 = rulerTop.getContext("2d");
    c2.fillStyle = "#f4f5f7"; c2.fillRect(0, 0, w, 20);
    c2.fillStyle = "#555"; c2.font = "9px Segoe UI";
    for (let x = 0; x < w; x += 20) {
      const docPt = (x - pageLeftLocal) / scale;
      c2.fillRect(x, 13, 1, 7);
      if (x % 100 === 0) c2.fillText(Math.round(docPt).toString(), x + 2, 11);
    }
    const c1 = rulerLeft.getContext("2d");
    c1.fillStyle = "#f4f5f7"; c1.fillRect(0, 0, 20, h);
    c1.fillStyle = "#555";
    for (let y = 0; y < h; y += 20) c1.fillRect(13, y, 7, 1);
  }

  function addGuide(dir, posOffset, wr) {
    const g = document.createElement("div");
    g.className = `viewer-guide guide-${dir}`;
    if (dir === "h") {
      const off = Math.min(Math.max(36, posOffset) + (guides.length % 5) * 16, wr.height - 40);
      g.style.top = `${wr.top + off}px`;
      g.style.left = `${wr.left + 20}px`;
      g.style.width = `${wr.width - 20}px`;
    } else {
      const off = Math.min(Math.max(40, posOffset) + (guides.length % 5) * 16, wr.width - 40);
      g.style.left = `${wr.left + off}px`;
      g.style.top = `${wr.top + 20}px`;
      g.style.height = `${wr.height - 20}px`;
    }
    g.title = "参考线（双击删除）";
    g.ondblclick = (ev) => { ev.stopPropagation(); g.remove(); const i = guides.indexOf(g); if (i >= 0) guides.splice(i, 1); };
    document.body.appendChild(g);
    guides.push(g);
  }

  function toggleRulers() {
    rulersOn = !rulersOn;
    document.getElementById("btn-rulers")?.classList.toggle("active", rulersOn);
    if (rulersOn) buildRulers();
    else {
      rulerTop?.remove(); rulerLeft?.remove();
      rulerTop = rulerLeft = null;
      guides.splice(0).forEach((g) => g.remove());
    }
    setStatus(rulersOn ? "标尺已开启（点击标尺添加蓝色参考线，双击参考线删除）" : "标尺已关闭");
  }

  function toggleLoupe() {
    loupeOn = !loupeOn;
    document.getElementById("btn-loupe")?.classList.toggle("active", loupeOn);
    if (loupeOn && !loupeEl) {
      loupeEl = document.createElement("div");
      loupeEl.id = "view-loupe";
      loupeCanvas = document.createElement("canvas");
      loupeCanvas.width = 170; loupeCanvas.height = 170;
      loupeEl.appendChild(loupeCanvas);
      document.body.appendChild(loupeEl);
      document.addEventListener("pointermove", onLoupeMove, true);
    } else if (!loupeOn && loupeEl) {
      loupeEl.style.display = "none";
    }
    setStatus(loupeOn ? "局部放大镜已开启：移动鼠标到页面上查看 2.5× 局部细节" : "局部放大镜已关闭");
  }

  function onLoupeMove(e) {
    if (!loupeOn || !loupeEl || !loupeCanvas) return;
    const targetCanvas = e.target?.closest?.(".page-wrapper")?.querySelector(".page-canvas");
    if (!targetCanvas) { loupeEl.style.display = "none"; return; }
    const r = targetCanvas.getBoundingClientRect();
    const lx = (e.clientX - r.left) / r.width * targetCanvas.width;
    const ly = (e.clientY - r.top) / r.height * targetCanvas.height;
    const sw = 70, sh = 70;
    const ctx = loupeCanvas.getContext("2d");
    ctx.fillStyle = "#ffffff"; ctx.fillRect(0, 0, 170, 170);
    try {
      ctx.drawImage(targetCanvas, lx - sw / 2, ly - sh / 2, sw, sh, 0, 0, 170, 170);
    } catch {}
    loupeEl.style.display = "block";
    loupeEl.style.left = `${Math.min(window.innerWidth - 190, e.clientX + 24)}px`;
    loupeEl.style.top = `${Math.min(window.innerHeight - 190, e.clientY + 20)}px`;
  }

    viewerWrap()?.addEventListener("scroll", () => { if (rulersOn) drawRulers(); }, { passive: true });

  const _b_btn_view_hand = document.getElementById("btn-view-hand");
  if (_b_btn_view_hand) _b_btn_view_hand.onclick = () => {
    applyHandMode(!S._handMode);
    setStatus(S._handMode ? "抓手模式已开启（按住鼠标左键拖动页面平移，空格键也可临时抓手）" : "抓手模式已关闭");
  };
  const _b_btn_view_spread = document.getElementById("btn-view-spread");
  if (_b_btn_view_spread) _b_btn_view_spread.onclick = () => {
    S._spread = !S._spread;
    const viewer = document.getElementById("viewer");
    if (viewer) {
      viewer.classList.toggle("spread", S._spread);
      if (S._spread) viewer.classList.remove("single");
    }
    document.getElementById("btn-view-spread")?.classList.toggle("active", S._spread);
    setStatus(S._spread ? "对开双页视图已开启" : "已恢复连续单栏视图");
  };
  const _b_btn_view_rot = document.getElementById("btn-view-rot");
  if (_b_btn_view_rot) _b_btn_view_rot.onclick = () => {
    S._viewRot = (S._viewRot + 90) % 360;
    applyRotToWrappers();
    setStatus(S._viewRot ? `视图已临时旋转 ${S._viewRot}°（不影响 PDF 文件本身方向）` : "视图已恢复 0°");
  };
  const _b_btn_rulers = document.getElementById("btn-rulers");
  if (_b_btn_rulers) _b_btn_rulers.onclick = toggleRulers;
  const _b_btn_loupe = document.getElementById("btn-loupe");
  if (_b_btn_loupe) _b_btn_loupe.onclick = toggleLoupe;

  // Expose for tests via read-only debug
  S._viewModesState = () => ({ hand: S._handMode, spread: S._spread, rot: S._viewRot, rulers: rulersOn, loupe: loupeOn });
  UI.applyViewRotation = applyRotToWrappers;
}
