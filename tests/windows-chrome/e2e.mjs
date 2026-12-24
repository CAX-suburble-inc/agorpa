// WP13 Windows: sleeping Chrome tabs, end to end, on a GitHub windows-2022 runner.
// See docs/wp13-windows-tabs.md. Runs the real agorpad.exe (a test-hooks build) and the
// real agorpa-chrome-host.exe, with real Google Chrome (headless, a throwaway profile, the
// helper extension loaded unpacked), a throwaway native-messaging registration under HKCU,
// and throwaway APPDATA, LOCALAPPDATA and socket folders. Nothing is mocked except the tray
// program, whose cards nobody can see here: a stand-in (agorpa-wintest) answers them.
//
//   node e2e.mjs <folder with the five programs>   (CI only: it writes to HKCU)
//
// Every check prints PASS, and a failed one throws with what it saw. About 4 minutes.
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import puppeteer from 'puppeteer-core';

const MARK = 'SECRETMARK';
const HOST_KEY = 'HKCU\\Software\\Google\\Chrome\\NativeMessagingHosts\\org.cax.agorpa';
const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..', '..');
const extensionFolder = path.join(root, 'chrome-helper');
const extensionId = fs.readFileSync(path.join(extensionFolder, 'extension.id'), 'utf8').trim();

if (!process.env.GITHUB_ACTIONS) {
  console.error('This test registers a native-messaging host under HKCU: it runs on CI only.');
  process.exit(2);
}
if (process.platform !== 'win32') {
  console.error('Windows only.');
  process.exit(2);
}

const programs = path.resolve(process.argv[2] ?? '');
const work = fs.mkdtempSync(path.join(process.env.RUNNER_TEMP ?? os.tmpdir(), 'agorpa-wintabs-'));
// Programs go in a folder of their own: the service only trusts programs beside it.
const bin = path.join(work, 'bin');
fs.mkdirSync(bin);
for (const file of ['agorpad.exe', 'agorpa-chrome-host.exe', 'agorpa-wintest.exe']) {
  fs.copyFileSync(path.join(programs, file), path.join(bin, file));
}
fs.copyFileSync(path.join(bin, 'agorpa-wintest.exe'), path.join(bin, 'agorpa-tray.exe'));
fs.copyFileSync(path.join(bin, 'agorpa-chrome-host.exe'), path.join(bin, 'other-host.exe'));
const exe = name => path.join(bin, name);
const sleepMs = ms => new Promise(r => setTimeout(r, ms));
const env = {
  ...process.env,
  // Like a real install, the socket's folder is named agorpa: the service refuses to reuse any other.
  AGORPA_SOCKET: path.join(work, 'agorpa', 'agorpa.sock'),
  LOCALAPPDATA: path.join(work, 'local'),
  APPDATA: path.join(work, 'roaming'),
  AGORPA_TEST_TRIAL: '1',
  AGORPA_TEST_INTERVAL: '1',
};
const dataFolder = path.join(env.APPDATA, 'agorpa');
const serviceLog = path.join(work, 'agorpad.err');
const trayLog = path.join(work, 'tray.log');
const started = [];
let browser = null;

const passed = what => console.log('PASS', what);
function check(ok, what) {
  if (!ok) throw new Error(`FAILED: ${what}`);
}

async function until(what, fn, seconds = 30) {
  const end = Date.now() + seconds * 1000;
  let last;
  while (Date.now() < end) {
    last = await fn();
    if (last) return last;
    await sleepMs(300);
  }
  throw new Error(`timed out (${seconds} s): ${what}`);
}

function run(file, args, options = {}) {
  const done = spawnSync(exe(file), args, { env, encoding: 'utf8', cwd: bin, timeout: 30000, ...options });
  return { code: done.status, out: done.stdout ?? '', err: done.stderr ?? '' };
}

// ---- what the service sees, through the test interface ----
const wintest = (...args) => run('agorpa-wintest.exe', args);
function tabs() {
  const done = wintest('tabs');
  check(done.code === 0, `agorpa-wintest tabs failed: ${done.err}`);
  return done.out.split(/\r?\n/).filter(Boolean).map(line => {
    const [host, id, domain, active, audible, asleep, used] = line.split(' ');
    return { host, id: Number(id), domain: domain ?? '', active: active === 'true',
      audible: audible === 'true', asleep: asleep === 'true', used: Number(used) };
  });
}
const tab = domain => tabs().find(t => t.domain === domain);
const events = () => wintest('events').out.split(/\r?\n/).filter(Boolean);
const trayLines = () => (fs.existsSync(trayLog) ? fs.readFileSync(trayLog, 'utf8').split(/\r?\n/).filter(Boolean) : []);

async function outcomeOf(t, send) {
  const mine = () => events().filter(e => e.startsWith(`tab ${t.id} `));
  const before = mine().length;
  send();
  const got = await until(`an answer for tab ${t.id}`, () => mine().slice(before)[0]);
  return got.split(' ').pop();
}
const askSleep = t => wintest('sleep', t.host, String(t.id)).out.trim();
const forceSleep = (t, domain = t.domain) =>
  outcomeOf(t, () => check(wintest('force', t.host, String(t.id), domain).code === 0, 'force failed'));

// ---- starting and stopping what this test started ----
function start(file, args, log) {
  const out = fs.openSync(log, 'a');
  const child = spawn(exe(file), args, { env, cwd: bin, stdio: ['ignore', out, out], windowsHide: true });
  started.push(child);
  return child;
}
async function startService() {
  const before = fs.existsSync(serviceLog) ? fs.readFileSync(serviceLog, 'utf8').split('agorpad: ready').length : 1;
  const child = start('agorpad.exe', ['--service'], serviceLog);
  await until('agorpad ready', () => {
    check(child.exitCode === null, `agorpad exited early: ${fs.readFileSync(serviceLog, 'utf8')}`);
    return fs.readFileSync(serviceLog, 'utf8').split('agorpad: ready').length > before;
  }, 120);
  return child;
}
async function exited(child, seconds) {
  await until('the program to exit', () => child.exitCode !== null || child.signalCode, seconds);
  return child.exitCode;
}
function hostProcesses() {
  const done = spawnSync('powershell', ['-NoProfile', '-Command',
    `Get-Process -Name 'agorpa-chrome-host' -ErrorAction SilentlyContinue | ForEach-Object { $_.Id }`], { encoding: 'utf8' });
  return done.stdout.split(/\s+/).filter(Boolean).map(Number);
}

// ---- Chrome's side of native messaging, by hand: 4 bytes of length, then JSON ----
function frames(buffer) {
  const list = [];
  while (buffer.length >= 4) {
    const size = buffer.readUInt32LE(0);
    if (buffer.length < 4 + size) break;
    list.push(JSON.parse(buffer.subarray(4, 4 + size).toString('utf8')));
    buffer = buffer.subarray(4 + size);
  }
  return { list, rest: buffer };
}
function sendFrame(child, message) {
  const body = Buffer.from(JSON.stringify(message));
  const head = Buffer.alloc(4);
  head.writeUInt32LE(body.length);
  child.stdin.write(Buffer.concat([head, body]));
}
function startByHand(file, origin) {
  const child = spawn(exe(file), [origin], { env, cwd: bin, stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true });
  started.push(child);
  child.raw = Buffer.alloc(0);
  child.errText = '';
  child.stdout.on('data', d => { child.raw = Buffer.concat([child.raw, d]); });
  child.stderr.on('data', d => { child.errText += d; });
  return child;
}
const oneTab = (id, domain) => ({ id, domain, active: false, audible: false, discarded: false,
  lastAccessed: Date.now(), title: MARK, url: `https://${MARK}.example/${MARK}` });

// ---- test pages ----
const TONE = `<title>tone</title><script>function play() {
const c = new AudioContext(), o = c.createOscillator(), g = c.createGain();
g.gain.value = 0.01; o.connect(g).connect(c.destination); o.start(); }</script>`;
const web = http.createServer((req, res) => {
  const host = (req.headers.host ?? '').split(':')[0];
  res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
  res.end(host.startsWith('tone') ? TONE : `<title>${MARK} page</title>`);
});
await new Promise(r => web.listen(0, '127.0.0.1', r));
const url = (host, rest = '') => `http://${host}:${web.address().port}/${rest}`;

let failed = false;
try {
  // ---- the machine ----
  const chromePath = process.env.CHROME_PATH;
  check(chromePath && fs.existsSync(chromePath), `Chrome not found at CHROME_PATH=${chromePath}`);
  console.log('Chrome:', chromePath, spawnSync('powershell', ['-NoProfile', '-Command',
    `(Get-Item '${chromePath}').VersionInfo.ProductVersion`], { encoding: 'utf8' }).stdout.trim());

  // The host's manifest, registered for this run only (removed in the end).
  const manifest = path.join(work, 'org.cax.agorpa.json');
  fs.writeFileSync(manifest, JSON.stringify({
    name: 'org.cax.agorpa', description: 'AGORPA test host', path: exe('agorpa-chrome-host.exe'),
    type: 'stdio', allowed_origins: [`chrome-extension://${extensionId}/`] }));
  check(spawnSync('reg', ['add', HOST_KEY, '/ve', '/t', 'REG_SZ', '/d', manifest, '/f']).status === 0, 'reg add failed');

  // ---- the service, with acting on and a never-sleep domain ----
  check(run('agorpad.exe', ['--act', 'on']).code === 0, '--act on failed');
  check(run('agorpad.exe', ['--never', 'add', 'never.test']).code === 0, '--never add failed');
  let service = await startService();
  passed('agorpad --service (test-hooks build) is ready, in throwaway folders');

  // ---- Part A: Chrome's side of native messaging, played by hand against the real host ----
  const proto = startByHand('agorpa-chrome-host.exe', `chrome-extension://${extensionId}/`);
  await until('the host asks for the list', () => frames(proto.raw).list.length > 0);
  check(JSON.stringify(frames(proto.raw).list[0]) === '{"cmd":"list"}', 'first frame is not {"cmd":"list"}');
  sendFrame(proto, { type: 'tabs', tabs: [oneTab(501, 'proto.test'), { id: 502, title: MARK }] });
  const seen = await until('the tab reaches the service', () => tab('proto.test'));
  check(seen.host === `pid:${proto.pid}`, `host named ${seen.host}, expected pid:${proto.pid}`);
  check(tabs().length === 1, 'a tab without a domain field was not dropped');
  passed('stdio framing on Windows: the real host answered {"cmd":"list"} and took a length-prefixed list; fields it does not know were dropped');
  proto.stdin.end();
  check((await exited(proto, 15)) === 0, `host exit code after stdin closed: ${proto.exitCode}`);
  const trailing = frames(proto.raw);
  check(trailing.rest.length === 0, `stdout held ${trailing.rest.length} bytes that are not a frame`);
  check(trailing.list.every(m => m.cmd), 'stdout held a frame that is not a command');
  check(proto.errText === '', `the host wrote to stderr: ${proto.errText}`);
  await until('the service to drop the host\'s tabs', () => tabs().length === 0, 20);
  passed('closing the host\'s stdin ends the host (exit 0, clean stdout, silent stderr), and the service drops its tabs');

  const wrong = startByHand('agorpa-chrome-host.exe', 'chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/');
  check((await exited(wrong, 15)) !== 0, 'a host started for another extension did not exit with an error');
  check(wrong.raw.length === 0 && wrong.errText.includes('only AGORPA'), `wrong origin: ${wrong.errText}`);
  passed('a host started for an unknown extension ID refuses and exits (nothing on stdout)');

  const impostor = startByHand('other-host.exe', `chrome-extension://${extensionId}/`);
  await until('the impostor starts talking', () => frames(impostor.raw).list.length > 0);
  sendFrame(impostor, { type: 'tabs', tabs: [oneTab(601, 'impostor.test')] });
  await sleepMs(5000);
  check(impostor.exitCode === null, 'the impostor stopped, so the test would prove nothing');
  check(!tab('impostor.test') && tabs().length === 0, 'the service accepted tabs from a host not named agorpa-chrome-host.exe');
  impostor.stdin.end();
  await exited(impostor, 15);
  passed('a copy of the host not named agorpa-chrome-host.exe is refused by the service (its tabs never appear)');

  // ---- Part B: real Chrome ----
  const tray = start('agorpa-tray.exe', ['tray', trayLog, 'one.test'], path.join(work, 'tray.err'));
  await until('the stand-in tray to connect', () => trayLines().includes('CONNECTED'), 30);

  const profile = path.join(work, 'profile');
  browser = await puppeteer.launch({
    executablePath: chromePath, headless: true, pipe: true, userDataDir: profile,
    // Chrome hands its environment to the host it starts: without this the host would look
    // for the service at the default socket, not at this run's throwaway one.
    env: { ...process.env, AGORPA_SOCKET: env.AGORPA_SOCKET },
    ignoreDefaultArgs: ['--disable-extensions'],
    args: ['--enable-unsafe-extension-debugging', '--no-first-run', '--no-default-browser-check',
      '--password-store=basic', '--autoplay-policy=no-user-gesture-required',
      '--host-resolver-rules=MAP *.test 127.0.0.1'],
  });
  console.log('browser:', await browser.version());
  const pages = {};
  for (const [name, address] of Object.entries({
    one: url('one.test', `${MARK}-path?q=${MARK}`), tone: url('tone.test'), late: url('late.test'),
    never: url('never.test'), pinned: url('pinned.test'), other: url('other.test'), front: url('front.test'),
  })) {
    pages[name] = await browser.newPage();
    await pages[name].goto(address);
  }
  const cdp = await browser.target().createCDPSession();
  const loaded = (await cdp.send('Extensions.loadUnpacked', { path: extensionFolder })).id;
  check(loaded === extensionId, `extension ID ${loaded} is not extension.id (${extensionId})`);
  const worker = await (await browser.waitForTarget(t => t.type() === 'service_worker' && t.url().includes(extensionId), { timeout: 30000 })).worker();
  passed(`the helper extension loaded unpacked with --enable-unsafe-extension-debugging and the pipe (ID ${loaded})`);

  // One tab is pinned, one is muted and playing, one is in front.
  await worker.evaluate(async () => {
    const all = await chrome.tabs.query({});
    await chrome.tabs.update(all.find(t => t.url.includes('pinned.test')).id, { pinned: true });
    await chrome.tabs.update(all.find(t => t.url.includes('tone.test')).id, { muted: true });
  });
  await pages.tone.evaluate('play()');
  await pages.front.bringToFront();
  const wanted = ['one.test', 'tone.test', 'late.test', 'never.test', 'other.test', 'front.test'];
  await until('the tab list reaches the service', () => {
    const domains = tabs().map(t => t.domain);
    return wanted.every(d => domains.includes(d)) && !domains.includes('pinned.test');
  });
  passed(`the real chain Chrome -> extension -> host -> service lists tabs: ${tabs().map(t => t.domain || '(no domain)').sort().join(', ')}; the pinned tab is not offered`);
  const hostPids = hostProcesses();
  check(hostPids.length === 1, `expected one agorpa-chrome-host.exe, found ${hostPids}`);
  // A runner without a sound device never reports a tab as audible. That guard is then
  // skipped, and said so; tests/chrome/e2e.py checks it with real Chrome on Linux.
  const audio = await until('audio', () => tab('tone.test')?.audible, 30).then(() => true, () => false);
  if (!audio) {
    console.log('SKIP the audible-tab guard: Chrome reports no sound on this runner');
    await pages.tone.close(); // silent, it would be an ordinary idle tab and get a card
    await until('the tone tab to go', () => !tab('tone.test'));
  }
  await until('front in front', () => tab('front.test')?.active);

  // ---- the guards, by the service and again by the extension ----
  const front = tab('front.test');
  check(await askSleep(front) === 'Active' && await forceSleep(front) === 'refused-active', 'active tab');
  passed('the tab in front is refused, by the service and by the extension');
  if (audio) {
    const tone = tab('tone.test');
    check(await askSleep(tone) === 'Audible' && await forceSleep(tone) === 'refused-audible', 'audible tab');
    passed('a tab playing sound is refused, by the service and by the extension');
  }
  const pinnedId = await worker.evaluate(async () => (await chrome.tabs.query({ pinned: true }))[0]?.id); // another tab has no domain either
  const pinned = tabs().find(t => t.id === pinnedId);
  check(pinned && await askSleep(pinned) === 'NoDomain' && await forceSleep(pinned, 'pinned.test') === 'refused-protected', 'pinned tab');
  passed('a pinned tab is not offered and the extension refuses it too');
  const recent = tab('one.test');
  check(await askSleep(recent) === 'Recent' && await forceSleep(recent) === 'refused-recent', 'recent tab');
  passed('a tab used in the last 60 s is refused, by the service and by the extension');
  check(await forceSleep(tab('one.test'), 'elsewhere.test') === 'refused-changed' && !tab('one.test').asleep, 'changed domain');
  passed('a command for a domain the tab no longer shows is refused');

  // ---- acting asks, the answer sleeps ----
  await pages.front.bringToFront();
  console.log('     waiting 70 s so the tabs count as idle');
  await sleepMs(70000);
  const asked = () => trayLines().filter(l => l.startsWith('ASK'));
  await until('cards for one.test and late.test', () => {
    const domains = asked().map(l => l.split(' ')[2]);
    return domains.includes('one.test') && domains.includes('late.test');
  }, 150);
  const askedDomains = new Set(asked().map(l => l.split(' ')[2]));
  for (const never of ['front.test', 'tone.test', 'never.test', '?']) {
    check(!askedDomains.has(never), `the service asked about ${never}: ${asked().join(' | ')}`);
  }
  check(asked().every(l => l.includes('"Sleep it"')), `a card without the label 'Sleep it': ${asked().join(' | ')}`);
  passed(`cards were asked for ${[...askedDomains].sort().join(', ')} with the label "Sleep it" (never for the front tab, the playing tab or the never-sleep domain)`);
  const oldId = recent.id; // read before the wait: the yes can sleep the tab before both cards show
  const slept = await until('one.test asleep', () => tab('one.test')?.asleep && tab('one.test'), 40);
  check(slept.id !== oldId, 'a slept tab keeps its ID');
  passed(`a yes sleeps the tab on the real Windows chain (tab ${oldId} is asleep as ${slept.id})`);
  await sleepMs(8000);
  check(!tab('late.test').asleep && !tab('other.test')?.asleep, "'Not now' (or no card) slept a tab");
  passed("'Not now' sleeps nothing");
  check(events().some(e => e.endsWith('slept')), `no 'slept' event: ${events()}`);
  passed('the Chrome host reported the sleep back to the service');
  check(!tab('front.test').asleep && !tab('tone.test')?.asleep && !tab('never.test').asleep, 'a protected tab is asleep');
  passed('the tab in front, the one playing sound and the never-sleep one stay awake');

  // ---- AGORPA never wakes a tab; only the user does ----
  const second = tab('other.test');
  // 'sleep' runs the service's check and, when it passes, sends the command: it says 'sent'.
  check(await outcomeOf(second, () => {
    const said = askSleep(second);
    check(said === 'sent', `other.test is not ready: ${said}`);
  }) === 'slept', 'second sleep');
  await until('other.test asleep', () => tab('other.test')?.asleep);
  await sleepMs(10000);
  check(tab('one.test').asleep && tab('other.test').asleep, 'a slept tab woke by itself');
  const idle = (await worker.evaluate(() => chrome.tabs.query({}))).filter(t => t.discarded).length;
  check(idle === 2, `Chrome says ${idle} tabs are asleep, expected 2`);
  passed('slept tabs stay asleep: AGORPA has no wake command');
  await worker.evaluate(async id => { await chrome.tabs.update(id, { active: true }); }, tab('one.test').id);
  await until('one.test awake after the user switches to it', () => !tab('one.test').asleep);
  check(tab('other.test').asleep, 'switching to one slept tab woke another');
  passed('switching to a slept tab wakes it, and only that one');

  // ---- an unknown extension is refused by Chrome itself ----
  const intruder = path.join(work, 'intruder');
  fs.mkdirSync(intruder);
  fs.writeFileSync(path.join(intruder, 'manifest.json'), JSON.stringify({
    manifest_version: 3, name: 'intruder', version: '1', permissions: ['nativeMessaging'],
    background: { service_worker: 'w.js' } }));
  fs.writeFileSync(path.join(intruder, 'w.js'),
    "chrome.runtime.connectNative('org.cax.agorpa').onDisconnect.addListener(() => { globalThis.refused = chrome.runtime.lastError?.message; });");
  const hostsBefore = hostProcesses();
  const other = (await cdp.send('Extensions.loadUnpacked', { path: intruder })).id;
  check(other !== extensionId, 'the intruder got our ID');
  const intruderWorker = await (await browser.waitForTarget(t => t.type() === 'service_worker' && t.url().includes(other), { timeout: 30000 })).worker();
  const why = await until('Chrome refuses the intruder', () => intruderWorker.evaluate(() => globalThis.refused || ''));
  check(why.includes('forbidden'), `refusal text: ${why}`);
  check(JSON.stringify(hostProcesses()) === JSON.stringify(hostsBefore), 'the intruder started a host');
  passed(`an unknown extension ID is refused by Chrome: ${why}`);

  // ---- the service restarts: the host ends, the extension starts a new one ----
  console.log('     restarting the service');
  const lines = trayLines().filter(l => l === 'CONNECTED').length;
  service.kill(); // our own test process, on a throwaway runner: there is no gentler way from Node
  await exited(service, 20);
  await until('the old host to end with the connection', () => !hostProcesses().includes(hostPids[0]), 30);
  service = await startService();
  await until('the tab list after the restart', () => tab('late.test') && tab('front.test'), 60);
  check(tab('one.test') && !tab('one.test').asleep && tab('other.test').asleep, 'tab states after the restart');
  check(hostProcesses().length === 1 && !hostProcesses().includes(hostPids[0]), 'no new host after the restart');
  await until('the stand-in tray to reconnect', () => trayLines().filter(l => l === 'CONNECTED').length > lines, 30);
  passed('after the service restarts the host ends, the extension starts a new one and the list comes back; a slept tab is still asleep');

  // ---- Chrome closes: its host ends and its tabs are dropped ----
  await browser.close();
  browser = null;
  await until('the host to end', () => hostProcesses().length === 0, 30);
  await until('the tabs to be dropped', () => tabs().length === 0, 30);
  passed('when Chrome closes, its host exits and the service drops its tabs');

  // ---- privacy: no marker, and no domain in the service output or data folder ----
  const everything = [];
  const walk = d => fs.readdirSync(d, { withFileTypes: true }).forEach(e =>
    e.isDirectory() ? walk(path.join(d, e.name)) : everything.push(path.join(d, e.name)));
  walk(dataFolder);
  const stored = Buffer.concat(everything.map(f => fs.readFileSync(f)));
  const service_out = fs.readFileSync(serviceLog);
  const tests = Buffer.from([tabs, events].map(f => JSON.stringify(f())).join('') + fs.readFileSync(trayLog, 'utf8'));
  check(everything.length > 0 && stored.length > 0 && service_out.length > 0, 'the privacy search would prove nothing');
  for (const [name, bytes] of Object.entries({ 'data folder': stored, 'service output': service_out, 'test views': tests })) {
    check(!bytes.includes(MARK), `the marker is in the ${name}`);
  }
  // The data folder keeps domains by design (the never-sleep list, the log of what was done).
  check(!service_out.includes('.test'), 'a domain is in the service output');
  passed(`privacy: the marker is nowhere (data folder ${stored.length} B, service output ${service_out.length} B); no domain in the service output`);
  console.log('ALL PASSED');
} catch (e) {
  failed = true;
  console.error(e);
  for (const [name, file] of [['service log', serviceLog], ['tray stand-in log', trayLog]]) {
    if (fs.existsSync(file)) console.error(`--- ${name} ---\n${fs.readFileSync(file, 'utf8').slice(-4000)}`);
  }
  console.error('--- events ---', events().slice(-20));
} finally {
  try { await browser?.close(); } catch { /* already gone */ }
  for (const child of started.reverse()) {
    if (child.exitCode === null) { try { child.stdin?.end(); } catch { /* none */ } child.kill(); }
  }
  spawnSync('reg', ['delete', HOST_KEY, '/f']);
  web.close();
  if (!failed) fs.rmSync(work, { recursive: true, force: true });
  process.exit(failed ? 1 : 0);
}
