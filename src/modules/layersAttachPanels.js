import "../styles/navPages.css";
// Left sidebar panels: OCG layers visibility toggles and embedded file attachments.

export function initLayersAttachPanels(ctx) {
  const { S, UI, invoke, setStatus, openConfirmModal } = ctx;
  let selectedAttachIdx = -1;
  let selectedAttachList = [];

  const refreshBytes = (b64) => (ctx.refreshBytes ? ctx.refreshBytes(b64) : Promise.resolve());
  const markDirty = () => { if (ctx.markDirty) ctx.markDirty(true); };

  async function refreshLayers() {
    const box = document.getElementById("layers-list");
    if (!box) return;
    box.innerHTML = "";
    const bar = document.createElement("div");
    bar.className = "bm-toolbar";
    const input = document.createElement("input");
    input.type = "text";
    input.className = "layer-name-input";
    input.id = "layer-new-name";
    input.placeholder = "新图层名称";
    const addBtn = document.createElement("button");
    addBtn.type = "button";
    addBtn.id = "layers-new-btn";
    addBtn.className = "bm-tool-btn";
    addBtn.textContent = "新建";
    addBtn.onclick = async () => {
      if (!S.docId) { setStatus("请先打开 PDF"); return; }
      const name = input.value.trim() || `图层 ${Date.now() % 1000}`;
      try {
        const b64 = await invoke("pdf_create_ocg_cmd", { docId: S.docId, name, visible: true });
        if (b64) { await refreshBytes(b64); markDirty(); }
        await refreshLayers();
        setStatus(`已创建图层「${name}」`);
      } catch (e) { setStatus("新建图层失败: " + e); }
    };
    bar.appendChild(input);
    bar.appendChild(addBtn);
    box.appendChild(bar);

    if (!S.docId) {
      const e = document.createElement("div");
      e.className = "pempty";
      e.textContent = "打开文档后可查看和切换 PDF 图层 (OCG)";
      box.appendChild(e);
      return;
    }
    let layers = [];
    try {
      const res = await invoke("pdf_list_ocgs", { docId: S.docId });
      if (Array.isArray(res)) layers = res;
    } catch {
      const e = document.createElement("div");
      e.className = "pempty";
      e.textContent = "当前环境暂不支持读取图层列表";
      box.appendChild(e);
      return;
    }
    if (!layers.length) {
      const e = document.createElement("div");
      e.className = "pempty";
      e.textContent = "文档暂无图层（可在上方新建图层）";
      box.appendChild(e);
      return;
    }
    for (const l of layers) {
      const row = document.createElement("label");
      row.className = "layer-row";
      row.dataset.layerId = l.id;
      const cb = document.createElement("input");
      cb.type = "checkbox";
      cb.className = "layer-toggle";
      cb.dataset.layerId = l.id;
      cb.checked = !!l.visible;
      cb.onchange = async () => {
        try {
          const b64 = await invoke("pdf_set_ocg_visibility", { docId: S.docId, id: l.id, visible: cb.checked });
          if (b64) { await refreshBytes(b64); markDirty(); }
          setStatus(cb.checked ? `已显示图层「${l.name}」` : `已隐藏图层「${l.name}」`);
        } catch (e) {
          cb.checked = !cb.checked;
          setStatus("切换图层失败: " + e);
        }
      };
      const txt = document.createElement("span");
      txt.textContent = l.name || l.id;
      row.appendChild(cb);
      row.appendChild(txt);
      box.appendChild(row);
    }
  }

  function fmtBytes(n) {
    if (n < 1024) return `${n} B`;
    if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
    return `${(n / 1048576).toFixed(2)} MB`;
  }

  async function refreshAttach() {
    selectedAttachIdx = -1;
    const box = document.getElementById("attach-list");
    if (!box) return;
    box.innerHTML = "";
    const bar = document.createElement("div");
    bar.className = "bm-toolbar";
    const mk = (id, label, fn, tip) => {
      const b = document.createElement("button");
      b.type = "button";
      b.id = id;
      b.className = "bm-tool-btn";
      b.textContent = label;
      if (tip) b.title = tip;
      b.onclick = (e) => { e.stopPropagation(); fn(); };
      bar.appendChild(b);
    };
    mk("attach-add-btn", "添加", async () => {
      if (!S.docId) { setStatus("请先打开 PDF"); return; }
      const paths = await ctx.openDialog({ multiple: true });
      const list = Array.isArray(paths) ? paths.filter(Boolean) : (paths ? [paths] : []);
      if (!list.length) return;
      try {
        const b64 = await invoke("pdf_add_attachments_cmd", { docId: S.docId, paths: list });
        if (b64) { await refreshBytes(b64); markDirty(); }
        await refreshAttach();
        setStatus(`已添加 ${list.length} 个附件到 PDF 文档`);
      } catch (e) { setStatus("添加附件失败: " + e); }
    }, "选择本地文件嵌入为 PDF 附件（可多选）");
    mk("attach-save-btn", "另存", saveSelectedAttach, "将选中的附件另存到本地路径");
    mk("attach-open-btn", "打开", openSelectedAttach, "提取选中附件并用系统默认程序打开");
    mk("attach-del-btn", "删除", async () => {
      if (!S.docId || selectedAttachIdx < 0) { setStatus("请先选中一个附件"); return; }
      const c = await openConfirmModal({ title: "删除附件", message: `确定删除附件「${selectedAttachList[selectedAttachIdx]?.name || ""}」吗？`, buttons: [{ label: "删除", value: "yes", primary: true }, { label: "取消", value: null }] });
      if (c !== "yes") return;
      try {
        const b64 = await invoke("pdf_delete_attachment", { docId: S.docId, index: selectedAttachIdx });
        selectedAttachIdx = -1;
        if (b64) { await refreshBytes(b64); markDirty(); }
        await refreshAttach();
        setStatus("附件已删除");
      } catch (e) { setStatus("删除附件失败: " + e); }
    });
    box.appendChild(bar);

    if (!S.docId) {
      const e = document.createElement("div");
      e.className = "pempty";
      e.textContent = "打开文档后可管理内嵌附件";
      box.appendChild(e);
      return;
    }
    let list = [];
    try {
      const res = await invoke("pdf_list_attachments", { docId: S.docId });
      if (Array.isArray(res)) list = res;
    } catch {
      const e = document.createElement("div");
      e.className = "pempty";
      e.textContent = "当前环境不支持读取附件列表";
      box.appendChild(e);
      return;
    }
    selectedAttachList = list;
    if (!list.length) {
      const e = document.createElement("div");
      e.className = "pempty";
      e.textContent = "暂无内嵌附件";
      box.appendChild(e);
      return;
    }
    for (const a of list) {
      const row = document.createElement("div");
      row.className = "attach-row" + (a.index === selectedAttachIdx ? " selected" : "");
      row.dataset.attachIndex = String(a.index);
      const name = document.createElement("div");
      name.className = "attach-name";
      name.textContent = `${a.name}`;
      const meta = document.createElement("div");
      meta.className = "attach-meta";
      meta.textContent = `${fmtBytes(Number(a.size) || 0)}${a.description ? " · " + a.description : ""}`;
      row.appendChild(name);
      row.appendChild(meta);
      row.onclick = () => {
        selectedAttachIdx = a.index;
        box.querySelectorAll(".attach-row").forEach((r) => r.classList.toggle("selected", Number(r.dataset.attachIndex) === a.index));
      };
      row.ondblclick = () => { selectedAttachIdx = a.index; saveSelectedAttach(); };
      box.appendChild(row);
    }
  }

  async function saveSelectedAttach() {
    if (!S.docId || selectedAttachIdx < 0) { setStatus("请先选中一个附件"); return; }
    const item = selectedAttachList[selectedAttachIdx];
    const path = await ctx.saveDialog({ defaultPath: item?.name || "attachment.bin" });
    if (!path) return;
    try {
      const n = await invoke("pdf_extract_attachment_to", { docId: S.docId, index: selectedAttachIdx, savePath: path });
      setStatus(`附件已另存 → ${path.split(/[\\/]/).pop()}（${n} 字节）`);
    } catch (e) { setStatus("另存附件失败: " + e); }
  }

  async function openSelectedAttach() {
    if (!S.docId || selectedAttachIdx < 0) { setStatus("请先选中一个附件"); return; }
    try {
      setStatus("正在提取并用系统默认程序打开附件…");
      const p = await invoke("pdf_open_attachment_external", { docId: S.docId, index: selectedAttachIdx });
      setStatus("已调用系统默认程序打开附件" + (p ? `：${String(p).split(/[\\/]/).pop()}` : ""));
    } catch (e) { setStatus("打开附件失败: " + e); }
  }

  UI.refreshLayersPanel = refreshLayers;
  UI.refreshAttachPanel = refreshAttach;
}
