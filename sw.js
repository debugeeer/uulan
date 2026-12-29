// The page on a website (tools/package-web.sh fills in the two): kept here whole, so that it starts at
// once. A new version is fetched meanwhile, and is there once no page of the old one is open.

const NOW = 'uulan-394f3415ba65d492', ALL = ['./','app.webmanifest','bar.js','controls.js','dom.js','engine.js','far.js','files.js','home.js','icon.png','index.html','input.js','layout.js','main.js','menu.js','panel.js','pc_keyboard.js','phone.js','save.js','sound.js','style.css','theme.js','touch.js','video.js','viewer.wasm'];

addEventListener('install', (e) => {
  e.waitUntil(caches.open(NOW).then((c) => c.addAll(ALL.map((f) => new Request(f, { cache: 'reload' })))));
});
addEventListener('activate', (e) => {
  // (Other pages of the same address may keep something, too.)
  const old = (name) => name.startsWith('uulan-') && name !== NOW;
  e.waitUntil(caches.keys().then((names) => Promise.all(names.filter(old).map((n) => caches.delete(n)))));
});
addEventListener('fetch', (e) => {
  const { method, url } = e.request;
  if (method !== 'GET' || !url.startsWith(registration.scope)) return;
  e.respondWith(caches.open(NOW).then((c) => c.match(e.request, { ignoreSearch: true })).then((kept) => kept ?? fetch(e.request)));
});
