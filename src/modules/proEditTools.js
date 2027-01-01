// M4: Inline true text replacement, image/vector object editing, advanced watermarks, Bates, true redaction.

import "../styles/proEdit.css";

function hexToRgb01(hex) {
  const h = String(hex || "").replace("#", "").trim();
  if (h.length >= 6) {
    return [parseInt(h.slice(0, 2), 16) / 255, parseInt(h.slice(2, 4), 16) / 255, parseInt(h.slice(4, 6), 16) / 255];
  }
  return [0.5, 0.5, 0.5];
}

function ptRectToCss(obj, rect) {
  const [x, y, w, h] = rect;
  const [vx1, vy1] = obj.viewport.convertToViewportPoint(x, y + h);
  const [vx2, vy2] = obj.viewport.convertToViewportPoint(x + w, y);
  const left = Math.min(vx1, vx2);
  const top = Math.min(vy1, vy2);
  return { left, top, w: Math.abs(vx2 - vx1), h: Math.abs(vy2 - vy1) };
}

export function initProEditTools(ctx) {
  const { S, UI, invoke, setStatus, openModal, openConfirmModal } = ctx;
  let textMode = false;
  let visualMode = false;
  let visualSeq = 0;
  let visualPage = 1;
  let visualItems = [];
  let selectedVisIndex = null;
  let bar = null;
  let textKeyHandler = null;

  const refreshBytes = (b64) => (ctx.refreshBytes ? ctx.refreshBytes(b64) : Promise.resolve());
  const markDirty = () => { if (ctx.markDirty) ctx.markDirty(true); };

  function cleanTextOverlays() {
    document.querySelectorAll(".true-edit-hit, .true-edit-box").forEach((el) => el.remove());
    if (textKeyHandler) {
      window.removeEventListener("keydown", textKeyHandler, true);
      textKeyHandler = null;
    }
    textMode = false;
    document.getElementById("btn-true-text-edit")?.classList.remove("active");
  }

  function cleanVisualOverlays() {
    visualSeq++;
    document.querySelectorAll(".obj-edit-layer").forEach((el) => el.remove());
    document.getElementById("object-edit-bar")?.remove();
    bar = null;
    visualMode = false;
    visualItems = [];
    selectedVisIndex = null;
    document.getElementById("btn-obj-select")?.classList.remove("active");
  }

  // ---------------------------------------------------------------- inline true text edit
  async function startTrueTextMode() {
    cleanTextOverlays();
    cleanVisualOverlays();
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    const pageNum = S.currentPage || 1;
    let items;
    try {
      items = await invoke("pdf_list_text_objects", { docId: S.docId, pageIndex: pageNum - 1 });
    } catch (e) {
      setStatus("读取页面文字对象失败: " + e);
      return;
    }
    if (!Array.isArray(items)) { setStatus("未获取到文字对象数据"); return; }
    const o = S.pageObjs.find((pg) => pg.pageNumber === pageNum);
    if (!o || !document.contains(o.wrapper)) { setStatus("当前页尚未渲染完成"); return; }
    textMode = true;
    document.getElementById("btn-true-text-edit")?.classList.add("active");
    setStatus(`原位改字模式（第 ${pageNum} 页）：点击蓝色虚线文字框直接修改，Enter/Ctrl+Enter 写入，Esc 退出`);

    for (const it of items) {
      if (!it.text || !it.text.trim()) continue;
      const p = ptRectToCss(o, it.rect);
      const hit = document.createElement("div");
      hit.className = "true-edit-hit";
      hit.dataset.textIndex = String(it.index);
      hit.style.left = `${p.left - 1}px`;
      hit.style.top = `${p.top - 1}px`;
      hit.style.width = `${Math.max(4, p.w + 2)}px`;
      hit.style.height = `${Math.max(8, p.h + 2)}px`;
      hit.title = `点击原位编辑：${it.text.slice(0, 40)}`;
      hit.onclick = (ev) => {
        ev.preventDefault();
        ev.stopPropagation();
        openInlineEditor(o, it, p);
      };
      o.wrapper.appendChild(hit);
    }
    if (!items.length) setStatus("当前页未检测到可编辑的文字对象");

    textKeyHandler = (e) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopImmediatePropagation();
        cleanTextOverlays();
        setStatus("已退出原位改字模式");
      }
    };
    window.addEventListener("keydown", textKeyHandler, true);
  }

  function openInlineEditor(o, it, p) {
    document.querySelectorAll(".true-edit-box").forEach((el) => el.remove());
    const box = document.createElement("div");
    box.className = "true-edit-box";
    box.style.left = `${Math.max(4, p.left - 2)}px`;
    box.style.top = `${Math.max(4, p.top - 6)}px`;
    box.style.width = `${Math.max(210, Math.min(420, p.w + 50))}px`;
    const ta = document.createElement("textarea");
    ta.className = "true-edit-ta";
    ta.value = it.text || "";
    ta.rows = Math.max(1, Math.min(8, (it.text || "").split("\n").length + 1));
    box.appendChild(ta);
    const barRow = document.createElement("div");
    barRow.className = "te-btn-row";
    const ok = document.createElement("button");
    ok.type = "button";
    ok.className = "office-primary-btn te-save";
    ok.textContent = "写入 (Enter)";
    const cancel = document.createElement("button");
    cancel.type = "button";
    cancel.className = "office-secondary-btn te-cancel";
    cancel.textContent = "取消";
    barRow.appendChild(ok);
    barRow.appendChild(cancel);
    box.appendChild(barRow);
    o.wrapper.appendChild(box);
    ta.focus();
    try { ta.select(); } catch {}

    const doSave = async () => {
      const newText = ta.value;
      if (newText === it.text) { cleanTextOverlays(); setStatus("文字未改动"); return; }
      cleanTextOverlays();
      try {
        setStatus("正在替换 PDF 内容流中的文字对象…");
        const b64 = await invoke("pdf_replace_text_objects", {
          docId: S.docId,
          pageIndex: (o.pageNumber || 1) - 1,
          indices: [it.index],
          text: newText,
          fontSize: null,
          color: null,
          wrapWidth: null,
        });
        await refreshBytes(b64);
        markDirty();
        setStatus("已原位替换文字（原文字对象已从内容流删除）");
      } catch (e) {
        setStatus("原位替换失败: " + e);
      }
    };
    ok.onclick = (ev) => { ev.stopPropagation(); doSave(); };
    cancel.onclick = (ev) => { ev.stopPropagation(); document.querySelectorAll(".true-edit-box").forEach((el) => el.remove()); };
    ta.onkeydown = (ev) => {
      ev.stopPropagation();
      if (ev.key === "Escape") {
        ev.preventDefault();
        document.querySelectorAll(".true-edit-box").forEach((el) => el.remove());
      } else if (ev.key === "Enter" && !ev.shiftKey && !ev.isComposing) {
        ev.preventDefault();
        doSave();
      }
    };
    box.onmousedown = (ev) => ev.stopPropagation();
  }

  // ---------------------------------------------------------------- object editing (image/path)
  async function loadVisualItems(pageNum) {
    const list = await invoke("pdf_list_visual_objects", { docId: S.docId, pageIndex: pageNum - 1 });
    return Array.isArray(list) ? list : [];
  }

  async function startVisualMode(keepPage, keepSelectIdx) {
    cleanTextOverlays();
    cleanVisualOverlays();
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    visualMode = true;
    const seq = ++visualSeq;
    visualPage = keepPage || S.currentPage || 1;
    document.getElementById("btn-obj-select")?.classList.add("active");
    try {
      const fetched = await loadVisualItems(visualPage);
      if (!visualMode || seq !== visualSeq) return;
      visualItems = fetched;
    } catch (e) {
      setStatus("读取图片/图形对象失败: " + e);
      cleanVisualOverlays();
      return;
    }
    const o = S.pageObjs.find((pg) => pg.pageNumber === visualPage);
    if (!o) { cleanVisualOverlays(); setStatus("当前页尚未渲染"); return; }
    const layer = document.createElement("div");
    layer.className = "obj-edit-layer";
    o.wrapper.appendChild(layer);
    for (const it of visualItems) {
      const p = ptRectToCss(o, it.rect);
      const el = document.createElement("div");
      el.className = `obj-edit-item ${it.objType === "image" ? "is-image" : "is-path"}`;
      el.dataset.objIndex = String(it.index);
      el.dataset.objType = it.objType;
      el.style.left = `${p.left}px`;
      el.style.top = `${p.top}px`;
      el.style.width = `${Math.max(4, p.w)}px`;
      el.style.height = `${Math.max(4, p.h)}px`;
      const tag = document.createElement("span");
      tag.className = "obj-tag";
      tag.textContent = `${it.objType === "image" ? "图" : "形"} #${it.index}`;
      el.appendChild(tag);
      el.onpointerdown = (ev) => {
        if (ev.button !== 0) return;
        ev.stopPropagation();
        ev.preventDefault();
        selectVisualItem(it.index);
        startObjDrag(ev, o, it, el);
      };
      layer.appendChild(el);
    }
    setStatus(`对象编辑模式（第 ${visualPage} 页）：拖拽对象移动位置，点选后用悬浮条替换/缩放/旋转/改色/删除；Esc 退出`);
    if (keepSelectIdx !== undefined && keepSelectIdx !== null) selectVisualItem(keepSelectIdx);
    else showBar(null);
    if (!visualItems.length) setStatus("当前页未检测到图片或矢量图形对象");
  }

  function selectVisualItem(idx) {
    selectedVisIndex = idx;
    document.querySelectorAll(".obj-edit-item").forEach((el) => el.classList.toggle("selected", Number(el.dataset.objIndex) === idx));
    const item = visualItems.find((x) => x.index === idx) || null;
    showBar(item);
  }

  function showBar(item) {
    if (!bar) {
      bar = document.createElement("div");
      bar.id = "object-edit-bar";
      document.body.appendChild(bar);
    }
    bar.innerHTML = "";
    bar.style.display = "flex";
    const addBtn = (id, label, fn, title) => {
      const b = document.createElement("button");
      b.type = "button";
      b.id = id;
      b.textContent = label;
      if (title) b.title = title;
      b.onclick = (e) => { e.stopPropagation(); fn(); };
      bar.appendChild(b);
      return b;
    };
    if (item) {
      if (item.objType === "image") {
        addBtn("ob-replace", "替换…", async () => {
          const path = await ctx.openDialog({ multiple: false, filters: [{ name: "图片", extensions: ["png", "jpg", "jpeg", "bmp", "webp"] }] });
          if (!path) return;
          try {
            const imgB64 = await invoke("read_file_base64", { path });
            const b64 = await invoke("pdf_replace_image_object", { docId: S.docId, pageIndex: visualPage - 1, objIndex: item.index, imageBase64: imgB64 });
            await refreshBytes(b64);
            markDirty();
            await startVisualMode(visualPage, item.index);
            setStatus("图片对象已替换");
          } catch (e) { setStatus("替换图片失败: " + e); }
        }, "选择新图片替换此图像对象");
        addBtn("ob-extract", "提取", async () => {
          const path = await ctx.saveDialog({ defaultPath: `image-${item.index}.png`, filters: [{ name: "PNG 图片", extensions: ["png"] }] });
          if (!path) return;
          try {
            const wh = await invoke("pdf_extract_image_object", { docId: S.docId, pageIndex: visualPage - 1, objIndex: item.index, savePath: path });
            setStatus(`已提取原图 → ${path.split(/[\\/]/).pop()}（${wh ? wh.join("×") : ""}）`);
          } catch (e) { setStatus("提取图片失败: " + e); }
        }, "导出该图像的原始像素为 PNG");
      } else {
        const clr = document.createElement("input");
        clr.type = "color";
        clr.id = "ob-recolor";
        clr.title = "修改填充与描边颜色";
        clr.value = "#" + item.strokeColor.map((v) => Math.round((v || 0) * 255).toString(16).padStart(2, "0")).join("");
        clr.onchange = () => {
          const c = hexToRgb01(clr.value);
          doVisCmd({ op: "recolor", fill: c, strokeColor: c }, "图形颜色已更新", item.index);
        };
        bar.appendChild(clr);
      }
      addBtn("ob-scale-up", "放大", () => doVisCmd({ op: "scale", scale: 1.25 }, "对象已放大", item.index));
      addBtn("ob-scale-down", "缩小", () => doVisCmd({ op: "scale", scale: 0.8 }, "对象已缩小", item.index));
      addBtn("ob-rotate", "旋转90°", () => doVisCmd({ op: "rotate", angleDeg: 90 }, "对象已旋转", item.index));
      addBtn("ob-del", "删除", async () => {
        await doVisCmd({ op: "delete" }, "页对象已删除", null);
      });
    } else {
      const tip = document.createElement("span");
      tip.className = "ob-hint";
      tip.textContent = item === null ? "点击图上蓝/绿框选择对象" : "";
      bar.appendChild(tip);
    }
    addBtn("ob-add-rect", "+ 画矩形", async () => {
      const r = await openModal({
        title: "在内容流绘制矩形",
        fields: [
          { key: "x", label: "X (pt)", type: "number", value: 100, span: 1 },
          { key: "y", label: "Y (pt)", type: "number", value: 500, span: 1 },
          { key: "w", label: "宽 (pt)", type: "number", value: 120, min: 1, span: 1 },
          { key: "h", label: "高 (pt)", type: "number", value: 60, min: 1, span: 1 },
        ],
      });
      if (!r || r.__extra) return;
      try {
        const b64 = await invoke("pdf_add_shape_rect", { docId: S.docId, pageIndex: visualPage - 1, rect: [Number(r.x), Number(r.y), Number(r.w), Number(r.h)], fill: [0.85, 0.93, 1.0], strokeColor: [0.1, 0.35, 0.85], strokeWidth: 1.5 });
        await refreshBytes(b64);
        markDirty();
        await startVisualMode(visualPage, null);
        setStatus("已绘制矢量矩形到页面内容流");
      } catch (e) { setStatus("绘制矩形失败: " + e); }
    });

    // Position bar near selected item (or viewport center).
    let tx = window.innerWidth * 0.4, ty = 210;
    const o = S.pageObjs.find((pg) => pg.pageNumber === visualPage);
    if (item && o) {
      const p = ptRectToCss(o, item.rect);
      const wr = o.wrapper.getBoundingClientRect();
      tx = wr.left + p.left;
      ty = wr.top + p.top - 40;
      if (ty < 175) ty = wr.top + p.top + p.h + 8;
    }
    bar.style.left = `${Math.max(10, Math.min(window.innerWidth - 420, tx))}px`;
    bar.style.top = `${Math.max(150, Math.min(window.innerHeight - 60, ty))}px`;
  }

  async function doVisCmd(cmdPart, okMsg, reselectIdx) {
    try {
      const cmd = { op: cmdPart.op || "move", dx: 0, dy: 0, scale: 1, scaleY: null, angleDeg: 0, fill: null, strokeColor: null, strokeWidth: null, ...cmdPart };
      const b64 = await invoke("pdf_edit_visual_object", { docId: S.docId, pageIndex: visualPage - 1, objIndex: cmdPart.objIndex ?? selectedVisIndex, cmd });
      await refreshBytes(b64);
      markDirty();
      if (cmd.op === "delete") await startVisualMode(visualPage, null);
      else await startVisualMode(visualPage, reselectIdx ?? null);
      setStatus(okMsg || "对象已更新");
    } catch (e) {
      setStatus("对象操作失败: " + e);
    }
  }

  function startObjDrag(e, o, it, el) {
    const startX = e.clientX, startY = e.clientY;
    let moved = false;
    const onMove = (ev) => {
      const dx = ev.clientX - startX, dy = ev.clientY - startY;
      if (Math.abs(dx) > 4 || Math.abs(dy) > 4) moved = true;
      if (moved) {
        el.classList.add("dragging");
        if (!el.dataset.origLeft) {
          el.dataset.origLeft = String(parseFloat(el.style.left) || 0);
          el.dataset.origTop = String(parseFloat(el.style.top) || 0);
        }
        el.style.left = `${Number(el.dataset.origLeft) + dx}px`;
        el.style.top = `${Number(el.dataset.origTop) + dy}px`;
      }
    };
    const cleanupDrag = () => {
      window.removeEventListener("pointermove", onMove, true);
      window.removeEventListener("pointerup", onUp, true);
      window.removeEventListener("pointercancel", onCancel, true);
    };
    const onCancel = () => {
      cleanupDrag();
      el.classList.remove("dragging");
      if (el.dataset.origLeft !== undefined) el.style.left = `${el.dataset.origLeft}px`;
      if (el.dataset.origTop !== undefined) el.style.top = `${el.dataset.origTop}px`;
    };
    const onUp = async (ev) => {
      cleanupDrag();
      if (!moved) return;
      // Affine delta via convertToPdfPoint: origin offset cancels out, no dependence on wrapper DOM rect.
      const [bx, by] = o.viewport.convertToPdfPoint(0, 0);
      const [tx, ty] = o.viewport.convertToPdfPoint(ev.clientX - startX, ev.clientY - startY);
      const dxPt = Math.round((tx - bx) * 100) / 100;
      const dyPt = Math.round((ty - by) * 100) / 100;
      await doVisCmd({ op: "move", dx: dxPt, dy: dyPt }, "对象已移动", it.index);
    };
    window.addEventListener("pointermove", onMove, true);
    window.addEventListener("pointerup", onUp, true);
    window.addEventListener("pointercancel", onCancel, true);
  }

  window.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && visualMode && !document.getElementById("text-modal")?.classList.contains("hidden")) {
      e.preventDefault();
      cleanVisualOverlays();
      setStatus("已退出对象编辑模式");
    }
  });

  // ---------------------------------------------------------------- advanced watermark, header/footer, Bates
  async function openAdvancedWatermark() {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    const r = await openModal({
      title: "高级中文水印",
      fields: [
        { key: "text", label: "水印文字", type: "text", value: "机密文件", required: true, span: 2 },
        { key: "fontSize", label: "字号 (pt)", type: "number", value: 48, min: 6, span: 1 },
        { key: "opacity", label: "不透明度 (0.05~1)", type: "number", value: 0.15, min: 0.05, max: 1, span: 1 },
        { key: "angleDeg", label: "倾斜角度（度）", type: "number", value: 45, span: 1 },
        { key: "color", label: "颜色", type: "color", value: "#808080", span: 1 },
        { key: "tile", label: "3×3 平铺多个水印", type: "checkbox", value: false },
        { key: "behind", label: "置于正文下层（衬底）", type: "checkbox", value: true },
      ],
    });
    if (!r || r.__extra || !r.text) return;
    try {
      const b64 = await invoke("watermark_advanced_cmd", {
        docId: S.docId,
        spec: { text: String(r.text), pages: [], fontSize: Number(r.fontSize) || 48, opacity: Number(r.opacity) || 0.15, angleDeg: Number(r.angleDeg) || 0, color: hexToRgb01(r.color || "#808080"), tile: !!r.tile, behind: !!r.behind },
      });
      await refreshBytes(b64);
      markDirty();
      setStatus("高级水印已添加（可撤销）");
    } catch (e) { setStatus("添加水印失败: " + e); }
  }

  async function openMacroHeaderFooter() {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    const fname = S.filePath ? String(S.filePath).split(/[\\/]/).pop() : "document.pdf";
    const r = await openModal({
      title: "页眉页脚（支持位置分段与宏变量）",
      fields: [
        { key: "header", label: "页眉（用 | 分隔左/中/右；宏 {page} {total} {date} {filename}）", type: "text", value: "|{filename}|{date}", span: 2, placeholder: "左 | 中 | 右" },
        { key: "footer", label: "页脚（留空时仅按勾选添加页码）", type: "text", value: "", span: 2 },
        { key: "pageNumbers", label: "添加页码（N / 总页数）", type: "checkbox", value: true },
      ],
      validate: (vals) => ((vals.header || "").trim() || (vals.footer || "").trim() || vals.pageNumbers) ? null : "页眉、页脚与页码至少填写一项",
    });
    if (!r || r.__extra) return;
    try {
      const b64 = await invoke("header_footer_v2_cmd", { docId: S.docId, header: String(r.header || ""), footer: String(r.footer || ""), pageNumbers: !!r.pageNumbers, filename: fname });
      await refreshBytes(b64);
      markDirty();
      setStatus("页眉页脚已写入");
    } catch (e) { setStatus("写入页眉页脚失败: " + e); }
  }

  async function openBatesDialog() {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    const r = await openModal({
      title: "Bates 法律文书连续编号",
      fields: [
        { key: "prefix", label: "前缀", type: "text", value: "DOC-", span: 1 },
        { key: "suffix", label: "后缀", type: "text", value: "", span: 1 },
        { key: "start", label: "起始编号", type: "number", value: 1, min: 0, span: 1 },
        { key: "digits", label: "补零位数", type: "number", value: 6, min: 1, max: 16, span: 1 },
        { key: "position", label: "位置", type: "select", value: "bottom-right", span: 2, options: [
          { value: "bottom-right", label: "右下角（法律文书标准）" },
          { value: "bottom-left", label: "左下角" },
          { value: "bottom-center", label: "底部居中" },
          { value: "top-right", label: "右上角" },
          { value: "top-center", label: "顶部居中" },
          { value: "top-left", label: "左上角" },
        ] },
        { key: "fontSize", label: "字号", type: "number", value: 10, min: 6, span: 2 },
      ],
    });
    if (!r || r.__extra) return;
    try {
      const b64 = await invoke("bates_numbering_cmd", { docId: S.docId, prefix: String(r.prefix || ""), suffix: String(r.suffix || ""), start: Math.max(0, Math.round(Number(r.start) || 0)), digits: Math.max(1, Math.round(Number(r.digits) || 6)), position: String(r.position || "bottom-right"), fontSize: Number(r.fontSize) || 10 });
      await refreshBytes(b64);
      markDirty();
      setStatus("Bates 连续编号已添加到全部页面");
    } catch (e) { setStatus("Bates 编号失败: " + e); }
  }

  // ---------------------------------------------------------------- true redaction flow
  async function runRedactPreview() {
    cleanTextOverlays();
    cleanVisualOverlays();
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    if (!ctx.pickRegion) { setStatus("框选组件不可用"); return; }
    const res = await ctx.pickRegion({
      title: "框选敏感区域（生成脱敏预览标记）",
      hint: "拖动框选敏感内容，可连续框选多处（限同页），确认后生成预览标记；尚未删除内容",
      mode: "rect",
      multi: true,
      showOk: true,
      okLabel: "生成预览标记",
    });
    if (!res || !res.rects || !res.rects.length) { setStatus("已取消脱敏预览标记"); return; }
    let lastB64 = null;
    let added = 0;
    for (const r of res.rects) {
      try {
        const out = await invoke("pdf_annot_add", {
          docId: S.docId,
          spec: { page: res.page, kind: "redact", rect: r, color: [0.85, 0.1, 0.1], opacity: 0.85, lineWidth: 1.5, text: "", title: "", fontSize: 12, points: [], quadRaw: [], inkPaths: [], inReplyTo: "", state: "", angleDeg: 0, style: "" },
        });
        if (out && out.base64) { lastB64 = out.base64; added++; }
      } catch (e) {
        setStatus("生成预览标记失败: " + e);
        return;
      }
    }
    if (lastB64) {
      await refreshBytes(lastB64);
      if (UI.refreshPdfAnnots) await UI.refreshPdfAnnots();
      if (ctx.redrawAll) ctx.redrawAll();
      markDirty();
      setStatus(`已生成 ${added} 处脱敏预览标记；确认无误后点「应用脱敏」执行不可逆清除`);
    }
  }

  async function runRedactApply() {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    let currentItems = [];
    try {
      const res = await invoke("get_pdf_annots", { docId: S.docId });
      if (Array.isArray(res)) currentItems = res;
    } catch {}
    const existingMarks = currentItems.filter((a) => a.subtype === "redact");
    const byPageExisting = new Map();
    for (const a of existingMarks) {
      if (!byPageExisting.has(a.page)) byPageExisting.set(a.page, []);
      byPageExisting.get(a.page).push(a.rect);
    }

    const modeRes = await openModal({
      title: "应用不可逆内容脱敏",
      fields: [
        { key: "mode", label: "脱敏来源", type: "select", span: 2, value: byPageExisting.size ? "existing" : "keyword", options: [
          { value: "existing", label: `应用当前脱敏预览标记（共 ${existingMarks.length} 处）` },
          { value: "keyword", label: "按关键词自动搜索全文并脱敏" },
          { value: "canvas", label: "先手动框选一批新区域" },
        ] },
        { key: "keywords", label: "关键词（多个用逗号分隔）", type: "text", span: 2, value: "", placeholder: "如：身份证号,机密编号,张三", visibleIf: (vals) => vals.mode === "keyword" },
        { key: "clearMeta", label: "清除文档标题/作者等元数据", type: "checkbox", value: true },
        { key: "removeOutline", label: "清除全部书签大纲", type: "checkbox", value: false },
        { key: "removeAttach", label: "清除嵌入文件附件", type: "checkbox", value: false },
      ],
      validate: (vals) => {
        if (vals.mode === "existing" && !byPageExisting.size) return "当前没有脱敏预览标记，请改用「按关键词」或「手动框选」";
        if (vals.mode === "keyword" && !String(vals.keywords || "").trim()) return "请输入要脱敏的关键词";
        return null;
      },
    });
    if (!modeRes || modeRes.__extra) return;

    let extraByPage = new Map();
    if (modeRes.mode === "canvas") {
      const picked = await ctx.pickRegion({ title: "框选要彻底脱敏的区域", mode: "rect", multi: true, showOk: true, okLabel: "下一步：确认脱敏" });
      if (!picked || !picked.rects || !picked.rects.length) { setStatus("已取消脱敏"); return; }
      extraByPage.set(picked.page, picked.rects.slice());
    }

    const confirmC = await openConfirmModal({
      title: "确认执行不可逆脱敏",
      message: "将从内容流中删除敏感文字、擦除重叠图像像素并覆盖黑块，同时按勾选项清理元数据/书签/附件。此操作一旦保存不可恢复（可先用「撤销」或另存副本保留备份）。",
      buttons: [{ label: "立即执行脱敏", value: "yes", primary: true }, { label: "取消", value: null }],
    });
    if (confirmC !== "yes") return;

    let pagesRects = [];
    if (modeRes.mode === "keyword") {
      const keywords = String(modeRes.keywords || "").split(/[,，]/).map((s) => s.trim()).filter(Boolean);
      try {
        pagesRects = await invoke("redact_keyword_rects", { docId: S.docId, keywords });
        if (!Array.isArray(pagesRects)) pagesRects = [];
      } catch (e) { setStatus("关键词检索失败: " + e); return; }
      if (!pagesRects.length) { setStatus("全文未找到这些关键词，未修改文档"); return; }
    } else {
      for (const [p, rects] of byPageExisting.entries()) pagesRects.push({ page: p, rects: rects.slice() });
      for (const [p, rects] of extraByPage.entries()) {
        const found = pagesRects.find((x) => x.page === p);
        if (found) found.rects.push(...rects);
        else pagesRects.push({ page: p, rects: rects.slice() });
      }
    }

    try {
      setStatus("正在执行不可逆内容脱敏（删除文本流 + 图像像素擦除）…");
      const rep = await invoke("pdf_apply_redaction", {
        docId: S.docId,
        pagesRects,
        opts: {
          sanitize: { clearMetadata: !!modeRes.clearMeta, removeOutline: !!modeRes.removeOutline, removeJavascript: true, removeAttachments: !!modeRes.removeAttach },
          fillColor: [0, 0, 0],
        },
      });
      if (rep && rep.base64) await refreshBytes(rep.base64);
      if (UI.refreshPdfAnnots) await UI.refreshPdfAnnots();
      if (ctx.redrawAll) ctx.redrawAll();
      markDirty();
      if (UI.showInfoBar) UI.showInfoBar("文档已执行内容级脱敏（不可逆），请记得「保存」或「另存为」写出文件。", { kind: "warn" });
      setStatus(`脱敏完成：移除 ${rep ? rep.removedTextObjects : 0} 个文字对象、擦除 ${rep ? rep.pixelErasedImages : 0} 处图像、清理 ${rep ? rep.removedAnnots : 0} 个批注`);
    } catch (e) {
      setStatus("应用脱敏失败: " + e);
    }
  }

  // Keep overlays clean across ribbon tab switches and modal dialogs.
  document.querySelectorAll(".rtab").forEach((tabBtn) => {
    tabBtn.addEventListener("click", () => {
      if ((textMode || visualMode) && tabBtn.dataset.tab !== "edit") {
        cleanTextOverlays();
        cleanVisualOverlays();
      }
    });
  });
  const tm = document.getElementById("text-modal");
  if (tm && typeof MutationObserver !== "undefined") {
    const syncBarVis = () => {
      const open = !tm.classList.contains("hidden");
      if (bar) bar.style.display = open ? "none" : "flex";
    };
    new MutationObserver(syncBarVis).observe(tm, { attributes: true, attributeFilter: ["class"] });
  }

  // Bind ribbon buttons
  const bind = (id, fn) => { const el = document.getElementById(id); if (el) el.onclick = fn; };
  bind("btn-true-text-edit", () => { if (textMode) { cleanTextOverlays(); setStatus("已退出原位改字模式"); } else startTrueTextMode(); });
  bind("btn-obj-select", () => { if (visualMode) { cleanVisualOverlays(); setStatus("已退出对象编辑模式"); } else startVisualMode(); });
  bind("btn-pro-watermark", openAdvancedWatermark);
  bind("btn-pro-hf", openMacroHeaderFooter);
  bind("btn-bates", openBatesDialog);
  bind("btn-redact-preview", runRedactPreview);
  bind("btn-redact-apply", runRedactApply);
}
