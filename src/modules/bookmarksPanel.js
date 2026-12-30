// Real PDF outline (bookmark tree) panel with CRUD via backend commands.

export function initBookmarksPanel(ctx) {
  const { S, UI, invoke, setStatus, openModal, openConfirmModal } = ctx;
  S._outlineCache = [];
  let collapsed = new Set();
  let selectedId = "";

  async function loadOutline(silent = true) {
    if (!S.docId) { S._outlineCache = []; render(); return; }
    const docAt = S.docId;
    try {
      const res = await invoke("outline_get", { docId: S.docId });
      if (S.docId !== docAt) return;
      if (Array.isArray(res)) {
        S._outlineBridgeSupported = true;
        S._outlineCache = res;
        render();
      } else if (!silent) {
        render();
      }
    } catch {
      if (!silent) render();
      // Backend/mock without outline command: keep placeholder rendering in render().
    }
  }

  function scrollToPageSafe(p) {
    if (ctx.scrollToPage) ctx.scrollToPage(p);
    else {
      const w = document.querySelector(`.page-wrapper[data-page="${p}"]`);
      if (w) w.scrollIntoView({ behavior: "smooth", block: "start" });
    }
  }

  async function addTopBookmark() {
      if (!S.docId) { setStatus("请先打开 PDF"); return; }
      const r = await openModal({
        title: "新增书签",
        fields: [
          { key: "title", label: "书签标题", type: "text", value: `第 ${S.currentPage} 页`, required: true },
          { key: "page", label: "目标页码", type: "number", value: S.currentPage, min: 1, max: S.numPages || 99999, required: true },
        ],
      });
      if (!r || r.__extra || !r.title) return;
      await runOutlineCmd("pdf_outline_add", { docId: S.docId, title: String(r.title), page: Number(r.page) || 1, parentId: null }, "已添加书签");
  }
  UI.bookmarkActions = { addTop: addTopBookmark };

  function render() {
    const box = document.getElementById("bookmarks-list");
    if (!box) return;
    box.innerHTML = "";
    const tree = Array.isArray(S._outlineCache) ? S._outlineCache : [];
    if (!S.docId || (!tree.length && !box.dataset.bridgeReady)) {
      const empty = document.createElement("div");
      empty.className = "pempty bm-empty";
      empty.textContent = tree.length ? "" : (S._outlineBridgeSupported ? "暂无书签" : "书签（大纲）\n在「编辑 → 书签」按「标题@页码」批量添加");
      empty.style.whiteSpace = "pre-line";
      box.appendChild(empty);
    }

    const bar = document.createElement("div");
    bar.className = "bm-toolbar";
    const mkBtn = (label, title, fn) => {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "bm-tool-btn";
      b.textContent = label;
      b.title = title;
      b.onclick = (e) => { e.stopPropagation(); fn(); };
      bar.appendChild(b);
    };
    mkBtn("+ 新增", "在当前页新增顶级书签", addTopBookmark);
    mkBtn("子级", "为选中书签添加子书签", async () => {
      if (!selectedId) { setStatus("请先点击选中一个书签再添加子级"); return; }
      const r = await openModal({
        title: "新增子书签",
        fields: [{ key: "title", label: "书签标题", type: "text", required: true }],
      });
      if (!r || r.__extra || !r.title) return;
      await runOutlineCmd("pdf_outline_add", { docId: S.docId, title: String(r.title), page: S.currentPage, parentId: selectedId }, "已添加子书签");
    });
    mkBtn("重命名", "编辑选中书签标题与页码", async () => {
      const node = findNode(tree, selectedId);
      if (!node) { setStatus("请先选中一个书签"); return; }
      const r = await openModal({
        title: "编辑书签",
        fields: [
          { key: "title", label: "书签标题", type: "text", value: node.title, required: true },
          { key: "page", label: "目标页码", type: "number", value: node.page, min: 1, max: S.numPages || 99999 },
        ],
      });
      if (!r || r.__extra || !r.title) return;
      await runOutlineCmd("pdf_outline_update", { docId: S.docId, id: selectedId, title: String(r.title), page: Number(r.page) || node.page }, "书签已更新");
    });
    mkBtn("删除", "删除选中书签及其子书签", async () => {
      if (!selectedId) { setStatus("请先选中一个书签"); return; }
      const c = await openConfirmModal({
        title: "删除书签",
        message: "确定删除选中的书签（包含其子书签）吗？PDF 页面内容不受影响。",
        buttons: [{ label: "删除", value: "yes", primary: true }, { label: "取消", value: null }],
      });
      if (c !== "yes") return;
      await runOutlineCmd("pdf_outline_delete", { docId: S.docId, id: selectedId }, "书签已删除");
    });
    box.appendChild(bar);

    const listWrap = document.createElement("div");
    listWrap.className = "bm-tree";
    const build = (nodes, depth) => {
      for (const n of nodes) {
        const row = document.createElement("div");
        row.className = "bm-row" + (n.id === selectedId ? " selected" : "");
        row.dataset.bmId = n.id;
        row.style.paddingLeft = `${6 + depth * 14}px`;
        const toggle = document.createElement("span");
        toggle.className = "bm-twisty";
        toggle.textContent = n.children && n.children.length ? (collapsed.has(n.id) ? "▸" : "▾") : "";
        toggle.onclick = (e) => {
          e.stopPropagation();
          if (collapsed.has(n.id)) collapsed.delete(n.id); else collapsed.add(n.id);
          render();
        };
        const label = document.createElement("span");
        label.className = "bm-title";
        label.textContent = n.title || "（无标题）";
        label.style.fontWeight = n.bold ? "600" : "400";
        const pg = document.createElement("span");
        pg.className = "bm-page";
        pg.textContent = String(n.page || 1);
        row.appendChild(toggle);
        row.appendChild(label);
        row.appendChild(pg);
        row.onclick = () => {
          selectedId = n.id;
          row.parentElement.querySelectorAll(".bm-row.selected").forEach((el) => el.classList.remove("selected"));
          row.classList.add("selected");
          scrollToPageSafe(n.page || 1);
        };
        listWrap.appendChild(row);
        if (n.children && n.children.length && !collapsed.has(n.id)) build(n.children, depth + 1);
      }
    };
    build(tree, 0);
    box.appendChild(listWrap);
  }

  function findNode(nodes, id) {
    for (const n of nodes) {
      if (n.id === id) return n;
      const f = findNode(n.children || [], id);
      if (f) return f;
    }
    return null;
  }

  async function runOutlineCmd(cmd, args, okMsg) {
    try {
      const res = await invoke(cmd, args);
      if (res && res.base64 && ctx.refreshBytes) await ctx.refreshBytes(res.base64);
      await loadOutline();
      if (ctx.markDirty) ctx.markDirty(true);
      setStatus(okMsg);
    } catch (e) {
      setStatus("书签操作失败: " + e);
    }
  }

  UI.refreshBookmarksFromBackend = loadOutline;
  UI._renderBookmarksTree = () => { render(); if (S.docId) loadOutline(true); };

  // Load initial state on first open if needed.
  setTimeout(() => { if (S.docId) loadOutline(true); }, 0);
}
