import "../styles/proSign.css";

// M10: PAdES digital signature (CNG certs) sign/verify UI and PDF JavaScript sandbox console/script browser.

export function initProSignTools(ctx) {
  const { S, UI, invoke, setStatus, openModal, openConfirmModal, openDialog, saveDialog, refreshBytes, markDirty, pickRegion } = ctx;
  const $ = (id) => document.getElementById(id);

  function el(tag, cls, text) {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text !== undefined) e.textContent = text;
    return e;
  }

  function makeModal(id, cardExtraClass, titleText) {
    let m = $(id);
    if (m) return { m, body: m.querySelector(".psm-body"), card: m.querySelector(".psm-card") };
    m = el("div", "psm-modal hidden");
    m.id = id;
    const card = el("div", `psm-card ${cardExtraClass || ""}`.trim());
    card.setAttribute("role", "dialog");
    const head = el("div", "psm-head");
    head.appendChild(el("span", "psm-title", titleText));
    const closeX = el("button", "psm-close-x", "×");
    closeX.type = "button";
    closeX.onclick = () => { m.classList.add("hidden"); };
    head.appendChild(closeX);
    const body = el("div", "psm-body");
    card.appendChild(head);
    card.appendChild(body);
    m.appendChild(card);
    document.body.appendChild(m);
    return { m, body, card };
  }

  function btn(label, cls, fn) {
    const b = el("button", `psm-btn ${cls || ""}`.trim(), label);
    b.type = "button";
    b.onclick = fn;
    return b;
  }

  // ------------------------------------------------------------ PAdES Sign dialog
  let signModalRefs = null;
  let signStoreCerts = [];
  let signRect = [36.0, 30.0, 230.0, 54.0];
  let signPage = 1;

  function buildSignBody(body) {
    body.innerHTML = "";
    const note = el("div", "psm-note", "使用 Windows CNG 原生私钥（证书库 MY 证书或 PFX 文件）执行 PAdES B-B 增量签名：嵌入 ETSI.CAdES.detached CMS 签名、DocMDP 权限声明与中文可见外观流，绝不改写原文前缀字节。填写 RFC 3161 时间戳服务器（TSA）地址可将签名升级为 PAdES B-T（嵌入可信时间戳属性），并可归档 LTV /DSS 验证材料。PFX 密码仅用于本次签名，不保存、不写入磁盘。当前内置签名器支持 RSA 私钥证书（ECDSA 证书请使用外部签名工具）。");
    body.appendChild(note);

    const grid = el("div", "psm-grid");
    const mkField = (labelText, span2) => {
      const wrap = el("div", `psm-field${span2 ? " span2" : ""}`);
      if (labelText) wrap.appendChild(el("label", "", labelText));
      grid.appendChild(wrap);
      return wrap;
    };

    const fSource = mkField("私钥来源", false);
    const selSource = el("select");
    selSource.id = "ps-source";
    for (const [v, l] of [["store", "Windows 证书库（MY 用户证书）"], ["pfx", "PFX / P12 证书文件"]]) {
      const o = el("option", "", l); o.value = v; selSource.appendChild(o);
    }
    fSource.appendChild(selSource);

    const fPage = mkField("签名外观所在页码 (1 起)", false);
    const inPage = el("input"); inPage.type = "number"; inPage.id = "ps-page"; inPage.min = "1"; inPage.value = String(S.currentPage || 1);
    fPage.appendChild(inPage);

    // Store section
    const storeWrap = el("div", "span2 psm-field");
    storeWrap.id = "ps-store-section";
    storeWrap.appendChild(el("label", "", "选择证书库中的签名证书（仅列出含私钥证书）"));
    const stLine = el("div", "psm-inline");
    const selCert = el("select"); selCert.id = "ps-cert-select";
    const bRefresh = btn("刷新", "", async () => { await loadStoreCertsInto(selCert, inName); });
    bRefresh.id = "ps-refresh-certs";
    const bGen = btn("生成自签名证书", "", async () => {
      const r = await openModal({ title: "生成自签名 RSA-2048 测试签名证书", fields: [{ key: "cn", label: "证书使用者名称 (CN)", type: "text", value: "PDF Studio 自签名测试签署人", required: true, span: 2 }] });
      if (!r || r.__extra || !r.cn) return;
      try {
        const tp = await invoke("pdf_gen_self_signed_cert", { cnName: String(r.cn) });
        await loadStoreCertsInto(selCert, inName);
        selCert.value = tp;
        setStatus("已在 Windows 用户证书库生成自签名证书");
      } catch (e) { setStatus("生成自签名证书失败：" + e); }
    });
    bGen.id = "ps-gen-cert";
    stLine.appendChild(selCert); stLine.appendChild(bRefresh); stLine.appendChild(bGen);
    storeWrap.appendChild(stLine);
    grid.appendChild(storeWrap);

    // PFX section
    const pfxWrap = el("div", "span2 psm-field");
    pfxWrap.id = "ps-pfx-section";
    pfxWrap.style.display = "none";
    pfxWrap.appendChild(el("label", "", "PFX 文件路径与密码"));
    const pfxLine = el("div", "psm-inline");
    const inPfx = el("input"); inPfx.type = "text"; inPfx.id = "ps-pfx-path"; inPfx.placeholder = "点击右侧选择 .pfx / .p12 文件";
    const bPickPfx = btn("选择 PFX…", "", async () => {
      const p = await openDialog({ multiple: false, filters: [{ name: "PKCS#12 证书", extensions: ["pfx", "p12"] }] });
      if (p && typeof p === "string") inPfx.value = p;
    });
    bPickPfx.id = "ps-pick-pfx";
    pfxLine.appendChild(inPfx); pfxLine.appendChild(bPickPfx);
    pfxWrap.appendChild(pfxLine);
    const passLine = el("div", "psm-inline");
    passLine.style.marginTop = "6px";
    const inPass = el("input"); inPass.type = "password"; inPass.id = "ps-pfx-pass"; inPass.placeholder = "PFX 打开密码（仅本次内存使用）";
    passLine.appendChild(inPass);
    pfxWrap.appendChild(passLine);
    grid.appendChild(pfxWrap);

    const fName = mkField("签名外观显示的签署人名称", false);
    const inName = el("input"); inName.type = "text"; inName.id = "ps-name"; inName.value = "数字签署人";
    fName.appendChild(inName);

    const fReason = mkField("签名原因", false);
    const inReason = el("input"); inReason.type = "text"; inReason.id = "ps-reason"; inReason.value = "文档审核确认";
    fReason.appendChild(inReason);

    const fLoc = mkField("签署地点（可选）", false);
    const inLoc = el("input"); inLoc.type = "text"; inLoc.id = "ps-location"; inLoc.value = "";
    fLoc.appendChild(inLoc);

    const fMdp = mkField("DocMDP 签名后修改权限", false);
    const selMdp = el("select"); selMdp.id = "ps-mdp";
    for (const [v, l] of [["2", "允许表单填写与批注（推荐）"], ["1", "严格锁定（不允许任何修改）"], ["3", "仅允许批注"]]) {
      const o = el("option", "", l); o.value = v; selMdp.appendChild(o);
    }
    fMdp.appendChild(selMdp);

    const fTsa = mkField("RFC 3161 可信时间戳服务器 TSA（可选，填写后升级为 PAdES B-T）", true);
    const tsaLine = el("div", "psm-inline");
    const inTsa = el("input"); inTsa.type = "text"; inTsa.id = "ps-tsa-url"; inTsa.placeholder = "留空则不附加时间戳；如 http://timestamp.digicert.com 或自建 RFC 3161 TSA";
    try { inTsa.value = localStorage.getItem("pdfstudio.pades.tsaUrl") || ""; } catch {}
    const dl = el("datalist"); dl.id = "ps-tsa-presets";
    for (const u of ["http://timestamp.digicert.com", "http://timestamp.sectigo.com"]) { const op = el("option"); op.value = u; dl.appendChild(op); }
    inTsa.setAttribute("list", "ps-tsa-presets");
    tsaLine.appendChild(inTsa); fTsa.appendChild(tsaLine); fTsa.appendChild(dl);

    const fLtv = mkField("长期验证（LTV）归档", true);
    const ltvLine = el("label", "psm-inline"); ltvLine.style.display = "flex"; ltvLine.style.gap = "8px"; ltvLine.style.alignItems = "center"; ltvLine.style.fontWeight = "normal";
    const inLtv = el("input"); inLtv.type = "checkbox"; inLtv.id = "ps-ltv-archive";
    ltvLine.appendChild(inLtv); ltvLine.appendChild(document.createTextNode("签名后增量归档证书链与 CRL 到 /DSS（不改动已签名字节）"));
    fLtv.appendChild(ltvLine);

    const rectWrap = mkField("可见签名外观位置", true);
    const rLine = el("div", "psm-inline");
    const lblRect = el("span"); lblRect.id = "ps-rect-label"; lblRect.style.fontSize = "12px"; lblRect.style.flex = "1";
    const updateRectLbl = () => { lblRect.textContent = `第 ${signPage} 页 [x=${signRect[0].toFixed(0)}, y=${signRect[1].toFixed(0)}, w=${signRect[2].toFixed(0)}, h=${signRect[3].toFixed(0)}] pt`; };
    updateRectLbl();
    const bPickRect = btn("画布框选位置", "", async () => {
      signModalRefs.m.classList.add("hidden");
      let res = null;
      try {
        res = await pickRegion({ title: "框选 PAdES 可见签名外观位置", mode: "rect", multi: false, showOk: false });
      } finally {
        signModalRefs.m.classList.remove("hidden");
      }
      if (res && res.rects && res.rects[0]) {
        signRect = res.rects[0];
        signPage = res.page || Number(inPage.value || 1);
        inPage.value = String(signPage);
        updateRectLbl();
      }
    });
    bPickRect.id = "ps-pick-rect";
    rLine.appendChild(lblRect); rLine.appendChild(bPickRect);
    rectWrap.appendChild(rLine);
    signModalRefs = signModalRefs || {};
    signModalRefs.updateRectLbl = updateRectLbl;

    const syncSource = () => {
      const s = selSource.value;
      storeWrap.style.display = s === "store" ? "" : "none";
      pfxWrap.style.display = s === "pfx" ? "" : "none";
    };
    selSource.onchange = syncSource;
    syncSource();

    selCert.onchange = () => {
      const c = signStoreCerts.find((x) => x.thumbprintSha1 === selCert.value);
      if (c && c.subjectCn) inName.value = c.subjectCn;
    };

    body.appendChild(grid);

    const act = el("div", "psm-actions");
    const bCancel = btn("取消", "", () => signModalRefs.m.classList.add("hidden"));
    bCancel.id = "ps-cancel-sign";
    const bSign = btn("签署并保存为 PDF…", "primary", async () => {
      if (!S.docId) { setStatus("请先打开 PDF 文档"); return; }
      const isPfx = selSource.value === "pfx";
      if (isPfx && !inPfx.value) { setStatus("请先选择 PFX 证书文件"); return; }
      if (!isPfx && !selCert.value) { setStatus("证书库中没有可用的私钥证书，请先选择或生成证书"); return; }
      const defaultStem = (S.filePath || "document").split(/[\\/]/).pop().replace(/\.pdf$/i, "");
      const savePath = await saveDialog({ defaultPath: `${defaultStem}_已签名.pdf`, filters: [{ name: "PDF 文档", extensions: ["pdf"] }] });
      if (!savePath) return;
      const req = {
        source: selSource.value,
        pfxPath: isPfx ? inPfx.value : null,
        password: isPfx ? inPass.value : null,
        thumbprint: !isPfx ? selCert.value : null,
        signerName: inName.value || "数字签署人",
        reason: inReason.value || "",
        location: inLoc.value || "",
        contact: "",
        page: Number(inPage.value || signPage || 1),
        rect: signRect,
        docMdpP: Number(selMdp.value || 2),
        tsaUrl: inTsa.value.trim() || null,
        ltvArchive: inLtv.checked,
      };
      try { localStorage.setItem("pdfstudio.pades.tsaUrl", inTsa.value.trim()); } catch {}
      const tsaUrlUsed = !!inTsa.value.trim();
      try {
        setStatus(tsaUrlUsed ? "正在使用证书私钥签名并向 TSA 申请 RFC 3161 可信时间戳…" : "正在使用证书私钥执行 PAdES 增量签名…");
        const res = await invoke("pdf_pades_sign", { docId: S.docId, savePath, req });
        if (typeof refreshBytes === "function") await refreshBytes(res.base64);
        if (typeof markDirty === "function") markDirty(false);
        signModalRefs.m.classList.add("hidden");
        setStatus(`PAdES 数字签名完成并保存：${res.signerCn} → ${savePath.split(/[\\/]/).pop()}（共 ${res.pageCount} 页）${tsaUrlUsed ? "（PAdES B-T，含 RFC 3161 可信时间戳）" : ""}`);
        UI.showInfoBar?.(`文档已完成 PAdES 数字签名并保存至 ${savePath.split(/[\\/]/).pop()}。保护提示：含签名文档保存时会默认原样保留签名或提示签名失效风险。`, { kind: "info", actionLabel: "立即验签", onAction: () => openVerifyDialog() });
      } catch (e) {
        setStatus("PAdES 签名失败：" + e);
      } finally {
        inPass.value = "";
      }
    });
    bSign.id = "ps-do-sign";
    act.appendChild(bCancel); act.appendChild(bSign);
    body.appendChild(act);
  }

  async function loadStoreCertsInto(selEl, nameInput) {
    selEl.innerHTML = "";
    try {
      const list = await invoke("pdf_list_store_certs");
      signStoreCerts = (Array.isArray(list) ? list : []).filter((c) => c.hasPrivateKey !== false);
      for (const c of signStoreCerts) {
        const o = el("option", "", `${c.subjectCn || c.thumbprintSha1.slice(0, 8)}（指纹 ${c.thumbprintSha1.slice(0, 8)}…）`);
        o.value = c.thumbprintSha1;
        selEl.appendChild(o);
      }
      if (signStoreCerts.length) {
        selEl.value = signStoreCerts[0].thumbprintSha1;
        if (nameInput) nameInput.value = signStoreCerts[0].subjectCn || nameInput.value;
      } else {
        const o = el("option", "", "（暂无含私钥证书，可点击生成自签名证书）"); o.value = "";
        selEl.appendChild(o);
      }
    } catch (e) {
      setStatus("读取证书库失败：" + e);
    }
  }

  async function openPadesSignDialog() {
    if (!S.docId) { setStatus("请先打开 PDF 文档"); return; }
    signRect = [36.0, 30.0, 230.0, 54.0];
    signPage = S.currentPage || 1;
    const { m, body } = makeModal("pades-sign-modal", "", "PAdES 数字签名（Windows CNG 证书私钥）");
    buildSignBody(body);
    signPage = S.currentPage || 1;
    $("ps-page").value = String(signPage);
    signModalRefs.m = m;
    if (signModalRefs.updateRectLbl) signModalRefs.updateRectLbl();
    m.classList.remove("hidden");
    await loadStoreCertsInto($("ps-cert-select"), $("ps-name"));
  }

  // ------------------------------------------------------------ Signature verification
  function buildVerifyBody(body) {
    body.innerHTML = "";
    body.appendChild(el("div", "psm-note", "密码学验签包含：ByteRange 字节摘要一致性、CMS signedAttrs 的 RSA PKCS#1 v1.5 SHA-256 签名数学验证、SigningCertificateV2 证书绑定哈希检查及签名后增量字节检查。自签名证书的公共信任根状态请以系统证书策略说明为准。"));
    const bar = el("div", "psm-actions");
    bar.style.justifyContent = "flex-start";
    const bReload = btn("验证当前工作文档", "primary", async () => {
      if (!S.docId) { setStatus("请先打开 PDF"); return; }
      const list = await invoke("pdf_pades_verify", { docId: S.docId });
      renderVerifyList(list);
    });
    bReload.id = "pv-reload";
    const bPick = btn("选择外部签名 PDF 验签…", "", async () => {
      const p = await openDialog({ multiple: false, filters: [{ name: "PDF 文件", extensions: ["pdf"] }] });
      if (!p || typeof p !== "string") return;
      try {
        const list = await invoke("pdf_pades_verify_file", { path: p });
        renderVerifyList(list, p);
      } catch (e) { setStatus("外部文件验签失败：" + e); }
    });
    bPick.id = "pv-pick-file";
    const bTs = btn("添加文档时间戳…", "", () => openDocTimestampDialog());
    bTs.id = "pv-doc-timestamp";
    const bLtv = btn("归档 LTV 材料…", "", () => runLtvArchiveFlow());
    bLtv.id = "pv-ltv-archive";
    const bClose = btn("关闭", "", () => { $("pades-verify-modal").classList.add("hidden"); });
    bClose.id = "pv-close";
    bar.appendChild(bReload); bar.appendChild(bPick); bar.appendChild(bTs); bar.appendChild(bLtv); bar.appendChild(bClose);
    body.appendChild(bar);
    const sum = el("div", "psm-note"); sum.id = "pv-summary"; sum.textContent = "正在读取签名信息…";
    body.appendChild(sum);
    const listBox = el("div"); listBox.id = "pv-list";
    body.appendChild(listBox);
  }

  function renderVerifyList(list, fileLabel) {
    const box = $("pv-list");
    const sum = $("pv-summary");
    if (!box || !sum) return;
    box.innerHTML = "";
    const items = Array.isArray(list) ? list : [];
    const okCount = items.filter((s) => s.overallValid).length;
    sum.textContent = `${fileLabel ? "文件：" + fileLabel + " · " : ""}共检测到 ${items.length} 个嵌入数字签名，其中 ${okCount} 个密码学校验全部通过。`;
    if (!items.length) {
      box.appendChild(el("div", "psm-note", "该文档未包含嵌入式 PAdES / CMS 数字签名（注意：外观手绘签名图像不等于密码学数字签名）。"));
      return;
    }
    for (const s of items) {
      const card = el("div", `pv-item ${s.overallValid ? "" : "invalid"}`.trim());
      const top = el("div", "pv-item-top");
      const isDts = !!(s.isDocTimestamp || s.is_doc_timestamp);
      const hasTs = !!(s.hasTimestamp || s.has_timestamp);
      const tsValid = !!(s.timestampValid || s.timestamp_valid);
      top.appendChild(el("span", "", isDts ? `文档时间戳 #${(s.index || 0) + 1}：${s.subjectCn || "TSA"}` : `签名 #${(s.index || 0) + 1}：${s.subjectCn || s.signerName || "未命名签署者"}`));
      const badgeText = s.overallValid ? (isDts ? "文档时间戳有效" : (hasTs && tsValid ? "签名与时间戳均通过" : "密码学校验通过")) : "校验失败/摘要已变化";
      top.appendChild(el("span", "pv-badge", badgeText));
      card.appendChild(top);
      const kv = el("div", "pv-kv");
      const lines = [
        `字段名：${s.fieldName || "-"}    外观名称：${s.signerName || "-"}    原因：${s.reason || "-"}`,
        `签名时间：${s.signingTime || "-"}    SubFilter：${s.sub_filter || s.subFilter || "-"}    签名级别：${isDts ? "RFC 3161 文档时间戳 (/ETSI.RFC3161)" : (hasTs && tsValid ? "PAdES B-T（含可信时间戳）" : "PAdES B-B")}`,
        `ByteRange 合法：${s.byteRangeValid ? "是" : "否"}    内容摘要一致：${s.digestMatches ? "是" : "否"}    RSA 签名数学有效：${s.signatureMathValid ? "是" : "否"}    SCV2 证书绑定一致：${s.certBindingValid ? "是" : "否"}`,
        `文件大小：${s.fileSize} 字节    最后一个签名区间之后的字节数：${s.bytesAfterLastSignedRange}（含后续增量更新：${s.hasIncrementalChangesAfterSign ? "是" : "否/仅末尾填充"}）`,
        `签名者证书 SHA-256：${s.certSha256Hex}`,
      ];
      if (hasTs) {
        lines.push(`可信时间戳状态：${tsValid ? "验证通过" : "验证失败"}    可信时间：${s.timestampTime || s.timestamp_time || "-"}    颁发机构 (TSA)：${s.timestampAuthority || s.timestamp_authority || "-"}`);
      }
      for (const l of lines) { kv.appendChild(el("div", "", l)); }
      card.appendChild(kv);
      box.appendChild(card);
    }
  }

  async function openVerifyDialog() {
    const { m, body } = makeModal("pades-verify-modal", "psm-wide", "PAdES 数字签名验证");
    if (!body.dataset.built) { buildVerifyBody(body); body.dataset.built = "1"; }
    m.classList.remove("hidden");
    if (S.docId) {
      try {
        const list = await invoke("pdf_pades_verify", { docId: S.docId });
        renderVerifyList(list);
      } catch (e) {
        $("pv-summary").textContent = "验签失败：" + e;
      }
    }
  }

  async function openDocTimestampDialog() {
    if (!S.docId) { setStatus("请先打开 PDF 文档"); return; }
    const { m: tm, body: tb } = makeModal("pades-docts-modal", "", "添加可信文档时间戳（RFC 3161 / ETSI.RFC3161）");
    tb.innerHTML = "";
    tb.appendChild(el("div", "psm-note", "对当前文档全部 ByteRange 字节向 TSA 请求 RFC 3161 时间戳令牌并以 /Type /Sig（SubFilter /ETSI.RFC3161）增量写入。文档时间戳可证明文档在该时刻已存在且此后未被篡改，常用于在签名后追加第三方权威时间。"));
    const grid = el("div", "psm-grid");
    const fw = el("div", "psm-field span2");
    fw.appendChild(el("label", "", "RFC 3161 TSA 服务器 URL"));
    const inUrl = el("input"); inUrl.type = "text"; inUrl.id = "ptsa-url"; inUrl.placeholder = "例如 http://timestamp.digicert.com";
    try { inUrl.value = localStorage.getItem("pdfstudio.pades.tsaUrl") || ""; } catch {}
    fw.appendChild(inUrl);
    const lw = el("div", "psm-field span2");
    const ll = el("label", "psm-inline"); ll.style.display = "flex"; ll.style.gap = "8px"; ll.style.fontWeight = "normal";
    const cb = el("input"); cb.type = "checkbox"; cb.id = "ptsa-ltv"; cb.checked = true;
    ll.appendChild(cb); ll.appendChild(document.createTextNode("同时归档 LTV 验证材料（/DSS 证书与 CRL 增量）"));
    lw.appendChild(ll);
    grid.appendChild(fw); grid.appendChild(lw);
    tb.appendChild(grid);
    const act = el("div", "psm-actions");
    const bc = btn("取消", "", () => tm.classList.add("hidden")); bc.id = "ptsa-cancel";
    const br = btn("申请时间戳并保存…", "primary", async () => {
      const url = inUrl.value.trim();
      if (!url) { setStatus("请填写 RFC 3161 TSA 服务器地址"); return; }
      const stem = (S.filePath || "document").split(/[\\/]/).pop().replace(/\.pdf$/i, "");
      const savePath = await saveDialog({ defaultPath: `${stem}_文档时间戳.pdf`, filters: [{ name: "PDF 文档", extensions: ["pdf"] }] });
      if (!savePath) return;
      try { localStorage.setItem("pdfstudio.pades.tsaUrl", url); } catch {}
      try {
        setStatus("正在向 TSA 请求文档时间戳令牌并增量写入 PDF…");
        const res = await invoke("pdf_doc_timestamp", { docId: S.docId, savePath, tsaUrl: url, ltvArchive: cb.checked });
        if (typeof refreshBytes === "function") await refreshBytes(res.base64);
        if (typeof markDirty === "function") markDirty(false);
        tm.classList.add("hidden");
        setStatus(`文档时间戳（RFC 3161）添加完成：${res.tsaSubjectCn} · ${res.genTimeText} → ${savePath.split(/[\\/]/).pop()}`);
        UI.showInfoBar?.("已添加权威文档时间戳并保存，可通过签名验证查看时间戳详情。", { kind: "info", actionLabel: "立即验签", onAction: () => openVerifyDialog() });
      } catch (e) { setStatus("添加文档时间戳失败：" + e); }
    });
    br.id = "ptsa-run";
    act.appendChild(bc); act.appendChild(br);
    tb.appendChild(act);
    tm.classList.remove("hidden");
  }

  async function runLtvArchiveFlow() {
    if (!S.docId) { setStatus("请先打开 PDF 文档"); return; }
    const stem = (S.filePath || "document").split(/[\\/]/).pop().replace(/\.pdf$/i, "");
    const savePath = await saveDialog({ defaultPath: `${stem}_LTV归档.pdf`, filters: [{ name: "PDF 文档", extensions: ["pdf"] }] });
    if (!savePath) return;
    try {
      setStatus("正在从签名与时间戳 CMS 提取证书并抓取 CRL 归档至 /DSS…");
      const res = await invoke("pdf_ltv_archive", { docId: S.docId, savePath });
      if (typeof refreshBytes === "function") await refreshBytes(res.base64);
      if (typeof markDirty === "function") markDirty(false);
      setStatus(`LTV 长期验证材料归档完成：${res.certsArchived} 份证书、${res.crlsArchived} 份 CRL → ${savePath.split(/[\\/]/).pop()}`);
    } catch (e) { setStatus("LTV 材料归档失败：" + e); }
  }

  UI.openDocTimestampDialog = openDocTimestampDialog;
  UI.runLtvArchiveFlow = runLtvArchiveFlow;

  // ------------------------------------------------------------ JS Sandbox console & script browser
  let lastJsResult = null;

  function renderJsResult(outBox, r) {
    outBox.innerHTML = "";
    const status = el("div", r.timedOut ? "psm-line-err" : (r.ok ? "psm-line-ok" : "psm-line-err"),
      r.timedOut ? "执行超时已被沙箱强制中断" : (r.ok ? "沙箱运行完成（未对文档做任何未授权修改）" : "脚本执行出错"));
    outBox.appendChild(status);
    if (r.error) outBox.appendChild(el("div", "psm-line-err", "错误信息：" + r.error));
    for (const log of (r.logs || [])) outBox.appendChild(el("pre", "", String(log)));
    if (r.fieldChanges && r.fieldChanges.length) {
      outBox.appendChild(el("div", "psm-line-warn", `沙箱提出了 ${r.fieldChanges.length} 项表单字段修改（需点击「应用到表单」才会写入 PDF）：`));
      for (const fc of r.fieldChanges.slice(0, 50)) outBox.appendChild(el("pre", "", `  ${fc.name} = ${fc.value}`));
    }
    if (r.actions && r.actions.length) {
      outBox.appendChild(el("div", "psm-line-warn", `脚本请求了 ${r.actions.length} 个文档操作（默认未执行，需确认后才执行）：`));
      for (const a of r.actions) outBox.appendChild(el("pre", "", `  ${a.action}: ${a.detail}`));
    }
  }

  function buildJsConsoleBody(body) {
    body.innerHTML = "";
    body.appendChild(el("div", "psm-note", "QuickJS 隔离沙箱：16 MB 内存上限、512 KB 栈上限、不可被 try/catch 捕获的超时中断；无文件系统、无网络、无 Node/OS 模块接口。文档级破坏性操作只会记录为待确认请求。"));
    const ta = el("textarea", "psm-textarea");
    ta.id = "jc-code";
    ta.value = "// PDF JavaScript 沙箱控制台示例\n// 支持 doc.getField(name)、doc.getFieldValue(name)、AFSimple_Calculate\nconsole.log('文档总页数:', doc.numPages);\n";
    body.appendChild(ta);

    const bar = el("div", "psm-actions");
    bar.style.justifyContent = "flex-start";
    const bRun = btn("在沙箱中运行", "primary", runConsoleJs); bRun.id = "jc-run";
    const bApply = btn("应用字段修改到 PDF", "", applyLastFieldChanges); bApply.id = "jc-apply"; bApply.disabled = true;
    const bLoadJs = btn("运行 .js 文件…", "", async () => {
      const p = await openDialog({ multiple: false, filters: [{ name: "JavaScript 脚本", extensions: ["js"] }] });
      if (!p || typeof p !== "string") return;
      try {
        const b64 = await invoke("read_file_base64", { path: p });
        const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
        ta.value = new TextDecoder("utf-8").decode(bytes);
        setStatus(`已加载 JS 脚本文件：${p.split(/[\\/]/).pop()}`);
      } catch (e) { setStatus("读取 JS 文件失败：" + e); }
    });
    bLoadJs.id = "jc-pick-js";
    const bBrowse = btn("浏览文档内脚本…", "", () => openJsScriptsDialog());
    bBrowse.id = "jc-browse-scripts";
    bar.appendChild(bRun); bar.appendChild(bApply); bar.appendChild(bLoadJs); bar.appendChild(bBrowse);
    body.appendChild(bar);

    const tgtLine = el("div", "psm-inline");
    tgtLine.style.margin = "4px 0 8px";
    tgtLine.appendChild(el("span", "", "目标事件字段名（用于计算脚本 event.value 归属，可留空）："));
    const inTgt = el("input"); inTgt.type = "text"; inTgt.id = "jc-target-field"; inTgt.placeholder = "例如 total";
    inTgt.style.maxWidth = "180px";
    tgtLine.appendChild(inTgt);
    body.appendChild(tgtLine);

    const out = el("div", "psm-out"); out.id = "jc-output";
    out.appendChild(el("div", "", "沙箱输出将显示在这里。"));
    body.appendChild(out);

    const foot = el("div", "psm-actions");
    const bConfirmAct = btn("审阅并确认执行请求动作…", "", confirmRequestedActions);
    bConfirmAct.id = "jc-confirm-actions"; bConfirmAct.disabled = true;
    const bClear = btn("清空输出", "", () => { out.innerHTML = ""; lastJsResult = null; bApply.disabled = true; bConfirmAct.disabled = true; });
    bClear.id = "jc-clear";
    const bClose = btn("关闭控制台", "", () => { $("js-console-modal").classList.add("hidden"); });
    bClose.id = "jc-close";
    foot.appendChild(bConfirmAct); foot.appendChild(bClear); foot.appendChild(bClose);
    body.appendChild(foot);
  }

  async function runConsoleJs() {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    const code = $("jc-code").value;
    const tf = $("jc-target-field").value || "";
    try {
      const r = await invoke("pdf_js_run", { docId: S.docId, code, targetField: tf || null });
      lastJsResult = r;
      renderJsResult($("jc-output"), r);
      $("jc-apply").disabled = !(r.fieldChanges && r.fieldChanges.length);
      $("jc-confirm-actions").disabled = !(r.actions && r.actions.length);
      setStatus(r.timedOut ? "JS 沙箱超时中断" : (r.ok ? "JS 沙箱运行完成" : "JS 沙箱运行失败：" + r.error));
    } catch (e) {
      setStatus("调用 JS 沙箱失败：" + e);
    }
  }

  async function applyLastFieldChanges() {
    if (!lastJsResult || !lastJsResult.fieldChanges || !lastJsResult.fieldChanges.length) return;
    try {
      const b64 = await invoke("pdf_js_apply_field_changes", { docId: S.docId, changes: lastJsResult.fieldChanges });
      await refreshBytes(b64);
      markDirty(true);
      $("jc-apply").disabled = true;
      setStatus(`已将沙箱计算的 ${lastJsResult.fieldChanges.length} 项表单字段修改写入 PDF`);
    } catch (e) {
      setStatus("应用字段修改失败：" + e);
    }
  }

  async function confirmRequestedActions() {
    if (!lastJsResult || !lastJsResult.actions || !lastJsResult.actions.length) return;
    const listText = lastJsResult.actions.map((a) => `- ${a.action}: ${a.detail}`).join("\n");
    const choice = await openConfirmModal({
      title: "确认执行脚本请求的文档操作",
      message: `脚本请求执行以下 ${lastJsResult.actions.length} 个操作（这些操作在沙箱内并未执行）：\n\n${listText}\n\n是否仅执行您确认的操作？`,
      buttons: [{ label: "确认执行这些操作", value: "yes", primary: true }, { label: "不执行", value: "no" }],
    });
    if (choice !== "yes") { setStatus("已拒绝脚本请求的文档操作"); return; }
    for (const a of lastJsResult.actions) {
      try {
        if (a.action === "deletePages") {
          const d = JSON.parse(a.detail || "{}");
          const s = Math.max(0, Number(d.nStart ?? d.nstart ?? 0));
          const e = Math.min(S.numPages - 1, Number(d.nEnd ?? d.nend ?? s));
          const pages = [];
          for (let p = s + 1; p <= e + 1 && pages.length < S.numPages - 1; p++) pages.push(p);
          if (pages.length) {
            const b64 = await invoke("delete_pages", { docId: S.docId, pages });
            await refreshBytes(b64);
            markDirty(true);
          }
        } else if (a.action === "saveAs") {
          const out = await saveDialog({ defaultPath: "脚本另存文档.pdf", filters: [{ name: "PDF 文件", extensions: ["pdf"] }] });
          if (out) await invoke("save_document_ex", { docId: S.docId, opts: { path: out, annots: S.annots || [], flatten: false, allowSignedRewrite: true } });
        } else if (a.action === "print") {
          document.getElementById("btn-print")?.click();
        }
      } catch (err) {
        setStatus("执行已确认动作时出错：" + err);
      }
    }
    $("jc-confirm-actions").disabled = true;
    setStatus("已按用户确认处理脚本请求的文档动作");
  }

  async function openJsConsoleDialog(prefillCode) {
    const { m, body } = makeModal("js-console-modal", "psm-wide", "PDF JavaScript 沙箱控制台（QuickJS 隔离）");
    if (!body.dataset.built) { buildJsConsoleBody(body); body.dataset.built = "1"; }
    if (prefillCode !== undefined) $("jc-code").value = prefillCode;
    m.classList.remove("hidden");
  }

  async function openJsScriptsDialog() {
    if (!S.docId) { setStatus("请先打开 PDF"); return; }
    const { m, body } = makeModal("js-scripts-modal", "psm-wide", "文档内嵌 JavaScript 脚本审查与授权沙箱运行");
    body.innerHTML = "";
    body.appendChild(el("div", "psm-note", "安全策略：文档中的 JavaScript（文档级脚本、OpenAction、表单 AA 计算/校验脚本）默认全部阻止自动执行。您可在下方查看源代码，并明确选择在某段脚本上授权在沙箱中运行。"));
    const listBox = el("div"); listBox.id = "jss-list";
    body.appendChild(listBox);
    const out = el("div", "psm-out"); out.id = "jss-out"; out.style.marginTop = "8px";
    out.appendChild(el("div", "", "选择任意脚本点击「在沙箱授权运行」后在此查看结果。"));
    body.appendChild(out);
    const foot = el("div", "psm-actions");
    const bReload = btn("刷新脚本列表", "", loadList); bReload.id = "jss-reload";
    const bOpenConsole = btn("打开空白沙箱控制台", "primary", () => openJsConsoleDialog()); bOpenConsole.id = "jss-open-console";
    const bClose = btn("关闭", "", () => { m.classList.add("hidden"); }); bClose.id = "jss-close";
    foot.appendChild(bReload); foot.appendChild(bOpenConsole); foot.appendChild(bClose);
    body.appendChild(foot);
    m.classList.remove("hidden");

    async function loadList() {
      listBox.innerHTML = "";
      let scripts = [];
      try { scripts = await invoke("pdf_js_list_scripts", { docId: S.docId }); }
      catch (e) { listBox.appendChild(el("div", "psm-line-err", "读取脚本失败：" + e)); return; }
      if (!scripts.length) { listBox.appendChild(el("div", "psm-note", "本文档未检测到嵌入的 JavaScript 脚本。")); return; }
      for (const s of scripts) {
        const card = el("div", "jss-item");
        const meta = el("div", "jss-meta");
        meta.appendChild(el("span", "", `${s.name}（位置：${s.location} · 触发：${s.trigger}${s.field ? " · 字段：" + s.field : ""}）`));
        const rowBtns = el("div", "psm-inline");
        const bRun = btn("在沙箱授权运行", "primary", async () => {
          try {
            const targetField = s.location === "field-aa" && s.trigger === "C" ? s.field : "";
            const r = await invoke("pdf_js_run", { docId: S.docId, code: s.code, targetField: targetField || null });
            renderJsResult(out, r);
            if (r.fieldChanges && r.fieldChanges.length) {
              const bApplyHere = btn(`应用 ${r.fieldChanges.length} 项字段修改`, "primary", async () => {
                const b64 = await invoke("pdf_js_apply_field_changes", { docId: S.docId, changes: r.fieldChanges });
                await refreshBytes(b64); markDirty(true); bApplyHere.disabled = true;
                setStatus("已应用该脚本沙箱计算的表单修改");
              });
              out.appendChild(bApplyHere);
            }
          } catch (e) { setStatus("运行脚本失败：" + e); }
        });
        bRun.className += " jss-run-btn";
        const bLoad = btn("载入控制台", "", () => openJsConsoleDialog(s.code));
        rowBtns.appendChild(bRun); rowBtns.appendChild(bLoad);
        meta.appendChild(rowBtns);
        card.appendChild(meta);
        card.appendChild(el("pre", "", s.code));
        listBox.appendChild(card);
      }
    }
    await loadList();
  }

  const checkedJsDocs = new Set();
  async function checkDocJsForInfoBar() {
    if (!S.docId || checkedJsDocs.has(S.docId)) return;
    checkedJsDocs.add(S.docId);
    try {
      const scripts = await invoke("pdf_js_list_scripts", { docId: S.docId });
      const docLevel = (scripts || []).filter((s) => s.location === "document-name" || s.location === "open-action");
      if (scripts && scripts.length) {
        UI.showInfoBar?.(`安全提示：此 PDF 包含 ${scripts.length} 段 JavaScript 脚本（含 ${docLevel.length} 段文档级脚本），默认已阻止自动执行。`, {
          kind: "warn", actionLabel: "查看与授权运行", onAction: () => { openJsScriptsDialog(); },
        });
      }
    } catch {}
  }
  UI._proJsCheckScripts = checkDocJsForInfoBar;

  const bind = (id, fn) => { const b = $(id); if (b) b.onclick = fn; };
  bind("btn-pades-sign", openPadesSignDialog);
  bind("btn-pades-verify", openVerifyDialog);
  bind("btn-js-console", () => openJsConsoleDialog());
  bind("btn-js-scripts", () => openJsScriptsDialog());
}
