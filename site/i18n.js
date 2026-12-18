// Language switcher. English is the default and lives in the HTML itself (so the page works
// without JavaScript and for search engines); this file only holds the other languages.
// The choice is remembered in localStorage and can be forced with ?lang=xx (e.g. ?lang=de).
(function () {
  "use strict";

  var LANGS = [
    ["en", "English"], ["zh", "中文"], ["es", "Español"], ["fr", "Français"], ["it", "Italiano"],
    ["pt", "Português"], ["de", "Deutsch"], ["nl", "Nederlands"], ["sv", "Svenska"], ["pl", "Polski"],
    ["ja", "日本語"], ["ko", "한국어"], ["ru", "Русский"], ["tr", "Türkçe"]
  ];
  var HTML_LANG = { zh: "zh-Hans" };
  var STORE = "kvarz-lang";

  // Texts that have no element of their own in the HTML (English values).
  var EN_EXTRA = {
    latest: "Latest release", lb_label: "Enlarged screenshot", lb_close: "Close", lang_label: "Language"
  };

  var T = window.KVARZ_T || {};

  var root = document.documentElement;
  var current = "en";
  var en = {};       // English texts captured from the HTML itself
  var enAlt = {};
  var els = Array.prototype.slice.call(document.querySelectorAll("[data-i18n]"));
  var alts = Array.prototype.slice.call(document.querySelectorAll("[data-i18n-alt]"));
  var meta = document.querySelector('meta[name="description"]');

  els.forEach(function (el) { en[el.getAttribute("data-i18n")] = el.innerHTML; });
  alts.forEach(function (el) { enAlt[el.getAttribute("data-i18n-alt")] = el.getAttribute("alt"); });
  en.title = document.title;
  en.desc = meta ? meta.getAttribute("content") : "";
  Object.keys(EN_EXTRA).forEach(function (k) { en[k] = EN_EXTRA[k]; });

  function tr(key, lang) {
    var l = lang || current;
    return (l !== "en" && T[l] && T[l][key]) || en[key] || "";
  }

  function known(code) {
    return LANGS.some(function (l) { return l[0] === code; });
  }

  function pick() {
    var m = /[?&]lang=([a-zA-Z-]+)/.exec(location.search);
    var q = m && m[1].toLowerCase().split("-")[0];
    if (q && known(q)) return q;
    try {
      var s = localStorage.getItem(STORE);
      if (s && known(s)) return s;
    } catch (e) { /* storage may be blocked */ }
    return "en";
  }

  // ---- the switcher in the navigation bar ----
  var nav = document.querySelector(".nav nav");
  var box = document.createElement("div");
  box.className = "lang";
  var btn = document.createElement("button");
  btn.type = "button";
  btn.className = "lang-btn";
  btn.setAttribute("aria-haspopup", "true");
  btn.setAttribute("aria-expanded", "false");
  btn.innerHTML = '<svg viewBox="0 0 24 24" width="16" height="16" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c2.6 2.6 4 5.6 4 9s-1.4 6.4-4 9c-2.6-2.6-4-5.6-4-9s1.4-6.4 4-9z"/></svg><span class="lang-cur"></span><svg class="caret" viewBox="0 0 10 6" width="10" height="6" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M1 1l4 4 4-4"/></svg>';
  var menu = document.createElement("ul");
  menu.className = "lang-menu";
  menu.setAttribute("role", "menu");
  LANGS.forEach(function (l) {
    var li = document.createElement("li");
    li.setAttribute("role", "none");
    var b = document.createElement("button");
    b.type = "button";
    b.setAttribute("role", "menuitemradio");
    b.setAttribute("lang", HTML_LANG[l[0]] || l[0]);
    b.setAttribute("data-code", l[0]);
    b.textContent = l[1];
    b.addEventListener("click", function () { choose(l[0]); close(true); });
    li.appendChild(b);
    menu.appendChild(li);
  });
  box.appendChild(btn);
  box.appendChild(menu);
  if (nav) {
    var wrap = document.createElement("div");
    wrap.className = "nav-right";
    nav.parentNode.insertBefore(wrap, nav);
    wrap.appendChild(nav);
    wrap.appendChild(box);
  }

  function setOpen(on) {
    box.classList.toggle("open", on);
    btn.setAttribute("aria-expanded", on ? "true" : "false");
  }
  function close(refocus) {
    setOpen(false);
    if (refocus) btn.focus();
  }
  function items() { return Array.prototype.slice.call(menu.querySelectorAll("button")); }

  btn.addEventListener("click", function () {
    var on = !box.classList.contains("open");
    setOpen(on);
    if (on) {
      var sel = menu.querySelector('[aria-checked="true"]') || menu.querySelector("button");
      sel.focus();
    }
  });
  document.addEventListener("click", function (e) { if (!box.contains(e.target)) setOpen(false); });
  box.addEventListener("keydown", function (e) {
    if (e.key === "Escape" && box.classList.contains("open")) { e.preventDefault(); close(true); return; }
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    e.preventDefault();
    if (!box.classList.contains("open")) { btn.click(); return; }
    var list = items(), i = list.indexOf(document.activeElement);
    i = e.key === "ArrowDown" ? (i + 1) % list.length : (i - 1 + list.length) % list.length;
    list[i].focus();
  });

  // ---- applying a language ----
  function apply(lang) {
    current = lang;
    els.forEach(function (el) {
      el.innerHTML = tr(el.getAttribute("data-i18n"), lang);
    });
    alts.forEach(function (el) {
      var k = el.getAttribute("data-i18n-alt");
      el.setAttribute("alt", (lang !== "en" && T[lang] && T[lang][k]) || enAlt[k]);
    });
    document.title = tr("title", lang);
    if (meta) meta.setAttribute("content", tr("desc", lang));
    root.setAttribute("lang", HTML_LANG[lang] || lang);
    var name = (LANGS.filter(function (l) { return l[0] === lang; })[0] || LANGS[0])[1];
    btn.querySelector(".lang-cur").textContent = name;
    btn.setAttribute("aria-label", tr("lang_label", lang) + ": " + name);
    items().forEach(function (b) {
      b.setAttribute("aria-checked", b.getAttribute("data-code") === lang ? "true" : "false");
    });
    refreshVersion();
    document.dispatchEvent(new CustomEvent("kvarz:lang", { detail: { lang: lang } }));
  }

  // site.js stores the live release tag in #version[data-tag]; the label around it is translated here.
  function refreshVersion() {
    var v = document.getElementById("version");
    if (v && v.getAttribute("data-tag")) {
      v.textContent = tr("latest") + " " + v.getAttribute("data-tag");
    }
  }
  document.addEventListener("kvarz:version", refreshVersion);

  function choose(lang) {
    apply(lang);
    try { localStorage.setItem(STORE, lang); } catch (e) { /* ignore */ }
    // Keep the address shareable: ?lang=xx (English = no parameter).
    try {
      var q = location.search.replace(/([?&])lang=[^&#]*&?/, "$1").replace(/[?&]$/, "");
      if (lang !== "en") q += (q ? "&" : "?") + "lang=" + lang;
      history.replaceState(null, "", location.pathname + q + location.hash);
    } catch (e) { /* ignore */ }
  }

  window.KvarzI18n = { t: function (k) { return tr(k); }, get lang() { return current; } };
  apply(pick());
})();
