(async () => {
  const { invoke } = window.__TAURI__.core;
  const { listen } = window.__TAURI__.event;
  const $ = (id) => document.getElementById(id);
  const ICONS = window.ICONS;

  let snap = null;
  let lang = "en";
  let view = "main";
  let error = ""; // last action error (i18n key)
  let srcOpen = false; // on air: the app list is unfolded to switch the source
  let langValue = "auto";
  const levels = new Array(20).fill(0); // level history for the live meter
  const L = () => window.I18N[lang] || window.I18N.en;

  // ---------- platform look ----------
  async function initPlatform() {
    let p = { os: "windows", backdrop: false, accentOnLight: "", accentOnDark: "" };
    try { p = await invoke("get_platform"); } catch (e) {}
    const root = document.documentElement;
    root.classList.add("win");
    root.classList.toggle("backdrop", !!p.backdrop);
    if (p.accentOnLight) root.style.setProperty("--accent-on-light", p.accentOnLight);
    if (p.accentOnDark) root.style.setProperty("--accent-on-dark", p.accentOnDark);
  }
  function icons(scope = document) {
    scope.querySelectorAll("[data-ico]").forEach((el) => {
      if (el.dataset.icoDone === el.dataset.ico) return;
      el.innerHTML = ICONS[el.dataset.ico] || "";
      el.dataset.icoDone = el.dataset.ico;
    });
  }

  // ---------- size ----------
  let lastHeight = 0, resizePending = false;
  function measure() { return Math.ceil($("root").getBoundingClientRect().height); }
  function resize(force) {
    if (force) lastHeight = 0;
    if (resizePending) return;
    resizePending = true;
    const run = () => {
      if (!resizePending) return;
      resizePending = false;
      const h = measure();
      if (h === lastHeight) return;
      lastHeight = h;
      invoke("set_popup_height", { height: h }).catch(() => {});
    };
    requestAnimationFrame(run);
    setTimeout(run, 120);
  }
  new ResizeObserver(() => resize()).observe($("root"));

  // ---------- helpers ----------
  const COLORS = ["#1DB954", "#4285F4", "#E07B00", "#5865F2", "#D35DB8", "#3BB273", "#C42B1C", "#8A5CFF"];
  function appColor(key) { let h = 0; for (const c of key) h = (h * 31 + c.charCodeAt(0)) >>> 0; return COLORS[h % COLORS.length]; }
  function badge(app, cls = "") {
    const b = document.createElement("span");
    b.className = "badge " + cls;
    b.style.background = appColor(app.key);
    b.textContent = (app.name.trim()[0] || "?").toUpperCase();
    return b;
  }
  function trackOf(key) { const t = (snap?.tracks || []).find((x) => x[0] === key); return t ? t[1] : null; }
  function fmtDur(ms) { const s = Math.max(0, Math.floor(ms / 1000)); const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), x = s % 60; return (h ? h + ":" + String(m).padStart(2, "0") : m) + ":" + String(x).padStart(2, "0"); }
  function setText(el, txt) { if (el.textContent !== txt) el.textContent = txt; }
  function applyLang() {
    document.documentElement.lang = lang;
    document.querySelectorAll("[data-t]").forEach((el) => { const v = L()[el.dataset.t]; if (typeof v === "string") setText(el, v); });
    $("copyBtn").title = L().copy; $("copyBtn").setAttribute("aria-label", L().copy);
    $("rotateBtn").title = L().rotate; $("rotateBtn").setAttribute("aria-label", L().rotate);
    $("gearBtn").title = L().settings; $("gearBtn").setAttribute("aria-label", L().settings);
    $("backBtn").setAttribute("aria-label", L().settings);
  }

  // ---------- render ----------
  function render() {
    if (!snap) return;
    if (snap.lang !== lang) { lang = snap.lang; applyLang(); }
    const s = snap, T = L();
    const live = s.live;

    // header pill
    $("pill").classList.toggle("live", live);
    setText($("pillText"), live ? `${T.onAir} · ${fmtDur(Date.now() - s.liveSince)}` : T.offAir);

    // banner
    let banner = "", bannerBtn = "";
    if (s.server.status === "unset") { banner = T.bannerSetup; bannerBtn = T.openSettings; }
    else if (!live && s.stopReason === "closed") banner = T.bannerClosed;
    else if (!live && s.stopReason === "capture") banner = T.bannerCapture;
    else if (live && (s.apps.find((a) => a.key === s.selected) || {}).muted) banner = T.bannerMuted;
    else if (error) banner = T[error] || error;
    $("banner").classList.toggle("hidden", !banner);
    setText($("bannerText"), banner);
    $("bannerBtn").classList.toggle("hidden", !bannerBtn);
    setText($("bannerBtn"), bannerBtn);

    if (!live) srcOpen = false;
    $("srcBox").classList.toggle("hidden", !live);
    $("npBox").classList.toggle("hidden", !live);
    $("pick").classList.toggle("hidden", live && !srcOpen);
    $("pickLabel").classList.toggle("hidden", live);
    $("srcBtn").setAttribute("aria-expanded", String(srcOpen));
    if (!live || srcOpen) renderList();
    if (live) renderLive();

    // option
    $("showTrack").checked = !!s.settings.showTrack;

    // link
    const hasLink = !!s.link;
    $("linkField").classList.toggle("pending", !hasLink);
    setText($("linkText"), hasLink ? s.link.replace(/^https?:\/\//, "") : T.linkPending);
    $("linkField").title = hasLink ? s.link : "";
    $("copyBtn").disabled = !hasLink;
    $("rotateBtn").disabled = s.server.status !== "ok";

    // listeners (while connected)
    const ls = s.server.listeners || [];
    const showL = live || ls.length > 0;
    $("listenersBox").classList.toggle("hidden", !showL);
    if (showL) {
      setText($("lCount"), T.of(ls.length, s.server.max || 20));
      $("noListeners").classList.toggle("hidden", ls.length > 0);
      $("chips").classList.toggle("hidden", ls.length === 0);
      const chips = $("chips");
      const sig = ls.map((l) => l.id + l.name).join("|") + lang;
      if (chips.dataset.sig !== sig) {
        chips.dataset.sig = sig;
        chips.textContent = "";
        const avColors = ["#F2B84B", "#F08BD6", "#7ED492", "#8EC5FF", "#FFB38A", "#C3A6FF"];
        ls.forEach((l, i) => {
          const c = document.createElement("span"); c.className = "chip";
          const av = document.createElement("span"); av.className = "av"; av.style.background = avColors[i % avColors.length]; av.textContent = (l.name.trim()[0] || "?").toUpperCase();
          const n = document.createElement("span"); n.textContent = l.name;
          const x = document.createElement("button"); x.type = "button"; x.title = T.kick(l.name); x.setAttribute("aria-label", T.kick(l.name));
          x.innerHTML = `<span>${ICONS.dismiss}</span>`;
          x.onclick = () => invoke("kick", { id: l.id });
          c.append(av, n, x); chips.append(c);
        });
      }
      setText($("quality"), live ? T.quality(s.kbps) : "");
    }

    // main button
    const go = $("goBtn");
    go.classList.toggle("stop", live);
    $("goIco").innerHTML = live ? ICONS.stop : ICONS.play;
    setText($("goText"), live ? T.stop : T.start);
    go.disabled = !live && (!s.selected || s.server.status === "unset");

    // footer
    const st = s.server.status;
    const dot = $("srvDot");
    dot.className = st === "ok" ? "ok" : st === "connecting" ? "warn" : st === "unset" ? "" : "bad";
    let txt = T.srv[st] || st;
    if (st === "ok" && s.server.rtt != null) txt += ` · ${T.rtt(s.server.rtt)}`;
    if (st === "error" && s.server.message) $("srvText").title = s.server.message; else $("srvText").title = "";
    setText($("srvText"), txt);
  }

  function renderList() {
    const s = snap, T = L();
    const list = $("appList");
    $("noApps").classList.toggle("hidden", s.apps.length > 0);
    // Rebuild only when the set of apps or the selection changed; update levels in place.
    const sig = s.apps.map((a) => a.key).join("|") + "#" + s.selected + lang;
    if (list.dataset.sig !== sig) {
      list.dataset.sig = sig;
      list.textContent = "";
      for (const a of s.apps) {
        const b = document.createElement("button");
        b.type = "button"; b.className = "app" + (a.key === s.selected ? " sel" : "");
        b.setAttribute("role", "radio"); b.setAttribute("aria-checked", String(a.key === s.selected));
        b.dataset.key = a.key;
        const radio = document.createElement("span"); radio.className = "radio";
        const col = document.createElement("span"); col.className = "col";
        const name = document.createElement("span"); name.className = "name ellipsis"; name.textContent = a.name;
        const sub = document.createElement("span"); sub.className = "sub ellipsis"; sub.dataset.role = "sub";
        col.append(name, sub);
        const mini = document.createElement("span"); mini.className = "mini";
        for (let i = 0; i < 5; i++) mini.append(document.createElement("i"));
        b.append(radio, badge(a), col, mini);
        b.onclick = () => {
          error = "";
          srcOpen = false;
          invoke("select_app", { key: a.key }).catch((e) => { error = e === "not_running" ? "errNotRunning" : String(e); render(); });
          render();
        };
        list.append(b);
      }
    }
    const shape = [0.45, 0.85, 0.6, 1, 0.35];
    for (const b of list.children) {
      const a = s.apps.find((x) => x.key === b.dataset.key);
      if (!a) continue;
      const tr = trackOf(a.key);
      let sub;
      if (tr && tr.title) sub = tr.artist ? `${tr.title} – ${tr.artist}` : tr.title;
      else if (a.pid === 0 && !a.active) sub = T.notRunning;
      else if (a.level > 0.001) sub = T.playing;
      else sub = a.active ? T.silent : T.paused;
      setText(b.querySelector('[data-role="sub"]'), sub);
      b.classList.toggle("quiet", !(a.level > 0.001 || a.active));
      const lv = Math.min(1, Math.sqrt(a.level) * 1.2);
      [...b.querySelector(".mini").children].forEach((i, k) => { i.style.height = Math.max(2, Math.round(14 * lv * shape[k])) + "px"; });
      b.querySelector(".mini").style.visibility = a.level > 0.001 ? "visible" : "hidden";
    }
  }

  function renderLive() {
    const s = snap, T = L();
    const cur = s.apps.find((a) => a.key === s.selected) || { key: s.selected, name: s.selected };
    if ($("srcBtn").dataset.sig !== cur.key + cur.name) {
      $("srcBtn").dataset.sig = cur.key + cur.name;
      $("selBadge").replaceWith(Object.assign(badge(cur, "sm"), { id: "selBadge" }));
      setText($("srcName"), cur.name);
    }
    const tr = trackOf(s.selected);
    const app = s.apps.find((a) => a.key === s.selected);
    if (!s.settings.showTrack) { setText($("npTitle"), app ? app.name : ""); setText($("npArtist"), T.hidden); }
    else if (tr && tr.title) { setText($("npTitle"), tr.title); setText($("npArtist"), tr.artist || (app ? app.name : "")); }
    else { setText($("npTitle"), app ? app.name : ""); setText($("npArtist"), T.noTrack); }
    // live meter: recent levels, newest on the right
    const m = $("meter");
    if (m.children.length !== levels.length) { m.textContent = ""; levels.forEach(() => m.append(document.createElement("i"))); }
    [...m.children].forEach((i, k) => { i.style.height = Math.max(2, Math.round(16 * Math.min(1, Math.sqrt(levels[k]) * 1.25))) + "px"; });
  }

  function apply(s) {
    snap = s;
    levels.push(s.live ? s.level : 0); levels.shift();
    render();
  }

  // ---------- actions ----------
  $("goBtn").onclick = async () => {
    error = "";
    try { await invoke("set_live", { on: !snap.live }); }
    catch (e) { error = e === "no_app" ? "errNoApp" : e === "not_running" ? "errNotRunning" : String(e); render(); }
  };
  $("srcBtn").onclick = () => { srcOpen = !srcOpen; render(); };
  $("showTrack").onchange = (e) => invoke("set_show_track", { on: e.target.checked });
  let copyTimer;
  $("copyBtn").onclick = async () => {
    const ok = await invoke("copy_link").catch(() => false);
    if (!ok) return;
    const ico = $("copyIco");
    ico.dataset.ico = "check"; icons($("copyBtn"));
    $("copyBtn").classList.add("done"); $("copyBtn").title = L().copied;
    clearTimeout(copyTimer);
    copyTimer = setTimeout(() => { ico.dataset.ico = "copy"; icons($("copyBtn")); $("copyBtn").classList.remove("done"); $("copyBtn").title = L().copy; }, 1500);
  };
  $("rotateBtn").onclick = () => $("rotateConfirm").classList.remove("hidden");
  $("rotateNo").onclick = () => $("rotateConfirm").classList.add("hidden");
  $("rotateYes").onclick = () => { $("rotateConfirm").classList.add("hidden"); invoke("rotate_key"); };
  $("bannerBtn").onclick = () => showView("settings");
  $("gearBtn").onclick = () => showView("settings");
  $("backBtn").onclick = () => showView("main");
  $("quitBtn").onclick = () => invoke("quit_app");

  // ---------- settings ----------
  function fillSettings() {
    const s = snap.settings;
    $("sServer").value = s.server;
    $("sToken").value = "";
    $("sToken").placeholder = snap.hasToken ? "••••••••" : "";
    setText($("tokenHint"), snap.hasToken ? L().tokenSaved : L().tokenNone);
    $("sHost").value = s.hostName;
    setLangSeg(s.lang);
    $("sAutostart").checked = !!s.autostart;
    $("sNotify").checked = s.notifyListeners !== false;
    $("saveError").classList.add("hidden");
    setText($("version"), L().version(snap.version));
    setText($("saveBtn"), L().save);
  }
  function setLangSeg(v) {
    langValue = v;
    $("sLang").querySelectorAll("button").forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.v === v)));
  }
  $("sLang").querySelectorAll("button").forEach((b) => (b.onclick = () => setLangSeg(b.dataset.v)));
  function showView(v) {
    view = v;
    $("v-main").classList.toggle("hidden", v !== "main");
    $("v-settings").classList.toggle("hidden", v !== "settings");
    if (v === "settings") { fillSettings(); setTimeout(() => (snap.settings.server ? $("sHost") : $("sServer")).focus(), 30); }
    resize(true);
  }
  $("settingsForm").onsubmit = async (e) => {
    e.preventDefault();
    const tok = $("sToken").value;
    const settings = { ...snap.settings, server: $("sServer").value, hostName: $("sHost").value, lang: langValue, autostart: $("sAutostart").checked, notifyListeners: $("sNotify").checked };
    try {
      const s = await invoke("save_settings", { settings, token: tok ? tok : null });
      apply(s);
      fillSettings();
      setText($("saveBtn"), L().saved);
      setTimeout(() => { if (view === "settings") showView("main"); }, 600);
    } catch (err) {
      $("saveError").textContent = String(err);
      $("saveError").classList.remove("hidden");
    }
  };

  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      if (view === "settings") showView("main");
      else if (srcOpen) { srcOpen = false; render(); }
      else invoke("hide_popup");
    }
  });
  document.addEventListener("contextmenu", (e) => e.preventDefault());

  // ---------- wiring ----------
  await initPlatform();
  icons();
  listen("snapshot", (e) => apply(e.payload));
  listen("popup-prepare", async (e) => {
    const { id, snapshot } = e.payload;
    if (view === "settings" && snapshot.settings.server) showView("main");
    $("rotateConfirm").classList.add("hidden");
    srcOpen = false;
    apply(snapshot);
    const height = measure();
    let shown = false;
    try { shown = await invoke("reveal_popup", { id, height }); } catch (err) {}
    if (shown) lastHeight = height; else resize(true);
    initPlatform();
  });
  // The on-air timer ticks even when nothing else changes.
  setInterval(() => { if (snap && snap.live && !document.hidden) render(); }, 1000);
  apply(await invoke("get_snapshot"));
  applyLang();
  render();
})();
