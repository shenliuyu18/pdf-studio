// Read Out Loud: offline local TTS via Web Speech API (Windows SAPI voices in WebView2).

import "../styles/readOutLoud.css";

function splitSentences(text) {
  const raw = String(text || "").replace(/\r/g, "\n");
  const parts = raw.match(/[^。！？!?；;\n]+[。！？!?；;\n]?/g) || [];
  const out = [];
  for (const p of parts) {
    const t = p.replace(/\s+/g, " ").trim();
    if (!t) continue;
    if (out.length && t.length < 6 && (out[out.length - 1].length + t.length) < 140) {
      out[out.length - 1] += t;
      continue;
    }
    if (t.length <= 180) { out.push(t); continue; }
    let rest = t;
    while (rest.length > 180) {
      let cut = Math.max(rest.lastIndexOf("，", 170), rest.lastIndexOf(",", 170), rest.lastIndexOf(" ", 170));
      if (cut < 60) cut = 170;
      out.push(rest.slice(0, cut + 1).trim());
      rest = rest.slice(cut + 1).trim();
    }
    if (rest) out.push(rest);
  }
  return out;
}

export function initReadOutLoud(ctx) {
  const { S, invoke, setStatus } = ctx;
  const ribbonBtn = document.getElementById("btn-tts-read");
  const synth = window.speechSynthesis;

  const bar = document.createElement("div");
  bar.id = "tts-bar";
  bar.className = "hidden";
  bar.setAttribute("role", "region");
  bar.setAttribute("aria-label", "语音朗读控制栏");
  bar.innerHTML = `
    <span class="tts-dot"></span>
    <span class="tts-state-text">语音朗读</span>
    <span class="tts-now" title=""></span>
    <select class="tts-voice" title="朗读声音（本机已安装语音）"></select>
    <select class="tts-rate" title="朗读语速">
      <option value="0.8">0.8x</option>
      <option value="1">1.0x</option>
      <option value="1.2">1.2x</option>
      <option value="1.5">1.5x</option>
    </select>
    <label class="tts-next-label" title="当前页读完后自动继续下一页"><input type="checkbox" class="tts-auto-next" />连续页</label>
    <button type="button" class="tts-btn tts-pause-btn">暂停</button>
    <button type="button" class="tts-btn tts-stop-btn">停止</button>`;
  document.body.appendChild(bar);

  const stateTextEl = bar.querySelector(".tts-state-text");
  const nowEl = bar.querySelector(".tts-now");
  const voiceSel = bar.querySelector(".tts-voice");
  const rateSel = bar.querySelector(".tts-rate");
  const autoNextCb = bar.querySelector(".tts-auto-next");
  const pauseBtn = bar.querySelector(".tts-pause-btn");

  let mode = "idle";
  let chunks = [];
  let idx = 0;
  let curPage = 1;
  let pagesText = [];
  let utterToken = 0;
  let startedCount = 0;
  let endedCount = 0;
  let chosenVoiceURI = "";

  function populateVoices() {
    if (!synth) return;
    const vs = synth.getVoices() || [];
    const cur = voiceSel.value || chosenVoiceURI;
    voiceSel.textContent = "";
    for (const v of vs) {
      const o = document.createElement("option");
      o.value = v.voiceURI || v.name;
      o.textContent = `${v.name} (${v.lang})`;
      voiceSel.appendChild(o);
    }
    if (cur && [...voiceSel.options].some((o) => o.value === cur)) voiceSel.value = cur;
  }
  populateVoices();
  if (synth) synth.addEventListener?.("voiceschanged", populateVoices);

  voiceSel.addEventListener("change", () => { chosenVoiceURI = voiceSel.value; });

  function pickDefaultVoice(sampleText) {
    if (chosenVoiceURI) {
      const found = synth.getVoices().find((v) => (v.voiceURI || v.name) === chosenVoiceURI);
      if (found) return found;
    }
    const vs = synth.getVoices() || [];
    if (!vs.length) return null;
    const cjkCount = (sampleText.match(/[一-鿿]/g) || []).length;
    if (cjkCount >= 4) {
      const zh = vs.find((v) => (v.lang || "").toLowerCase().startsWith("zh-cn")) || vs.find((v) => (v.lang || "").toLowerCase().startsWith("zh"));
      if (zh) return zh;
    }
    return vs.find((v) => v.default) || vs[0];
  }

  function isModalOpen() {
    return !document.getElementById("text-modal")?.classList.contains("hidden")
      || !document.getElementById("confirm-modal")?.classList.contains("hidden")
      || !!document.getElementById("fr-preview-modal")
      || !!document.getElementById("link-manager-modal")
      || !!document.getElementById("fd-detect-modal")
      || !!document.getElementById("hotfolder-modal");
  }

  function updateUi(textMsg, nowText) {
    bar.classList.remove("hidden");
    ribbonBtn?.classList.toggle("active", mode !== "idle");
    bar.classList.toggle("is-speaking", mode === "speaking");
    stateTextEl.textContent = textMsg || (mode === "paused" ? "已暂停" : mode === "speaking" ? `正在朗读（第 ${Math.min(idx + 1, chunks.length)}/${chunks.length} 句）` : "语音朗读");
    const preview = nowText !== undefined ? nowText : (chunks[idx] || "");
    nowEl.textContent = preview;
    nowEl.title = preview;
    pauseBtn.textContent = mode === "paused" ? "继续" : "暂停";
    pauseBtn.disabled = mode === "idle";
  }

  function finishAll(msg) {
    mode = "idle";
    utterToken++;
    try { synth.cancel(); } catch {}
    ribbonBtn?.classList.remove("active");
    bar.classList.add("hidden");
    bar.classList.remove("is-speaking");
    if (msg) setStatus(msg);
  }

  function speakNext() {
    if (mode === "idle" || !synth) return;
    if (idx >= chunks.length) {
      if (autoNextCb.checked && curPage < (S.numPages || pagesText.length)) {
        curPage++;
        chunks = splitSentences(pagesText[curPage - 1] || "");
        idx = 0;
        updateUi();
        if (!chunks.length) { speakNext(); return; }
      } else {
        finishAll("语音朗读完毕");
        return;
      }
    }
    const text = chunks[idx];
    const u = new SpeechSynthesisUtterance(text);
    const voice = pickDefaultVoice(text);
    if (voice) { u.voice = voice; u.lang = voice.lang; }
    else { u.lang = "zh-CN"; }
    u.rate = parseFloat(rateSel.value || "1") || 1.0;
    const myToken = utterToken;
    mode = "speaking";
    updateUi();
    u.onstart = () => {
      if (mode === "idle" || myToken !== utterToken) return;
      startedCount++;
      updateUi(`正在朗读（第 ${idx + 1}/${chunks.length} 句）`, text);
    };
    u.onend = () => {
      if (mode === "idle" || myToken !== utterToken) return;
      endedCount++;
      idx++;
      speakNext();
    };
    u.onerror = (ev) => {
      if (mode === "idle" || myToken !== utterToken) return;
      if (ev && (ev.error === "canceled" || ev.error === "interrupted")) return;
      idx++;
      speakNext();
    };
    synth.speak(u);
  }

  async function startReading(pageNumOpt) {
    if (!synth || typeof SpeechSynthesisUtterance === "undefined") { setStatus("当前环境不支持系统语音合成"); return false; }
    if (!S.docId) { setStatus("请先打开 PDF 再使用语音朗读"); return false; }
    try { synth.cancel(); } catch {}
    utterToken++;
    const docId0 = S.docId;
    mode = "idle";
    bar.classList.remove("hidden");
    updateUi("正在准备朗读文本…", "");
    setStatus("正在提取当前页文字用于语音朗读…");
    try {
      const allText = await invoke("get_text", { docId: docId0 });
      if (S.docId !== docId0) { closeBar(); return false; }
      pagesText = Array.isArray(allText) ? allText : [];
      curPage = Math.min(Math.max(1, pageNumOpt || S.currentPage || 1), S.numPages || pagesText.length || 1);
      chunks = splitSentences(pagesText[curPage - 1] || "");
      idx = 0;
      if (!chunks.length) {
        updateUi("本页无可朗读文字", "");
        setStatus("当前页未提取到可朗读文字（扫描件请先在「转换」页执行 OCR）");
        setTimeout(() => { if (mode === "idle") bar.classList.add("hidden"); }, 2000);
        return false;
      }
      populateVoices();
      mode = "speaking";
      updateUi();
      speakNext();
      setStatus(`正在语音朗读第 ${curPage} 页（共 ${chunks.length} 句）`);
      return true;
    } catch (e) {
      closeBar();
      setStatus("语音朗读失败: " + e);
      return false;
    }
  }

  function closeBar() {
    const hadMsg = mode !== "idle";
    mode = "idle";
    utterToken++;
    try { synth && synth.cancel(); } catch {}
    ribbonBtn?.classList.remove("active");
    bar.classList.add("hidden");
    bar.classList.remove("is-speaking");
    if (hadMsg) setStatus("已停止语音朗读");
  }

  ribbonBtn.onclick = () => { if (mode !== "idle" || !bar.classList.contains("hidden")) closeBar(); else startReading(); };
  bar.querySelector(".tts-stop-btn").onclick = closeBar;
  pauseBtn.onclick = () => {
    if (mode === "speaking") {
      try { synth.pause(); } catch {}
      mode = "paused";
      updateUi("已暂停");
    } else if (mode === "paused") {
      try { synth.resume(); } catch {}
      mode = "speaking";
      updateUi();
    }
  };
  window.addEventListener("pdfstudio:doc-context-change", () => { if (mode !== "idle") closeBar(); });
  window.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || bar.classList.contains("hidden") || isModalOpen()) return;
    e.preventDefault(); e.stopPropagation(); closeBar();
  }, true);

  return {
    start: startReading,
    stop: closeBar,
    pause: () => { if (mode === "speaking") { synth.pause(); mode = "paused"; updateUi("已暂停"); } },
    resume: () => { if (mode === "paused") { synth.resume(); mode = "speaking"; updateUi(); } },
    state: () => mode,
    startedCount: () => startedCount,
    endedCount: () => endedCount,
    current: () => idx,
    total: () => chunks.length,
  };
}
