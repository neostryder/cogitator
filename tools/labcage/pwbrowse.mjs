// pwbrowse <url> [--shot out.png] [--text]: fetch one in-scope page with Playwright Chromium through the egress proxy.
import { createRequire } from 'node:module';
import { readFileSync } from 'node:fs';
const { chromium } = createRequire('/usr/local/lib/node_modules/')('playwright');

const args = process.argv.slice(2);
const url = args.find((a) => /^https?:\/\//.test(a));
if (!url) { console.error('usage: pwbrowse <url> [--shot out.png] [--text]'); process.exit(2); }
const u = new URL(url);
const hp = `${u.hostname}:${u.port || (u.protocol === 'https:' ? '443' : '80')}`;
const scope = readFileSync('/etc/labcage/scope.txt', 'utf8').split('\n').map((l) => l.trim()).filter((l) => l && !l.startsWith('#'));
if (!scope.includes(hp)) { console.error(`pwbrowse: ${hp} is not in the scope file`); process.exit(3); }

const browser = await chromium.launch({ proxy: { server: process.env.HTTP_PROXY }, chromiumSandbox: false, args: ['--disable-dev-shm-usage'] });
const page = await browser.newPage();
const resp = await page.goto(url, { waitUntil: 'domcontentloaded', timeout: 30000 });
console.log(`status ${resp?.status()} title ${JSON.stringify(await page.title())}`);
const shot = args.indexOf('--shot');
if (shot >= 0) await page.screenshot({ path: args[shot + 1], fullPage: true });
if (args.includes('--text')) console.log((await page.innerText('body')).slice(0, 8000));
await browser.close();
