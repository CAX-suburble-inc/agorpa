// Reports tabs to AGORPA and sleeps one when told to. It decides nothing, and it
// never wakes a tab: a slept tab reloads when you click it.
// Only a tab's host name leaves this file: never its address, title or icon.
const HOST = 'org.cax.agorpa';
const RECENT_MS = 60_000;
let port = null;
let pending = null;
let heard = false; // the host answered at least once: it was running, not refused

// "www." is dropped because AGORPA refuses to keep anything that looks like an address.
function domainOf(address) {
  try {
    const u = new URL(address);
    const web = u.protocol === 'http:' || u.protocol === 'https:';
    return web ? u.hostname.replace(/^www\./, '') : '';
  } catch {
    return '';
  }
}

// A pinned tab is reported as not a web page (no domain), so AGORPA never offers it.
const row = t => ({
  id: t.id, domain: t.pinned ? '' : domainOf(t.url), active: t.active, audible: !!t.audible,
  discarded: !!t.discarded, lastAccessed: t.lastAccessed ?? Date.now(),
});

async function sendList() {
  pending = null;
  const tabs = await chrome.tabs.query({});
  port?.postMessage({ type: 'tabs', tabs: tabs.map(row) });
}

// No retry loop: if the host is gone, the next tab event connects again.
function changed() {
  connect();
  pending ??= setTimeout(sendList, 200);
}

async function sleep(id, domain) {
  const tab = await chrome.tabs.get(id).catch(() => null);
  if (!tab) return 'gone';
  if (tab.active) return 'refused-active';
  if (tab.audible) return 'refused-audible';
  if (tab.discarded) return 'refused-asleep';
  if (tab.autoDiscardable === false || tab.pinned) return 'refused-protected';
  if (!domain || domainOf(tab.url) !== domain) return 'refused-changed';
  // Written so that a missing time counts as recent.
  if (!(Date.now() - tab.lastAccessed >= RECENT_MS)) return 'refused-recent';
  const after = await chrome.tabs.discard(id).catch(() => null);
  return after?.discarded ? 'slept' : 'failed';
}

async function obey(message) {
  if (message.cmd === 'list') return sendList();
  if (message.cmd !== 'sleep') return;
  const outcome = await sleep(message.id, message.domain);
  port?.postMessage({ type: 'result', id: message.id, outcome });
  changed();
}

function connect() {
  if (port) return;
  port = chrome.runtime.connectNative(HOST);
  heard = false;
  port.onDisconnect.addListener(() => {
    void chrome.runtime.lastError; // no host installed: stay quiet
    port = null;
    // The host was running and ended (on Windows it ends when the service restarts):
    // try once more soon. A host that never started or never spoke is not retried.
    if (heard) setTimeout(changed, 5000);
  });
  port.onMessage.addListener(message => {
    heard = true;
    obey(message);
  });
}

chrome.tabs.onCreated.addListener(changed);
chrome.tabs.onActivated.addListener(changed);
chrome.tabs.onRemoved.addListener(changed);
chrome.tabs.onUpdated.addListener((_id, change) => {
  if ('audible' in change || 'discarded' in change || 'url' in change || change.status === 'complete') changed();
});
// Chrome gives a sleeping tab a new ID.
chrome.tabs.onReplaced.addListener((newId, oldId) => {
  port?.postMessage({ type: 'replaced', oldId, newId });
  changed();
});
chrome.runtime.onStartup.addListener(changed);
chrome.runtime.onInstalled.addListener(changed);
changed();
