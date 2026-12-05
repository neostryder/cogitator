// Cogitator service worker. The shell loads from the gateway when it answers and from cache when it cannot (a stale-first shell
// showed an out-of-date sign-in box for a visit after each update); the fleet views fall back to the last answer when the
// gateway cannot be reached. Inference traffic (/v1/) is never touched.
const BUILD = '__BUILD__';
const SHELL = 'cogitator-shell-c7e-' + BUILD;
const DATA = 'cogitator-data';
const SHELL_FILES = ['/', '/ui/cabinet.css', '/ui/cabinet.js', '/ui/views.js', '/ui/browse.js', '/ui/media.js', '/ui/search-table.js', '/ui/modelpage.js', '/ui/sharing.js', '/ui/fixtures.js', '/ui/manifest.webmanifest', '/ui/icon-192.png', '/ui/fonts/fonts.css', '/ui/fonts/ibm-plex-sans.woff2', '/ui/fonts/ibm-plex-mono-400.woff2', '/ui/fonts/ibm-plex-mono-500.woff2', '/ui/fonts/marcellus-sc-400.woff2'];
const READABLE = ['/api/v1/hosts', '/api/v1/ledger', '/api/v1/gate', '/v1/cogitator/installs', '/v1/cogitator/catalog'];

self.addEventListener('install', (event) => {
  event.waitUntil(caches.open(SHELL).then((c) => c.addAll(SHELL_FILES)).then(() => self.skipWaiting()));
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    caches.keys()
      .then((keys) => Promise.all(keys.filter((k) => k.startsWith('cogitator-shell-') && k !== SHELL).map((k) => caches.delete(k))))
      .then(() => self.clients.claim()),
  );
});

// The page asks for the saved fleet answers to be dropped when someone signs out.
self.addEventListener('message', (event) => {
  if (event.data === 'forget') event.waitUntil(caches.delete(DATA));
});

async function freshShell(request) {
  const cache = await caches.open(SHELL);
  try {
    const res = await fetch(request);
    if (res.ok) cache.put(request, res.clone());
    return res;
  } catch (err) {
    const hit = await cache.match(request, { ignoreSearch: true });
    if (!hit) throw err;
    return hit;
  }
}

async function networkThenSaved(request) {
  const cache = await caches.open(DATA);
  try {
    const res = await fetch(request);
    if (res.ok) await cache.put(new Request(request.url), res.clone());
    return res;
  } catch (err) {
    const saved = await cache.match(new Request(request.url));
    if (!saved) throw err;
    const headers = new Headers(saved.headers);
    headers.set('X-Cogitator-Offline', '1');
    return new Response(saved.body, { status: 200, headers });
  }
}

self.addEventListener('fetch', (event) => {
  const { request } = event;
  if (request.method !== 'GET') return;
  const url = new URL(request.url);
  if (url.origin !== self.location.origin) return;
  if (READABLE.includes(url.pathname)) {
    event.respondWith(networkThenSaved(request));
  } else if ((url.pathname === '/' || url.pathname.startsWith('/ui/')) && !url.pathname.endsWith('/sw.js') && !url.pathname.startsWith('/ui/icon.svg')) {
    event.respondWith(freshShell(request));
  }
});
