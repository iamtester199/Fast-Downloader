// FastDownloader - WebExtension Background Service Worker
const HOST_NAME = "com.fastdownloader.app";
let isInterceptionEnabled = true;
/** Last interception flag reported by the app (null = not seen yet). */
let lastAppInterception = null;
const interceptedUrls = new Set();
/** @type {Map<number, string[]>} */
const sniffedByTab = new Map();
/** Only the focused browser tab may drive the floating video panel. */
let panelOwnerTabId = -1;

chrome.storage.local.get(["interceptionEnabled"], (res) => {
  if (res.interceptionEnabled !== undefined) {
    isInterceptionEnabled = res.interceptionEnabled;
  }
});

function applyNativeSettings(settings) {
  if (!settings) return;
  // Adopt the app's switch only when it *changes in the app* — otherwise the
  // 30 s sync kept overwriting the popup toggle with the app's old value.
  if (typeof settings.interception_enabled === "boolean") {
    const appValue = settings.interception_enabled;
    if (lastAppInterception !== null && appValue !== lastAppInterception) {
      isInterceptionEnabled = appValue;
      chrome.storage.local.set({ interceptionEnabled: isInterceptionEnabled });
    }
    lastAppInterception = appValue;
  }
  if (Array.isArray(settings.file_types) && settings.file_types.length) {
    chrome.storage.local.set({ downloadExts: settings.file_types });
  }
  if (typeof settings.video_min_size_kb === "number") {
    chrome.storage.local.set({ videoMinSizeKb: settings.video_min_size_kb });
  }
  if (typeof settings.locale === "string" && settings.locale) {
    chrome.storage.local.set({ appLocale: settings.locale });
  }
}

async function syncSettingsFromApp() {
  const resp = await sendToNative({ action: "get_settings" });
  if (resp && resp.success && resp.settings) {
    applyNativeSettings(resp.settings);
  }
}

// Deferred: the native-port variables are declared further down this file, and
// calling now hit them before initialisation (the first sync silently failed).
setTimeout(syncSettingsFromApp, 0);
setInterval(syncSettingsFromApp, 30000);

chrome.runtime.onInstalled.addListener(() => {
  try {
    chrome.contextMenus.removeAll(() => {
      chrome.contextMenus.create({
        id: "fast_download_link",
        title: "Download with FastDownloader",
        contexts: ["link", "image", "video", "audio"],
      });
      chrome.contextMenus.create({
        id: "fast_grab_page",
        title: "Grab all download links on this page",
        contexts: ["page", "frame"],
      });
    });
  } catch (_) {}
});

function isGrabableUrl(url) {
  return /^https?:\/\//i.test(url || "");
}

/** Prefer the active http(s) tab; never grab chrome:// / extension pages. */
async function resolveGrabTab(preferredTab) {
  if (preferredTab && preferredTab.id != null && isGrabableUrl(preferredTab.url)) {
    return preferredTab;
  }
  const [active] = await chrome.tabs.query({ active: true, currentWindow: true });
  if (active && active.id != null && isGrabableUrl(active.url)) {
    return active;
  }
  const tabs = await chrome.tabs.query({ currentWindow: true });
  const httpTabs = tabs.filter((t) => t.id != null && isGrabableUrl(t.url));
  if (!httpTabs.length) return null;
  httpTabs.sort((a, b) => (b.lastAccessed || 0) - (a.lastAccessed || 0));
  return httpTabs[0];
}

async function grabLinksFromTab(tabId, pageUrl) {
  if (!isGrabableUrl(pageUrl)) {
    return {
      success: false,
      message: "Open a normal website tab (http/https), then Grab again.",
    };
  }

  let links = [];
  // Prefer in-page executeScript on the top frame (avoids empty iframe replies /
  // document_start content-script races). Fall back to GRAB_SCAN message.
  try {
    const [{ result }] = await chrome.scripting.executeScript({
      target: { tabId, frameIds: [0] },
      func: () => {
        const exts = new Set([
          "zip","rar","7z","tar","gz","bz2","xz","iso","bin","exe","msi","dmg","pkg","deb","rpm","apk",
          "mp3","flac","wav","m4a","aac","ogg","mp4","mkv","avi","mov","wmv","flv","webm","m4v",
          "pdf","doc","docx","xls","xlsx","ppt","pptx","torrent",
        ]);
        const isDrive = (u) => {
          try {
            const h = u.hostname;
            if (!/google\.com$/i.test(h) && h !== "drive.usercontent.google.com") return false;
            return /\/file\/d\//i.test(u.pathname) || /[?&]id=/i.test(u.search) || /\/uc(\?|$)/i.test(u.pathname + u.search);
          } catch (_) { return false; }
        };
        const isDl = (url) => {
          try {
            const u = new URL(url, location.href);
            if (isDrive(u)) return true;
            const p = u.pathname.toLowerCase();
            const i = p.lastIndexOf(".");
            return i >= 0 && exts.has(p.slice(i + 1));
          } catch (_) { return false; }
        };
        const guess = (url, dl) => {
          if (dl && String(dl).trim()) return String(dl).split(/[\\/]/).pop();
          try {
            const base = new URL(url, location.href).pathname.split("/").filter(Boolean).pop() || "download";
            return decodeURIComponent(base.split("?")[0]) || "download";
          } catch (_) { return "download"; }
        };
        const seen = new Set();
        const out = [];
        const push = (raw, nameHint, prefer) => {
          try {
            if (!raw || /^(javascript:|mailto:|blob:|data:|#)/i.test(String(raw).trim())) return;
            const abs = new URL(raw, location.href).href;
            if (!/^https?:/i.test(abs) || seen.has(abs)) return;
            seen.add(abs);
            const dl = nameHint && String(nameHint).trim() ? String(nameHint) : "";
            out.push({
              url: abs,
              filename: guess(abs, dl),
              selected: !!(prefer || dl || isDl(abs)),
            });
          } catch (_) {}
        };
        document.querySelectorAll("a[href]").forEach((a) => {
          push(a.href || a.getAttribute("href"), a.getAttribute("download"), false);
        });
        document.querySelectorAll("video[src], audio[src], source[src]").forEach((el) => {
          push(el.currentSrc || el.src || el.getAttribute("src"), "", true);
        });
        out.sort((a, b) => Number(b.selected) - Number(a.selected));
        return { links: out.slice(0, 1000), pageUrl: location.href };
      },
    });
    if (result && Array.isArray(result.links)) {
      links = result.links;
      pageUrl = result.pageUrl || pageUrl;
    }
  } catch (_) {
    try {
      const resp = await chrome.tabs.sendMessage(tabId, { type: "GRAB_SCAN" }, { frameId: 0 });
      if (resp && Array.isArray(resp.links)) links = resp.links;
      if (resp && resp.pageUrl) pageUrl = resp.pageUrl;
    } catch (_) {}
  }

  // Merge sniffed media URLs for this tab (often not present as <a href>).
  try {
    const sniffed = sniffedByTab.get(tabId) || [];
    const seen = new Set(links.map((l) => l.url));
    for (const u of sniffed) {
      if (!u || seen.has(u)) continue;
      seen.add(u);
      let filename = "media";
      try {
        filename = decodeURIComponent(new URL(u).pathname.split("/").filter(Boolean).pop() || "media").split("?")[0];
      } catch (_) {}
      links.unshift({ url: u, filename, selected: true });
    }
    if (links.length > 1000) links = links.slice(0, 1000);
  } catch (_) {}

  const cookies = await cookieHeaderFor(pageUrl, pageUrl);
  const payload = {
    action: "grab_links",
    url: pageUrl || "",
    referrer: pageUrl || "",
    cookies,
    user_agent: navigator.userAgent,
    links,
  };
  return sendToNative(payload);
}

// ── Native messaging ─────────────────────────────────────────────────────────
// One long-lived connection. Every connectNative() launches the native host
// process, and on Windows each launch shows the "app starting" (spinning)
// cursor — the old code opened a new connection for every request and every
// 30 s settings sync. The host answers each message exactly once, in order,
// so a FIFO of pending resolvers pairs responses with requests.
let nativePort = null;
const pendingNative = [];
let lastNativeOk = 0;

function settlePending(entry, msg) {
  if (entry.done) return;
  entry.done = true;
  clearTimeout(entry.timer);
  entry.resolve(msg);
}

function getNativePort() {
  if (nativePort) return nativePort;
  try {
    nativePort = chrome.runtime.connectNative(HOST_NAME);
  } catch (e) {
    nativePort = null;
    return null;
  }
  nativePort.onMessage.addListener((msg) => {
    lastNativeOk = Date.now();
    const entry = pendingNative.shift();
    if (entry) settlePending(entry, msg || { success: false });
  });
  nativePort.onDisconnect.addListener(() => {
    const err = chrome.runtime.lastError;
    nativePort = null;
    while (pendingNative.length) {
      settlePending(pendingNative.shift(), {
        success: false,
        message: (err && err.message) || "native host disconnected",
      });
    }
  });
  return nativePort;
}

/** Request/response over the shared port. Timed-out entries stay queued so later replies still line up. */
function sendToNative(payload, timeoutMs = 20000) {
  return new Promise((resolve) => {
    const port = getNativePort();
    if (!port) {
      resolve({ success: false, message: "Native host not installed" });
      return;
    }
    const entry = { done: false, resolve, timer: 0 };
    entry.timer = setTimeout(() => settlePending(entry, { success: false, message: "timeout" }), timeoutMs);
    pendingNative.push(entry);
    try {
      port.postMessage(payload);
    } catch (e) {
      pendingNative.splice(pendingNative.indexOf(entry), 1);
      settlePending(entry, { success: false, message: String(e) });
    }
  });
}

/** Long-running calls (yt-dlp format listing) get their own connection so they never block the queue. */
function sendToNativeOnce(payload, timeoutMs = 120000) {
  return new Promise((resolve) => {
    let port;
    try {
      port = chrome.runtime.connectNative(HOST_NAME);
    } catch (e) {
      resolve({ success: false, message: String(e) });
      return;
    }
    const timer = setTimeout(() => {
      try { port.disconnect(); } catch (_) {}
      resolve({ success: false, message: "timeout" });
    }, timeoutMs);
    port.onMessage.addListener((msg) => {
      clearTimeout(timer);
      try { port.disconnect(); } catch (_) {}
      resolve(msg || { success: false });
    });
    port.onDisconnect.addListener(() => {
      clearTimeout(timer);
      resolve({ success: false, message: "disconnected" });
    });
    port.postMessage(payload);
  });
}

/** Fire-and-forget (still queued so request/response pairing stays aligned). */
function postPanelNative(payload) {
  sendToNative(payload, 5000);
}

function hideVideoPanel() {
  panelOwnerTabId = -1;
  postPanelNative({
    action: "video_panel",
    show: false,
    x: 0,
    y: 0,
    label: "",
    url: "",
    cookies: "",
  });
}

chrome.tabs.onActivated.addListener(() => {
  hideVideoPanel();
});
chrome.windows.onFocusChanged.addListener((windowId) => {
  if (windowId === chrome.windows.WINDOW_ID_NONE) hideVideoPanel();
});
chrome.tabs.onRemoved.addListener((tabId) => {
  sniffedByTab.delete(tabId);
  if (tabId === panelOwnerTabId) hideVideoPanel();
});
chrome.tabs.onUpdated.addListener((tabId, info) => {
  // New page in this tab → forget media sniffed on the previous one.
  if (info.status === "loading" && info.url) sniffedByTab.delete(tabId);
});

/** Cookie header the browser actually attached to a request (includes partitioned Google cookies). */
const headerCache = new Map();

function rememberHeaders(url, cookie, ua) {
  if (!url || !cookie) return;
  const entry = { cookie, ua: ua || "", at: Date.now() };
  headerCache.set(url, entry);
  try {
    const id = new URL(url).searchParams.get("id");
    if (id) headerCache.set("drive:" + id, entry);
  } catch (_) {}
}

function cachedHeaders(url) {
  const fresh = (entry) => entry && Date.now() - entry.at < 120000;
  const direct = headerCache.get(url);
  if (fresh(direct)) return direct;
  try {
    const id = new URL(url).searchParams.get("id");
    const byId = id && headerCache.get("drive:" + id);
    if (fresh(byId)) return byId;
  } catch (_) {}
  return null;
}

if (chrome.webRequest && chrome.webRequest.onBeforeSendHeaders) {
  const extraInfo = ["requestHeaders"];
  if (
    chrome.webRequest.OnBeforeSendHeadersOptions &&
    "EXTRA_HEADERS" in chrome.webRequest.OnBeforeSendHeadersOptions
  ) {
    extraInfo.push("extraHeaders");
  }
  chrome.webRequest.onBeforeSendHeaders.addListener(
    (details) => {
      const headers = details.requestHeaders || [];
      let cookie = "";
      let ua = "";
      for (const h of headers) {
        const name = (h.name || "").toLowerCase();
        if (name === "cookie") cookie = h.value || "";
        else if (name === "user-agent") ua = h.value || "";
      }
      if (cookie) rememberHeaders(details.url, cookie, ua);
    },
    { urls: ["<all_urls>"] },
    extraInfo
  );
}

async function cookieHeaderFor(url, referrer) {
  const map = new Map();
  const addList = (list) => {
    for (const c of list || []) map.set(c.name, `${c.name}=${c.value}`);
  };
  const addFromUrl = async (u) => {
    if (!u || !/^https?:/i.test(u)) return;
    try {
      addList(await chrome.cookies.getAll({ url: u }));
    } catch (_) {}
    const tops = ["https://drive.google.com", "https://www.google.com", "https://accounts.google.com"];
    try {
      const origin = new URL(referrer || u).origin;
      if (!tops.includes(origin)) tops.push(origin);
    } catch (_) {}
    for (const top of tops) {
      try {
        addList(await chrome.cookies.getAll({ url: u, partitionKey: { topLevelSite: top } }));
      } catch (_) {}
    }
  };
  const addDomain = async (domain) => {
    try {
      addList(await chrome.cookies.getAll({ domain }));
    } catch (_) {}
  };
  await addFromUrl(url);
  if (referrer) await addFromUrl(referrer);
  const blob = `${url || ""}\n${referrer || ""}`;
  if (/google\.com|googleapis\.com/i.test(blob)) {
    await addFromUrl("https://drive.google.com/");
    await addFromUrl("https://drive.usercontent.google.com/");
    await addFromUrl("https://docs.google.com/");
    await addFromUrl("https://accounts.google.com/");
    await addDomain("google.com");
    await addDomain("drive.google.com");
  }
  try {
    if (url) {
      const u = new URL(url);
      await addFromUrl(`${u.protocol}//${u.host}/`);
      await addDomain(u.hostname.replace(/^www\./, ""));
    }
  } catch (_) {}
  return [...map.values()].join("; ");
}

/** Cache cookies briefly so panel ticks don't hammer the cookies API. */
let _cookieCache = { key: "", value: "", at: 0 };
async function cookieHeaderForCached(url, referrer) {
  const now = Date.now();
  const key = `${url || ""}\n${referrer || ""}`;
  if (_cookieCache.key === key && now - _cookieCache.at < 15000) {
    return _cookieCache.value;
  }
  const value = await cookieHeaderFor(url, referrer);
  _cookieCache = { key, value, at: now };
  return value;
}

function isTorrentOrMagnet(url) {
  if (!url) return false;
  const u = String(url).trim();
  if (/^magnet:/i.test(u)) return true;
  try {
    const path = new URL(u).pathname.toLowerCase();
    return path.endsWith(".torrent");
  } catch (_) {
    return /\.torrent(\?|#|$)/i.test(u);
  }
}

async function triggerFastDownload(url, filename, referrer, extra = {}) {
  if (!url || url.startsWith("blob:") || url.startsWith("data:")) return false;
  if (isTorrentOrMagnet(url) || extra.action === "new_torrent") {
    const resp = await sendToNative({ action: "new_torrent", url });
    return !!(resp && resp.success);
  }
  const cached = cachedHeaders(url);
  const jar = await cookieHeaderFor(url, referrer);
  const cookies = cached && cached.cookie.length >= jar.length ? cached.cookie : jar;
  const payload = {
    action: extra.action || "new_download",
    url,
    filename: filename || "",
    referrer: referrer || (url.includes("drive.google") || url.includes("usercontent.google") ? "https://drive.google.com/" : ""),
    cookies,
    user_agent: (cached && cached.ua) || navigator.userAgent,
    format_id: extra.format_id || null,
    quality_label: extra.quality_label || null,
    source_label: extra.source_label || null,
  };
  const resp = await sendToNative(payload);
  return !!(resp && resp.success);
}

function rememberMedia(tabId, url) {
  if (tabId < 0 || !url || !/^https?:/i.test(url)) return;
  if (/\.(js|css|woff2?|ttf|png|jpe?g|gif|svg|ico|webp)(\?|$)/i.test(url)) return;
  let list = sniffedByTab.get(tabId) || [];
  if (!list.includes(url)) {
    list.unshift(url);
    if (list.length > 20) list = list.slice(0, 20);
    sniffedByTab.set(tabId, list);
  }
}

if (chrome.webRequest && chrome.webRequest.onCompleted) {
  chrome.webRequest.onCompleted.addListener(
    (details) => {
      rememberMedia(details.tabId, details.url);
    },
    { urls: ["<all_urls>"], types: ["media", "xmlhttprequest", "other", "object"] }
  );
}

/** URLs we hand back to the browser on purpose (never re-intercept them). */
const bypassUrls = new Set();

function browserFallbackDownload(url, filename) {
  if (!url || /^magnet:/i.test(url)) return;
  bypassUrls.add(url);
  setTimeout(() => bypassUrls.delete(url), 60000);
  const opts = { url };
  if (filename) opts.filename = filename.replace(/[\\/:*?"<>|]/g, "_");
  chrome.downloads.download(opts, () => void chrome.runtime.lastError);
}

/** A download the browser started on its own (link without our click hook, redirect…). */
function interceptBrowserDownload(item, forget) {
  if (!isInterceptionEnabled) return;
  const url = item.finalUrl || item.url;
  if (!url || url.startsWith("blob:") || url.startsWith("data:")) return;
  if (bypassUrls.has(url) || bypassUrls.has(item.url)) {
    bypassUrls.delete(url);
    bypassUrls.delete(item.url);
    return;
  }

  if (interceptedUrls.has(url)) {
    interceptedUrls.delete(url);
    chrome.downloads.cancel(item.id, forget);
    return;
  }

  chrome.downloads.cancel(item.id, async () => {
    void chrome.runtime.lastError;
    if (forget) forget();
    const cleanName = item.filename ? item.filename.split(/[\\/]/).pop() : "";
    const sent = await triggerFastDownload(url, cleanName, item.referrer || "");
    // App not reachable → let the browser download it instead of losing it.
    if (!sent) browserFallbackDownload(url, cleanName);
  });
}

if (chrome.downloads.onDeterminingFilename) {
  // Chrome / Edge / Brave: fires before the file is created.
  chrome.downloads.onDeterminingFilename.addListener((item) => interceptBrowserDownload(item));
} else {
  // Firefox has no onDeterminingFilename: catch it as soon as it is created and
  // also drop the cancelled entry from Firefox's download list.
  chrome.downloads.onCreated.addListener((item) =>
    interceptBrowserDownload(item, () => chrome.downloads.erase({ id: item.id }, () => void chrome.runtime.lastError))
  );
}

// Magnets never go through chrome.downloads; context-menu / click already covered.

chrome.runtime.onMessage.addListener((req, sender, sendResponse) => {
  if (req.type === "INTERCEPT_CLICK") {
    // The page already cancelled its own navigation, so the click must never be lost.
    if (!isInterceptionEnabled) {
      browserFallbackDownload(req.url, req.filename);
      sendResponse({ success: false });
      return false;
    }
    interceptedUrls.add(req.url);
    setTimeout(() => interceptedUrls.delete(req.url), 5000);
    triggerFastDownload(req.url, req.filename, req.referrer).then((sent) => {
      if (!sent) {
        interceptedUrls.delete(req.url);
        browserFallbackDownload(req.url, req.filename);
      }
      sendResponse({ success: sent });
    });
    return true;
  }

  if (req.type === "GET_STATUS") {
    // connectNative() never throws for a missing app, so ask the app for real.
    (async () => {
      let connected = Date.now() - lastNativeOk < 10000;
      let appRunning = connected;
      if (!connected) {
        const resp = await sendToNative({ action: "get_settings" }, 4000);
        connected = !!(resp && resp.settings) || !!(resp && resp.success);
        appRunning = connected;
      }
      sendResponse({
        connected,
        appRunning,
        interceptionEnabled: isInterceptionEnabled,
        version: chrome.runtime.getManifest().version,
      });
    })();
    return true;
  }

  if (req.type === "TOGGLE_INTERCEPTION") {
    isInterceptionEnabled = !!req.value;
    chrome.storage.local.set({ interceptionEnabled: isInterceptionEnabled });
    sendResponse({ success: true, interceptionEnabled: isInterceptionEnabled });
    return true;
  }

  if (req.type === "OPEN_APP") {
    sendToNative({ action: "show_window" }).then(() => sendResponse({ success: true }));
    return true;
  }

  if (req.type === "GRAB_PAGE") {
    (async () => {
      try {
        const tab = await resolveGrabTab(null);
        if (!tab || tab.id == null) {
          sendResponse({
            success: false,
            message: "No website tab found. Open YouTube/Drive/file page first, then Grab.",
          });
          return;
        }
        const resp = await grabLinksFromTab(tab.id, tab.url || "");
        sendResponse(resp || { success: false, message: "no response" });
      } catch (e) {
        sendResponse({ success: false, message: String(e) });
      }
    })();
    return true;
  }

  if (req.type === "GET_SNIFFED_MEDIA") {
    const tabId = sender.tab && sender.tab.id;
    sendResponse({ urls: tabId != null ? sniffedByTab.get(tabId) || [] : [] });
    return true;
  }

  if (req.type === "LIST_FORMATS") {
    (async () => {
      const cookies = await cookieHeaderFor(req.pageUrl, req.referrer || req.pageUrl);
      const resp = await sendToNativeOnce({
        action: "list_formats",
        url: req.pageUrl,
        cookies,
        referrer: req.referrer || req.pageUrl,
      });
      sendResponse(resp || { success: false, message: "no response" });
    })();
    return true;
  }

  if (req.type === "VIDEO_PANEL") {
    const tabId = sender.tab && sender.tab.id;
    if (tabId == null) return; // no sendResponse → no wait cursor
    // Fire-and-forget (do NOT return true / sendResponse — that causes the busy spinner).
    (async () => {
      try {
        const [active] = await chrome.tabs.query({ active: true, currentWindow: true });
        if (!req.show) {
          if (tabId === panelOwnerTabId) hideVideoPanel();
          return;
        }
        if (!active || active.id !== tabId) return;
        panelOwnerTabId = tabId;
        const pageUrl = req.pageUrl || active.url || "";
        const cookies = pageUrl ? await cookieHeaderForCached(pageUrl, pageUrl) : "";
        postPanelNative({
          action: "video_panel",
          show: true,
          x: req.x | 0,
          y: req.y | 0,
          label: req.label || "Download this video",
          url: pageUrl,
          cookies,
          title: req.title || "",
        });
      } catch (_) {}
    })();
    return;
  }

  if (req.type === "VIDEO_DOWNLOAD") {
    (async () => {
      if (req.mode === "yt") {
        await triggerFastDownload(req.pageUrl, "", req.referrer || req.pageUrl, {
          action: "new_video_download",
          format_id: req.formatId,
          quality_label: req.qualityLabel,
          source_label: req.sourceLabel,
        });
      } else {
        await triggerFastDownload(req.mediaUrl, "", req.referrer || req.pageUrl, {
          action: "new_download",
          quality_label: req.qualityLabel,
          source_label: req.sourceLabel,
        });
      }
      sendResponse({ success: true });
    })();
    return true;
  }

  return false;
});

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  if (info.menuItemId === "fast_download_link") {
    const targetUrl = info.linkUrl || info.srcUrl || info.pageUrl;
    if (!targetUrl) return;
    await triggerFastDownload(targetUrl, "", info.pageUrl || (tab && tab.url) || "");
  }
  if (info.menuItemId === "fast_grab_page") {
    const resolved = await resolveGrabTab(tab || null);
    if (!resolved || resolved.id == null) {
      console.warn("[FD] Grab: no http(s) tab");
      return;
    }
    const resp = await grabLinksFromTab(resolved.id, resolved.url || info.pageUrl || "");
    if (!resp || !resp.success) {
      console.warn("[FD] Grab failed:", resp && resp.message);
    }
  }
});
