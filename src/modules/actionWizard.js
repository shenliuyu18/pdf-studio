import "../styles/actionWizard.css";

// M10 Action Wizard (动作向导): visual step editor (22 real steps from backend catalog), JSON import/export with secret
// scrubbing on backend, multi-file/folder background runner with pause/resume/stop, fault-tolerance log and CSV export.

export function initActionWizard(ctx) {
  const { S, UI, invoke, setStatus, openModal, openConfirmModal, openDialog, saveDialog } = ctx;
  const $ = (id) => document.getElementById(id);

  function el(tag, cls, text) {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text !== undefined) e.textContent = text;
    return e;
  }

  let catalog = [];
  let catalogByKind = {};
  let plan = { name: "自定义批处理动作", steps: [], outputSuffix: "_已处理" };
  let selectedIdx = -1;
  let selectedFiles = [];
  let outDir = "";
  let jobId = null;
  let pollTimer = null;
  let modalBuilt = false;

  const PRESETS = [
    {
      name: "归档前 OCR + 压缩 + PDF/A 规则预处理",
      steps: [
        { kind: "ocr", params: { lang: "chi_sim+eng", dpi: 220, skip_text: true } },
        { kind: "optimize", params: { max_dim_px: 1800, jpeg_quality: 80, grayscale: false } },
        { kind: "pdfa_prepare", params: { title: "归档文档" } },
      ],
    },
    {
      name: "合同审核：Bates 编号 + 机密水印 + 页脚页码 + 压平",
      steps: [
        { kind: "bates", params: { prefix: "HT-2026-", digits: 6, position: "bottom-right" } },
        { kind: "watermark", params: { text: "合同审核专用", opacity: 0.15, angle_deg: -30, tile: false, behind: true } },
        { kind: "header_footer", params: { header: "", footer: "|机密合同|第 {page} / {total} 页", page_numbers: true } },
        { kind: "flatten_annots", params: {} },
      ],
    },
    {
      name: "敏感信息清理：关键词真脱敏 + 清除元数据/JS",
      steps: [
        { kind: "redact_keywords", params: { keywords: "机密, 保密" } },
        { kind: "sanitize", params: { clear_metadata: true, remove_outline: false, remove_javascript: true, remove_attachments: false } },
      ],
    },
    {
      name: "权限重置：移除旧密码 → 重新 AES 加密加权限",
      steps: [
        { kind: "remove_password", params: { password: "" } },
        { kind: "encrypt", params: { user_password: "", owner_password: "", allow_print: true, allow_copy: false } },
      ],
    },
    {
      name: "工程出图：统一 A4 纸张 + 旋转横向页 + 导出页面图",
      steps: [
        { kind: "resize_pages", params: { preset: "595x842", aspect_fit: true } },
        { kind: "export_images", params: { dpi: 120 } },
      ],
    },
  ];

  function defaultParamsForKind(kind) {
    const c = catalogByKind[kind];
    const params = {};
    if (c && Array.isArray(c.params)) {
      for (const p of c.params) params[p.key] = p.default;
    }
    return params;
  }

  function addStep(kind) {
    plan.steps.push({ id: `s_${Date.now()}_${Math.floor(Math.random() * 999)}`, kind, enabled: true, params: defaultParamsForKind(kind) });
    selectedIdx = plan.steps.length - 1;
    renderSteps();
    renderParamEditor();
  }

  function stepSummary(s) {
    const parts = [];
    const p = s.params || {};
    if (p.text) parts.push(String(p.text).slice(0, 18));
    if (p.keywords) parts.push("词：" + String(p.keywords).slice(0, 16));
    if (p.preset) parts.push(p.preset);
    if (p.delta) parts.push(`${p.delta}°`);
    return parts.join(" · ") || "默认参数";
  }

  function renderSteps() {
    const box = $("aw-steps");
    if (!box) return;
    box.innerHTML = "";
    if (!plan.steps.length) {
      box.appendChild(el("div", "psm-note", "尚未添加步骤。在上方下拉框选择工具类型并点击「添加步骤」，或从右上角加载内置预设模板。"));
      return;
    }
    plan.steps.forEach((s, idx) => {
      const info = catalogByKind[s.kind];
      const card = el("div", `aw-step-card ${idx === selectedIdx ? "selected" : ""} ${s.enabled ? "" : "disabled-step"}`.trim());
      card.dataset.awIdx = String(idx);
      const head = el("div", "aw-step-head");
      head.appendChild(el("span", "", `${idx + 1}. ${info ? info.label : s.kind}`));
      head.appendChild(el("span", "", s.enabled ? "已启用" : "已停用"));
      card.appendChild(head);
      card.appendChild(el("div", "aw-step-summary", stepSummary(s)));
      card.onclick = () => { selectedIdx = idx; renderSteps(); renderParamEditor(); };
      box.appendChild(card);
    });
  }

  function renderParamEditor() {
    const box = $("aw-params");
    if (!box) return;
    box.innerHTML = "";
    if (selectedIdx < 0 || selectedIdx >= plan.steps.length) {
      box.appendChild(el("div", "psm-note", "点击左侧任意步骤卡片即可在此编辑该步骤的参数。"));
      return;
    }
    const s = plan.steps[selectedIdx];
    const info = catalogByKind[s.kind];
    const head = el("div", "awm-toolbar");
    head.style.justifyContent = "space-between";
    head.appendChild(el("strong", "", info ? info.label : s.kind));

    const ctrls = el("div", "psm-inline");
    const bToggle = el("button", "awm-btn", s.enabled ? "停用步骤" : "启用步骤"); bToggle.type = "button";
    bToggle.onclick = () => { s.enabled = !s.enabled; renderSteps(); renderParamEditor(); };
    const bUp = el("button", "awm-btn", "上移"); bUp.type = "button"; bUp.id = "aw-step-up";
    bUp.onclick = () => {
      if (selectedIdx <= 0) return;
      const [item] = plan.steps.splice(selectedIdx, 1);
      plan.steps.splice(selectedIdx - 1, 0, item);
      selectedIdx -= 1;
      renderSteps(); renderParamEditor();
    };
    const bDown = el("button", "awm-btn", "下移"); bDown.type = "button"; bDown.id = "aw-step-down";
    bDown.onclick = () => {
      if (selectedIdx >= plan.steps.length - 1) return;
      const [item] = plan.steps.splice(selectedIdx, 1);
      plan.steps.splice(selectedIdx + 1, 0, item);
      selectedIdx += 1;
      renderSteps(); renderParamEditor();
    };
    const bDel = el("button", "awm-btn", "删除步骤"); bDel.type = "button"; bDel.id = "aw-step-del";
    bDel.onclick = () => {
      plan.steps.splice(selectedIdx, 1);
      selectedIdx = Math.min(selectedIdx, plan.steps.length - 1);
      renderSteps(); renderParamEditor();
    };
    ctrls.appendChild(bToggle); ctrls.appendChild(bUp); ctrls.appendChild(bDown); ctrls.appendChild(bDel);
    head.appendChild(ctrls);
    box.appendChild(head);

    for (const ps of info?.params || []) {
      const row = el("div", "aw-param-row");
      row.appendChild(el("label", "", ps.label));
      let input;
      if (ps.kind === "select") {
        input = el("select");
        for (const [val, label] of ps.options || []) {
          const o = el("option", "", label); o.value = val; input.appendChild(o);
        }
        input.value = String(s.params[ps.key] ?? ps.default);
        input.onchange = () => { s.params[ps.key] = input.value; renderSteps(); };
      } else if (ps.kind === "checkbox") {
        input = el("input"); input.type = "checkbox";
        input.checked = !!s.params[ps.key];
        input.onchange = () => { s.params[ps.key] = input.checked; renderSteps(); };
      } else {
        input = el("input");
        input.type = ps.kind === "password" ? "password" : (ps.kind === "number" ? "number" : "text");
        input.value = s.params[ps.key] !== undefined && s.params[ps.key] !== null ? String(s.params[ps.key]) : "";
        input.oninput = () => {
          s.params[ps.key] = input.type === "number" ? Number(input.value) : input.value;
          renderSteps();
        };
      }
      input.dataset.awParamKey = ps.key;
      row.appendChild(input);
      box.appendChild(row);
    }
    box.appendChild(el("div", "psm-note", info?.description || ""));
  }

  function renderFileList() {
    const box = $("aw-files-list");
    if (!box) return;
    box.textContent = selectedFiles.length ? `已选择 ${selectedFiles.length} 个输入文件：${selectedFiles.slice(0, 3).map((p) => p.split(/[\\/]/).pop()).join("、")}${selectedFiles.length > 3 ? " …" : ""}` : "尚未选择输入文件（可多选文件或选择一个文件夹内的全部 PDF/OFD）。";
    $("aw-outdir-label").textContent = outDir ? `输出目录：${outDir}` : "输出目录：未选择";
  }

  async function startOrTogglePoll() {
    stopPoll();
    pollTimer = setInterval(pollStatus, 450);
  }

  function stopPoll() {
    if (pollTimer) { clearInterval(pollTimer); pollTimer = null; }
  }

  async function pollStatus() {
    if (!jobId) { stopPoll(); return; }
    try {
      const st = await invoke("aw_batch_status", { jobId });
      renderJobStatus(st);
      if (st.state !== "running" && st.state !== "paused") {
        stopPoll();
        setStatus(`批处理结束：成功 ${st.succeededCount} 个，失败 ${st.failedCount} 个（CSV 日志已生成）`);
      }
    } catch {
      stopPoll();
    }
  }

  function renderJobStatus(st) {
    const fill = $("aw-progress-fill");
    if (fill) fill.style.width = st.totalFiles > 0 ? `${Math.round((st.doneFiles / st.totalFiles) * 100)}%` : "0%";
    const lbl = $("aw-progress-label");
    if (lbl) lbl.textContent = `状态：${st.state} · 已完成 ${st.doneFiles}/${st.totalFiles}（成功 ${st.succeededCount}，失败 ${st.failedCount}）${st.currentFile ? " · 当前：" + st.currentFile.split(/[\\/]/).pop() : ""}`;
    const log = $("aw-run-log");
    if (log) {
      log.innerHTML = "";
      for (const o of st.outcomes.slice(-60)) {
        const row = el("div", `aw-log-row ${o.status === "ok" ? "aw-log-ok" : "aw-log-err"}`, `${o.status === "ok" ? "[成功]" : "[失败]"} ${o.inputPath.split(/[\\/]/).pop()} — ${o.message}`);
        log.appendChild(row);
      }
    }
    $("aw-export-csv-btn").disabled = !(st.outcomes && st.outcomes.length);
    $("aw-pause-btn").textContent = st.state === "paused" ? "继续执行" : "暂停（当前文件后）";
  }

  async function runBatch() {
    if (!plan.steps.length) { setStatus("请先添加至少一个动作步骤"); return; }
    if (!selectedFiles.length) { setStatus("请先选择要批量处理的输入文件或文件夹"); return; }
    if (!outDir) { setStatus("请先选择输出目录（默认不覆盖原文件）"); return; }
    if (plan.steps.some((s) => s.kind === "encrypt") || $("aw-runtime-pw").value) {
      // runtime password provided via input
    }
    const overwriteOrig = $("aw-overwrite-orig").checked;
    if (overwriteOrig) {
      const c = await openConfirmModal({
        title: "确认覆盖原文件",
        message: "您勾选了覆盖原文件。批量处理会直接替换输入 PDF（仅处理成功后原子替换）。是否确认？",
        buttons: [{ label: "确认覆盖", value: "yes", primary: true }, { label: "取消", value: "no" }],
      });
      if (c !== "yes") { $("aw-overwrite-orig").checked = false; return; }
    }
    try {
      plan.outputSuffix = $("aw-suffix").value || "_已处理";
      const rp = $("aw-runtime-pw").value || null;
      jobId = await invoke("aw_batch_start", {
        plan: JSON.parse(JSON.stringify(plan)),
        files: selectedFiles.slice(),
        outDir,
        outputSuffix: plan.outputSuffix,
        overwriteOriginal: overwriteOrig,
        runtimePassword: rp,
      });
      $("aw-runtime-pw").value = "";
      setStatus(`动作批处理已启动（任务 #${jobId}，共 ${selectedFiles.length} 个文件）`);
      $("aw-export-csv-btn").disabled = true;
      await startOrTogglePoll();
    } catch (e) {
      setStatus("启动动作批处理失败：" + e);
    }
  }

  function buildModal() {
    if (modalBuilt) return;
    const m = el("div", "awm-modal hidden");
    m.id = "action-wizard-modal";
    const card = el("div", "awm-card");
    card.setAttribute("role", "dialog");

    const head = el("div", "awm-head");
    head.appendChild(el("span", "", "动作向导（Action Wizard）— 多步骤可保存动作与批量执行"));
    const closeB = el("button", "psm-close-x", "×"); closeB.type = "button"; closeB.id = "aw-close-x";
    closeB.onclick = closeWizard;
    head.appendChild(closeB);
    card.appendChild(head);

    const cols = el("div", "awm-cols");
    const left = el("div", "awm-col-left");
    const right = el("div", "awm-col-right");

    // Left top toolbar: preset select + import/export
    const t1 = el("div", "awm-toolbar");
    const presetSel = el("select"); presetSel.id = "aw-preset-select";
    const opt0 = el("option", "", "选择内置预设模板…"); opt0.value = ""; presetSel.appendChild(opt0);
    PRESETS.forEach((p, i) => { const o = el("option", "", p.name); o.value = String(i); presetSel.appendChild(o); });
    presetSel.onchange = () => {
      const idx = Number(presetSel.value);
      if (isNaN(idx) || !PRESETS[idx]) return;
      const p = PRESETS[idx];
      plan = { name: p.name, outputSuffix: plan.outputSuffix || "_已处理", steps: p.steps.map((s) => ({ id: `p_${Math.random().toString(36).slice(2, 8)}`, kind: s.kind, enabled: true, params: { ...defaultParamsForKind(s.kind), ...s.params } })) };
      selectedIdx = plan.steps.length ? 0 : -1;
      presetSel.value = "";
      renderSteps(); renderParamEditor();
    };
    const bImport = el("button", "awm-btn", "导入动作 JSON…"); bImport.type = "button"; bImport.id = "aw-import-btn";
    bImport.onclick = async () => {
      const p = await openDialog({ multiple: false, filters: [{ name: "动作定义 JSON", extensions: ["json"] }] });
      if (!p || typeof p !== "string") return;
      try {
        const loaded = await invoke("aw_plan_load", { path: p });
        plan = loaded;
        $("aw-plan-name").value = plan.name || "导入的动作";
        $("aw-suffix").value = plan.outputSuffix || "_已处理";
        selectedIdx = plan.steps.length ? 0 : -1;
        renderSteps(); renderParamEditor();
        setStatus(`已导入动作定义：${plan.name}（含 ${plan.steps.length} 个步骤；密码参数需运行时输入）`);
      } catch (e) { setStatus("导入动作 JSON 失败：" + e); }
    };
    const bExport = el("button", "awm-btn", "导出动作 JSON…"); bExport.type = "button"; bExport.id = "aw-export-btn";
    bExport.onclick = async () => {
      if (!plan.steps.length) { setStatus("当前动作没有步骤"); return; }
      const out = await saveDialog({ defaultPath: `${$("aw-plan-name").value || "action"}.json`, filters: [{ name: "JSON", extensions: ["json"] }] });
      if (!out) return;
      try {
        plan.name = $("aw-plan-name").value || plan.name;
        await invoke("aw_plan_save", { plan: JSON.parse(JSON.stringify(plan)), savePath: out });
        setStatus("动作定义已导出（所有密码字段已自动替换为 __PROMPT__ 占位符，绝不写入明文密码）");
      } catch (e) { setStatus("导出动作失败：" + e); }
    };
    t1.appendChild(presetSel); t1.appendChild(bImport); t1.appendChild(bExport);
    left.appendChild(t1);

    const nameRow = el("div", "awm-toolbar");
    nameRow.appendChild(el("span", "", "动作名称"));
    const inName = el("input", "awm-inp"); inName.type = "text"; inName.id = "aw-plan-name"; inName.value = plan.name; inName.style.flex = "1";
    nameRow.appendChild(inName);
    left.appendChild(nameRow);

    const addRow = el("div", "awm-toolbar");
    const kindSel = el("select"); kindSel.id = "aw-kind-select"; kindSel.style.flex = "1";
    for (const c of catalog) { const o = el("option", "", `${c.label}（${c.category}）`); o.value = c.kind; kindSel.appendChild(o); }
    const bAdd = el("button", "awm-btn primary", "添加步骤"); bAdd.type = "button"; bAdd.id = "aw-add-step";
    bAdd.onclick = () => addStep(kindSel.value);
    addRow.appendChild(kindSel); addRow.appendChild(bAdd);
    left.appendChild(addRow);

    left.appendChild(el("div", "", "步骤序列（点击选中编辑参数，按顺序依次执行）")).style.fontSize = "12px";
    const stepsBox = el("div"); stepsBox.id = "aw-steps"; stepsBox.style.marginTop = "6px";
    left.appendChild(stepsBox);

    // Right column: parameter editor top + batch run bottom
    const paramsWrap = el("div"); paramsWrap.id = "aw-params";
    right.appendChild(paramsWrap);

    right.appendChild(el("hr", "", "")).style.border = "none";
    right.appendChild(el("strong", "", "批量执行设置与进度")).style.fontSize = "13px";

    const runBar1 = el("div", "awm-toolbar"); runBar1.style.marginTop = "8px";
    const bPickFiles = el("button", "awm-btn", "选择多个文件…"); bPickFiles.type = "button"; bPickFiles.id = "aw-pick-files";
    bPickFiles.onclick = async () => {
      const paths = await openDialog({ multiple: true, filters: [{ name: "PDF / OFD 文件", extensions: ["pdf", "ofd"] }] });
      const arr = Array.isArray(paths) ? paths.filter(Boolean) : (paths ? [paths] : []);
      if (arr.length) { selectedFiles = arr; renderFileList(); }
    };
    const bPickDir = el("button", "awm-btn", "选择输入文件夹"); bPickDir.type = "button"; bPickDir.id = "aw-pick-dir";
    bPickDir.onclick = async () => {
      const dir = await openDialog({ directory: true, multiple: false });
      if (!dir || typeof dir !== "string") return;
      try {
        const list = await invoke("aw_list_folder_files", { dirPath: dir });
        selectedFiles = Array.isArray(list) ? list : [];
        renderFileList();
        setStatus(`已从文件夹读取 ${selectedFiles.length} 个 PDF/OFD 文件`);
      } catch (e) { setStatus("读取文件夹失败：" + e); }
    };
    const bOutDir = el("button", "awm-btn", "选择输出目录…"); bOutDir.type = "button"; bOutDir.id = "aw-pick-outdir";
    bOutDir.onclick = async () => {
      const dir = await openDialog({ directory: true, multiple: false });
      if (dir && typeof dir === "string") { outDir = dir; renderFileList(); }
    };
    runBar1.appendChild(bPickFiles); runBar1.appendChild(bPickDir); runBar1.appendChild(bOutDir);
    right.appendChild(runBar1);

    const filesLbl = el("div", "psm-note"); filesLbl.id = "aw-files-list"; right.appendChild(filesLbl);
    const outDirLbl = el("div", "psm-note"); outDirLbl.id = "aw-outdir-label"; right.appendChild(outDirLbl);

    const runOpts = el("div", "psm-grid");
    const mkInp = (lbl, id, type, val, placeholder) => {
      const wrap = el("div", "psm-field");
      wrap.appendChild(el("label", "", lbl));
      const inp = el("input", "psm-field"); inp.type = type; inp.id = id; inp.value = val;
      if (placeholder) inp.placeholder = placeholder;
      inp.style.width = "100%"; inp.style.boxSizing = "border-box"; inp.style.padding = "4px 6px";
      wrap.appendChild(inp);
      runOpts.appendChild(wrap);
      return inp;
    };
    mkInp("输出文件名后缀", "aw-suffix", "text", plan.outputSuffix || "_已处理");
    mkInp("运行密码（用于加密/解密步骤，仅内存使用）", "aw-runtime-pw", "password", "", "不在动作文件中保存");
    const owWrap = el("div", "psm-field span2");
    const owLbl = el("label", "psm-inline"); owLbl.style.flexDirection = "row";
    const owCb = el("input"); owCb.type = "checkbox"; owCb.id = "aw-overwrite-orig";
    owLbl.appendChild(owCb); owLbl.appendChild(el("span", "", "允许覆盖原文件（默认不勾选，输出为新文件并自动避免重名覆盖）"));
    owWrap.appendChild(owLbl); runOpts.appendChild(owWrap);
    right.appendChild(runOpts);

    const pTrack = el("div", "aw-progress-track"); const pFill = el("div", "aw-progress-fill"); pFill.id = "aw-progress-fill"; pTrack.appendChild(pFill);
    right.appendChild(pTrack);
    const pLbl = el("div", "psm-note"); pLbl.id = "aw-progress-label"; pLbl.textContent = "尚未开始批处理"; right.appendChild(pLbl);

    const logBox = el("div", "aw-run-log"); logBox.id = "aw-run-log"; right.appendChild(logBox);

    cols.appendChild(left); cols.appendChild(right);
    card.appendChild(cols);

    const foot = el("div", "awm-foot");
    const fl = el("div", "psm-inline");
    const bRun = el("button", "awm-btn primary", "开始批量执行"); bRun.type = "button"; bRun.id = "aw-run-btn"; bRun.onclick = runBatch;
    const bPause = el("button", "awm-btn", "暂停（当前文件后）"); bPause.type = "button"; bPause.id = "aw-pause-btn";
    bPause.onclick = async () => {
      if (!jobId) return;
      const st = await invoke("aw_batch_status", { jobId });
      await invoke("aw_batch_pause", { jobId, paused: st.state !== "paused" });
      await pollStatus();
    };
    const bStop = el("button", "awm-btn", "停止批处理"); bStop.type = "button"; bStop.id = "aw-stop-btn";
    bStop.onclick = async () => { if (jobId) { await invoke("aw_batch_cancel", { jobId }); await pollStatus(); } };
    const bCsv = el("button", "awm-btn", "导出 CSV 执行日志…"); bCsv.type = "button"; bCsv.id = "aw-export-csv-btn"; bCsv.disabled = true;
    bCsv.onclick = async () => {
      if (!jobId) return;
      const p = await saveDialog({ defaultPath: "动作执行日志.csv", filters: [{ name: "CSV 日志", extensions: ["csv"] }] });
      if (!p) return;
      try { await invoke("aw_batch_export_csv", { jobId, savePath: p }); setStatus(`CSV 执行日志已导出：${p}`); }
      catch (e) { setStatus("导出 CSV 日志失败：" + e); }
    };
    fl.appendChild(bRun); fl.appendChild(bPause); fl.appendChild(bStop); fl.appendChild(bCsv);
    foot.appendChild(fl);
    foot.appendChild(el("span", "psm-note", "容错保证：单个文件失败不会中断整批任务；密码不写入导出的动作文件。"));
    card.appendChild(foot);
    m.appendChild(card);
    document.body.appendChild(m);

    modalBuilt = true;
    renderFileList();
  }

  function closeWizard() {
    stopPoll();
    $("action-wizard-modal")?.classList.add("hidden");
    S._awOpen = false;
  }

  async function openActionWizard() {
    try {
      if (!catalog.length) {
        catalog = await invoke("aw_catalog");
        catalogByKind = {};
        for (const c of catalog) catalogByKind[c.kind] = c;
      }
      buildModal();
      if (!$("aw-kind-select").options.length) {
        for (const c of catalog) { const o = el("option", "", `${c.label}（${c.category}）`); o.value = c.kind; $("aw-kind-select").appendChild(o); }
      }
      $("action-wizard-modal").classList.remove("hidden");
      S._awOpen = true;
      renderSteps();
      renderParamEditor();
      renderFileList();
    } catch (e) {
      setStatus("打开动作向导失败：" + e);
    }
  }

  const bind = (id, fn) => { const b = $(id); if (b) b.onclick = fn; };
  bind("btn-action-wizard", openActionWizard);
  UI.openActionWizard = openActionWizard;
  UI._closeActionWizardForTest = closeWizard;
}
