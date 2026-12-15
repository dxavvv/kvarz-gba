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
      document.getElementById('version').textContent = 'Latest release ' + j.tag_name;
    })
    .catch(function () {});
})();
