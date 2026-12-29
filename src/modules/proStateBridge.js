// Pro state bridge: remove-password action and read-only diagnostics hook.

export function initProStateBridge(ctx) {
  const { S, setStatus, openConfirmModal, refreshBytes, markDirty, invoke } = ctx;
  const btn = document.getElementById("btn-remove-password");
  if (btn && !btn.dataset.boundM1) {
    btn.dataset.boundM1 = "1";
    btn.onclick = async () => {
      if (!S.docId) {
        setStatus("请先打开 PDF");
        return;
      }
      const stillEncrypted = !!(S.docInfo && S.docInfo.encrypted) || (!S._sessionUnlocked && S.sourceEncrypted);
      if (!stillEncrypted) {
        setStatus("当前文档未设置密码保护（或已解锁，可直接编辑）");
        return;
      }
      const choice = await openConfirmModal({
        title: "移除密码保护",
        message: "将移除当前文档的密码与权限限制，并替换为可自由编辑的未加密工作副本。保存或另存为后生成无密码 PDF。",
        buttons: [
          { label: "移除密码", value: "ok", primary: true },
          { label: "取消", value: null, primary: false },
        ],
      });
      if (choice !== "ok") return;
      try {
        setStatus("正在移除密码保护…");
        const b64 = await invoke("remove_password", { docId: S.docId });
        await refreshBytes(b64);
        S.sourceEncrypted = false;
        S._sessionUnlocked = true;
        if (S.docInfo) S.docInfo.encrypted = false;
        markDirty(true);
        setStatus("已移除密码保护，可正常编辑与另存（保存后目标文件不再带密码）");
      } catch (e) {
        setStatus("移除密码失败: " + e);
      }
    };
  }

  window.__pdfStudioDebug = {
    getState() {
      return {
        docId: S.docId,
        docRev: S.docRev || 0,
        currentPage: S.currentPage,
        numPages: S.numPages,
        sourceEncrypted: !!S.sourceEncrypted,
        sessionUnlocked: !!S._sessionUnlocked,
        structUndoLen: S.structUndoLen || 0,
        structRedoLen: S.structRedoLen || 0,
        annotCount: (S.annots || []).length,
        matchCount: (S.matches || []).length,
        pdfAnnotCount: (S.pdfAnnots || []).length,
        selectedAnnotId: S._selectedAnnotId || "",
        redactPreviewCount: (S.pdfAnnots || []).filter((a) => a.subtype === "redact").length,
        formFillMode: !!S._formFillMode,
        formDesignMode: !!S._formDesignMode,
        formFieldCount: S._formFieldCount || 0,
        handMode: !!S._handMode,
        spreadView: !!S._spread,
        viewRotation: S._viewRot || 0,
        measureKind: S._measureKind || null,
        ocrJobRunning: !!S._ocrJobRunning,
        awOpen: !!S._awOpen,
      };
    },
  };
}
