// Translated label from i18n.js (falls back to English if it is missing).
function L(key, fallback) {
  return (window.KvarzI18n && window.KvarzI18n.t(key)) || fallback;
}

// Lightbox: click a screenshot to enlarge it; close with the X, a click outside
// the picture, or Escape.
(function () {
  var shots = document.querySelectorAll('img.zoomable');
  if (!shots.length) return;
  var box = document.createElement('div');
  box.className = 'lightbox';
  box.setAttribute('role', 'dialog');
  box.setAttribute('aria-modal', 'true');
  box.innerHTML = '<button class="lb-close" type="button">&times;</button>' +
    '<img alt=""><div class="lb-caption"></div>';
  document.body.appendChild(box);
  var big = box.querySelector('img'), cap = box.querySelector('.lb-caption');
  var closeBtn = box.querySelector('.lb-close'), last = null;
  function labels() {
    box.setAttribute('aria-label', L('lb_label', 'Enlarged screenshot'));
    closeBtn.setAttribute('aria-label', L('lb_close', 'Close'));
  }
  labels();
  document.addEventListener('kvarz:lang', labels);

  function open(img) {
    last = img;
    big.src = img.currentSrc || img.src;
    big.alt = img.alt;
    var fc = img.closest('figure') && img.closest('figure').querySelector('figcaption');
    cap.textContent = fc ? fc.textContent : img.alt;
    box.classList.add('open');
    document.body.classList.add('lb-open');
    closeBtn.focus();
  }
  function close() {
    box.classList.remove('open');
    document.body.classList.remove('lb-open');
    if (last) last.focus({ preventScroll: true });
  }

  shots.forEach(function (img) {
    img.tabIndex = 0;
    img.setAttribute('role', 'button');
    img.addEventListener('click', function () { open(img); });
    img.addEventListener('keydown', function (e) {
      if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); open(img); }
    });
  });
  // A click anywhere except on the enlarged picture closes it.
  box.addEventListener('click', function (e) { if (e.target !== big) close(); });
  document.addEventListener('keydown', function (e) {
    if (e.key === 'Escape' && box.classList.contains('open')) close();
  });
})();

// Fills in the live release version and fixes repo links when the page is
// served from GitHub Pages (https://<owner>.github.io/<repo>/).
(function () {
  var host = location.hostname, parts = location.pathname.split('/').filter(Boolean);
  var repo = null;
  if (host.endsWith('.github.io') && parts.length) repo = host.split('.')[0] + '/' + parts[0];
  if (!repo) return; // the workflow already substituted __REPO__ at build time
  document.querySelectorAll('a[href*="github.com/__REPO__"]').forEach(function (a) {
    a.href = a.href.replace('__REPO__', repo);
  });
  fetch('https://api.github.com/repos/' + repo + '/releases/latest')
    .then(function (r) { return r.ok ? r.json() : null; })
    .then(function (j) {
      if (!j || !j.tag_name) return;
      var v = document.getElementById('version');
      v.setAttribute('data-tag', j.tag_name);
      // i18n.js renders "<translated label> <tag>"; without it fall back to English.
      if (window.KvarzI18n) document.dispatchEvent(new Event('kvarz:version'));
      else v.textContent = 'Latest release ' + j.tag_name;
    })
    .catch(function () {});
})();
