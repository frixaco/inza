// Behaviour for the Inza design system reference page.
(() => {
  const $ = (s, r = document) => r.querySelector(s);
  const $$ = (s, r = document) => [...r.querySelectorAll(s)];
  const isMac = /Mac|iPhone|iPad/.test(navigator.platform);
  const fmt = (n) => n.toLocaleString("en-US");

  // ── Theme ──────────────────────────────────────────────
  const toggle = $("#theme-toggle");
  const setTheme = (t) => {
    document.documentElement.dataset.theme = t;
    // The button names the theme it switches to; pressed means night is on.
    toggle.textContent = t === "light" ? "Night" : "Cream";
    toggle.setAttribute("aria-pressed", String(t === "dark"));
    toggle.setAttribute("aria-label", t === "light" ? "Switch to night theme" : "Switch to cream theme");
    localStorage.setItem("inza-alt-cream-theme", t);
  };
  setTheme(localStorage.getItem("inza-alt-cream-theme") || "light");
  toggle.addEventListener("click", () => setTheme(document.documentElement.dataset.theme === "light" ? "dark" : "light"));

  if (!isMac) $$("[data-mod-k]").forEach((el) => (el.textContent = "Ctrl K"));

  // ── Segmented meters ───────────────────────────────────
  const paintMeter = (el, n, on, cur = false) => {
    el.replaceChildren(...Array.from({ length: n }, (_, i) => {
      const seg = document.createElement("i");
      if (i < on) seg.className = "on";
      else if (cur && i === on) seg.className = "cur";
      return seg;
    }));
  };
  $$(".meter[data-n]").forEach((el) => paintMeter(el, +el.dataset.n, +el.dataset.on, el.hasAttribute("data-cur")));

  // ── Daily limits ───────────────────────────────────────
  $$(".setting[data-usage]").forEach((row) => {
    const input = $("input", row), meter = $(".meter", row);
    const [count, unit] = $$(".readout > span:first-child > *", row);
    const left = $(".usage-left", row);
    const done = +row.dataset.usage;
    const update = () => {
      const limit = Math.max(0, Math.min(9999, Math.floor(+input.value || 0)));
      const used = Math.min(done, limit);
      const segs = Math.max(1, Math.min(limit, 48));
      const full = limit > 0 && used >= limit;
      meter.classList.toggle("meter--hard", full);
      paintMeter(meter, segs, limit ? Math.round((used / limit) * segs) : 0);
      count.textContent = `${fmt(used)} / ${fmt(limit)}`;
      unit.textContent = row.dataset.unit;
      left.textContent = full ? "Limit reached" : `${fmt(limit - used)} left`;
      left.classList.toggle("c-hard", full);
    };
    input.addEventListener("input", update);
    input.addEventListener("keydown", (e) => e.stopPropagation());
    update();
  });

  // ── Switch ─────────────────────────────────────────────
  $$(".switch").forEach((sw) => sw.addEventListener("click", () => sw.setAttribute("aria-checked", String(sw.getAttribute("aria-checked") !== "true"))));

  // ── Tabs: filters, roving focus ────────────────────────
  $$("[role=tablist]").forEach((list) => {
    const tabs = $$("[role=tab]", list);
    const select = (t) => {
      tabs.forEach((x) => { x.setAttribute("aria-selected", String(x === t)); x.tabIndex = x === t ? 0 : -1; });
      t.focus(); t.scrollIntoView({ block: "nearest", inline: "nearest" });
    };
    tabs.forEach((t, i) => {
      t.addEventListener("click", () => select(t));
      t.addEventListener("keydown", (e) => {
        const d = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
        if (d) { e.preventDefault(); select(tabs[(i + d + tabs.length) % tabs.length]); }
      });
    });
  });

  // ── GradeBar ───────────────────────────────────────────
  const grades = $$(".grade");
  const press = (g) => {
    grades.forEach((x) => { x.classList.toggle("is-pressed", x === g); x.setAttribute("aria-pressed", String(x === g)); });
    if (live?.classList.contains("is-revealed")) setTimeout(() => reveal(false), 260);
  };

  // ── Live card: Space or the answer bar flips it ───────
  const live = $("#live-card");
  const revealBtn = $("[data-reveal]");
  const reveal = (on = !live.classList.contains("is-revealed")) => {
    live.classList.toggle("is-revealed", on);
    $("[data-reveal-label]", revealBtn).textContent = on ? "Hide answer" : "Show answer";
  };
  revealBtn.addEventListener("click", () => reveal());
  grades.forEach((g) => g.addEventListener("click", () => press(g)));

  // ── Danger confirm ─────────────────────────────────────
  $$("[data-confirm]").forEach((b) => {
    const label = b.textContent; let timer;
    const reset = () => { b.classList.remove("is-confirm"); b.textContent = label; };
    b.addEventListener("click", () => {
      clearTimeout(timer);
      if (b.classList.contains("is-confirm")) return reset();
      b.classList.add("is-confirm"); b.textContent = b.dataset.confirm;
      timer = setTimeout(reset, 3000);
    });
    b.addEventListener("blur", reset);
  });

  // ── Heatmap: 22 weeks, oldest first, columns are weeks ─
  const weeks = [
    "1020210", "2020023", "0124214", "0310013", "1221200", "1321221", "3312233", "1402302", "0232313", "2223422", "0324311",
    "2020003", "0113022", "3331213", "4001122", "1021243", "2220333", "3110200", "1010000", "1032011", "1034220", "0113---",
  ];
  const heat = $("#heatmap");
  weeks.forEach((w) => [...w].forEach((c) => {
    const cell = document.createElement("i");
    cell.className = c === "-" ? "is-future" : `h${c}`;
    heat.append(cell);
  }));
  heat.children[21 * 7 + 3].classList.add("is-today");
  heat.parentElement.scrollLeft = heat.parentElement.scrollWidth;

  // ── Command palette ────────────────────────────────────
  const commands = [
    { verb: "Study", deck: "Kaishi 1.5k", meta: "107 left" },
    { verb: "Browse", deck: "Kaishi 1.5k", meta: "18 · 6 · 83" },
    { verb: "Reset", deck: "Kaishi 1.5k", rest: " progress", meta: "1,501 notes" },
    { verb: "Study", deck: "Pharmacology · Antibiotics", meta: "15 left" },
    { verb: "Study", deck: "Genki II", meta: "42 left" },
    { verb: "Import", deck: "deck package…", meta: "" },
  ];
  const esc = (s) => s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
  const tpl = $("#palette-template");

  const mountPalette = (root, onClose) => {
    root.append(tpl.content.cloneNode(true));
    const input = $("input", root), list = $(".palette__list", root);
    let sel = 0, items = [];
    const render = () => {
      const q = input.value.trim().toLowerCase();
      items = commands.filter((c) => !q || c.deck.toLowerCase().includes(q) || c.verb.toLowerCase().startsWith(q));
      sel = Math.min(sel, Math.max(items.length - 1, 0));
      list.innerHTML = items.length ? items.map((c, i) => {
        const at = q ? c.deck.toLowerCase().indexOf(q) : -1;
        const deck = at < 0 ? esc(c.deck) : esc(c.deck.slice(0, at)) + `<b>${esc(c.deck.slice(at, at + q.length))}</b>` + esc(c.deck.slice(at + q.length));
        return `<li class="palette__item" role="option" aria-selected="${i === sel}" data-i="${i}"><span>${c.verb} ${deck}${c.rest || ""}</span><span class="t-meta">${c.meta}</span><kbd class="kbd">↵</kbd></li>`;
      }).join("") : `<li class="palette__empty">No deck or command matches “${esc(input.value)}”.</li>`;
    };
    const move = (d) => { if (!items.length) return; sel = (sel + d + items.length) % items.length; render(); $("[aria-selected=true]", list)?.scrollIntoView({ block: "nearest" }); };
    input.addEventListener("input", () => { sel = 0; render(); });
    input.addEventListener("keydown", (e) => {
      e.stopPropagation();
      if (e.key === "ArrowDown") { e.preventDefault(); move(1); }
      else if (e.key === "ArrowUp") { e.preventDefault(); move(-1); }
      else if (e.key === "Escape") { if (onClose) onClose(); else { input.value = ""; render(); } }
      else if (e.key === "Enter") flash($("[aria-selected=true]", list));
    });
    list.addEventListener("mousemove", (e) => { const li = e.target.closest("[data-i]"); if (li && +li.dataset.i !== sel) { sel = +li.dataset.i; render(); } });
    list.addEventListener("click", (e) => { const li = e.target.closest("[data-i]"); if (li) flash(li); });
    input.value = root.dataset.query || "";
    render();
    return input;
  };

  const flash = (el) => {
    if (!el) return;
    el.animate([{ opacity: 0.55 }, { opacity: 1 }], { duration: 180, easing: "ease-out" });
  };

  $$(".palette-stage [data-palette]").forEach((p) => mountPalette(p));
  const modal = $("#palette-modal");
  let lastFocus = null;
  const closeModal = () => { modal.hidden = true; lastFocus?.focus(); };
  const modalInput = mountPalette($("[data-palette]", modal), closeModal);
  const openModal = () => { lastFocus = document.activeElement; modal.hidden = false; modalInput.select(); modalInput.focus(); };
  modal.addEventListener("mousedown", (e) => { if (e.target === modal) closeModal(); });
  $$("[data-open-palette]").forEach((b) => b.addEventListener("click", openModal));

  // ── Keyboard: every action shows its key ──────────────
  const pressKey = (el) => {
    if (!el) return;
    // Push it flat for a beat, the same as a mouse press.
    el.classList.add("is-down");
    setTimeout(() => el.classList.remove("is-down"), 140);
  };
  document.addEventListener("keydown", (e) => {
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") { e.preventDefault(); modal.hidden ? openModal() : closeModal(); return; }
    if (e.metaKey || e.ctrlKey || e.altKey || !modal.hidden) return;
    if (e.target.closest("input, textarea")) return;
    const g = grades.find((x) => x.dataset.grade === e.key);
    if (g) { press(g); pressKey(g); return; }
    const onButton = e.target.closest("button, a");
    if ((e.key === " " || e.key === "Enter") && onButton) return;
    if (e.key === " ") { e.preventDefault(); reveal(); pressKey(revealBtn); return; }
    const b = $$("[data-key]").find((x) => x.dataset.key === e.key.toLowerCase() || x.dataset.key === e.key);
    if (b) { e.preventDefault(); pressKey(b); }
  });
})();
