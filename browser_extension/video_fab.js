// FastDownloader — report the *visible* video to native TOPMOST panel (IDM-style).
// Follows scroll: old video off-screen → hide / new video → reposition + new URL/title.
// Runs on every site and in every frame (IDM-style): any visible <video>, including
// players embedded in iframes, gets the download button.
(function () {
  "use strict";
  if (window.__fdNativePanelReporter) return;
  window.__fdNativePanelReporter = true;
  const IS_TOP = window === window.top;
  const MSG = "__fdVideo";

  function t(key, fallback) {
    try {
      return chrome.i18n.getMessage(key) || fallback;
    } catch (_) {
      return fallback;
    }
  }

  let minW = 120;
  let minH = 70;
  try {
    chrome.storage.local.get(["videoMinSizeKb"], (res) => {
      const kb = Number(res && res.videoMinSizeKb);
      if (Number.isFinite(kb) && kb > 0) {
        const side = Math.max(70, Math.min(280, Math.round(Math.sqrt(kb) * 7)));
        minW = side;
        minH = Math.round(side * 0.56);
      }
    });
  } catch (_) {}

  function isActiveTab() {
    return document.visibilityState === "visible";
  }

  function cleanTitle(s) {
    return String(s || "")
      .replace(/\s+/g, " ")
      .replace(/\s*[-–|].*(YouTube|Facebook|Watch).*$/i, "")
      .trim()
      .slice(0, 80);
  }

  function pageTitleFallback() {
    const og = document.querySelector('meta[property="og:title"]');
    if (og && og.content) return cleanTitle(og.content);
    return cleanTitle(document.title);
  }

  /** Best-effort per-video URL (feed/scroll) — IDM attaches to the clip, not only the tab URL. */
  function videoPageUrl(video) {
    if (!video) return location.href;
    const host = location.hostname;

    if (/youtube\.com|youtu\.be/i.test(host)) {
      if (/\/watch/.test(location.pathname) || /\/shorts\//.test(location.pathname)) {
        return location.href.split("&")[0];
      }
      const root =
        video.closest("ytd-rich-item-renderer, ytd-video-renderer, ytd-compact-video-renderer, ytd-grid-video-renderer, ytd-reel-item-renderer") ||
        video.closest("a") ||
        video.parentElement;
      const a =
        (root && root.querySelector && root.querySelector('a[href*="/watch"], a[href*="/shorts/"]')) ||
        (root && root.closest && root.closest('a[href*="/watch"], a[href*="/shorts/"]'));
      if (a && a.href) return a.href.split("&")[0];
    }

    if (/facebook\.com|fb\.watch/i.test(host)) {
      const root =
        video.closest('[role="article"], [data-pagelet], div[data-video-id]') ||
        video.parentElement;
      const a =
        (root &&
          root.querySelector &&
          root.querySelector(
            'a[href*="/videos/"], a[href*="/reel/"], a[href*="/watch/"], a[href*="fb.watch"]'
          )) ||
        null;
      if (a && a.href) return a.href.split("?")[0];
    }

    return location.href;
  }

  function videoTitle(video) {
    if (!video) return pageTitleFallback();
    const host = location.hostname;

    if (/youtube\.com|youtu\.be/i.test(host)) {
      const h1 = document.querySelector("h1.ytd-watch-metadata yt-formatted-string, h1.ytd-watch-metadata");
      if (h1 && h1.textContent && /\/watch|\/shorts\//.test(location.pathname)) {
        return cleanTitle(h1.textContent);
      }
      const root =
        video.closest("ytd-rich-item-renderer, ytd-video-renderer, ytd-compact-video-renderer, ytd-grid-video-renderer") ||
        video.parentElement;
      const titleEl =
        root &&
        root.querySelector &&
        root.querySelector("#video-title, a#video-title, #video-title-link, yt-formatted-string#video-title");
      if (titleEl && titleEl.textContent) return cleanTitle(titleEl.textContent);
      if (titleEl && titleEl.getAttribute && titleEl.getAttribute("title")) {
        return cleanTitle(titleEl.getAttribute("title"));
      }
    }

    if (/facebook\.com|fb\.watch/i.test(host)) {
      const root = video.closest('[role="article"]') || video.parentElement;
      const msg =
        root &&
        root.querySelector &&
        root.querySelector('[data-ad-preview="message"], [data-ad-comet-preview="message"], span[dir="auto"]');
      if (msg && msg.textContent) return cleanTitle(msg.textContent).slice(0, 60);
    }

    if (video.getAttribute("title")) return cleanTitle(video.getAttribute("title"));
    if (video.getAttribute("aria-label")) return cleanTitle(video.getAttribute("aria-label"));
    return pageTitleFallback();
  }

  // Players built from web components keep <video> inside (open) shadow roots —
  // archive.org's JW Player, many custom players. document.querySelectorAll never
  // sees those, so remember shadow roots and search them too.
  let shadowRoots = [];
  let shadowScanAt = 0;
  function scanShadowRoots() {
    const found = [];
    const walk = (root, depth) => {
      if (depth > 6 || found.length > 200) return;
      const all = root.querySelectorAll("*");
      for (let i = 0; i < all.length && i < 20000; i++) {
        const sr = all[i].shadowRoot;
        if (sr) {
          found.push(sr);
          walk(sr, depth + 1);
        }
      }
    };
    walk(document, 0);
    shadowRoots = found;
  }
  function allVideos() {
    const list = Array.from(document.querySelectorAll("video"));
    const now = Date.now();
    if (now - shadowScanAt > 2000) {
      shadowScanAt = now;
      scanShadowRoots();
    }
    for (const sr of shadowRoots) {
      if (!sr.host || !sr.host.isConnected) continue;
      for (const v of sr.querySelectorAll("video")) list.push(v);
    }
    return list;
  }

  /** Prefer the video closest to viewport center (IDM-like while scrolling). */
  function pickVideo() {
    const list = allVideos();
    const n = Math.min(list.length, 24);
    const mid = innerHeight * 0.45;
    let best = null;
    let bestScore = -1e18;
    for (let i = 0; i < n; i++) {
      const q = list[i];
      const w = q.clientWidth;
      const h = q.clientHeight;
      if (w < minW || h < minH) continue;
      const r = q.getBoundingClientRect();
      if (r.bottom < 8 || r.top > innerHeight - 8) continue;
      const visible = Math.max(0, Math.min(r.bottom, innerHeight) - Math.max(r.top, 0));
      if (visible < h * 0.25) continue;
      const cy = (r.top + r.bottom) / 2;
      const dist = Math.abs(cy - mid);
      const score = visible * 2 - dist;
      if (score > bestScore) {
        bestScore = score;
        best = q;
      }
    }
    return best;
  }

  /** Best candidate in this frame: { rect (frame viewport px), score, pageUrl, title } */
  function localCandidate() {
    const v = pickVideo();
    if (!v) return null;
    const r = v.getBoundingClientRect();
    const visible = Math.max(0, Math.min(r.bottom, innerHeight) - Math.max(r.top, 0));
    return {
      rect: { left: r.left, top: r.top, width: r.width, height: r.height },
      score: visible * 2 - Math.abs((r.top + r.bottom) / 2 - innerHeight * 0.45),
      pageUrl: videoPageUrl(v),
      title: videoTitle(v),
      el: v,
    };
  }

  // ── Child frames: report our video to the parent (it knows where our iframe is).
  if (!IS_TOP) {
    let lastSent = 0;
    function report() {
      const c = document.visibilityState === "visible" ? localCandidate() : null;
      if (!c && Date.now() - lastSent > 3000) return;
      lastSent = Date.now();
      try {
        window.parent.postMessage(
          { [MSG]: 1, rect: c ? c.rect : null, score: c ? c.score : 0, pageUrl: c ? c.pageUrl : "", title: c ? c.title : "" },
          "*"
        );
      } catch (_) {}
    }
    setInterval(report, 500);
    window.addEventListener("scroll", report, { passive: true, capture: true });
  }

  // ── Every frame: translate reports from our iframes into our own viewport and
  // pass them up (nested players) — the top frame keeps them as candidates.
  const frameReports = new Map(); // iframe element → { c, at }
  window.addEventListener("message", (e) => {
    const d = e.data;
    if (!d || d[MSG] !== 1) return;
    let frameEl = null;
    for (const f of document.querySelectorAll("iframe, frame")) {
      if (f.contentWindow === e.source) {
        frameEl = f;
        break;
      }
    }
    if (!frameEl) return;
    if (!d.rect) {
      frameReports.delete(frameEl);
      return;
    }
    const fr = frameEl.getBoundingClientRect();
    const left = fr.left + frameEl.clientLeft + d.rect.left;
    const top = fr.top + frameEl.clientTop + d.rect.top;
    // Clip to the iframe's visible box.
    const visTop = Math.max(top, fr.top, 0);
    const visBottom = Math.min(top + d.rect.height, fr.bottom, innerHeight);
    if (visBottom - visTop < d.rect.height * 0.25) {
      frameReports.delete(frameEl);
      return;
    }
    const c = {
      rect: { left, top, width: d.rect.width, height: d.rect.height },
      score: d.score,
      pageUrl: d.pageUrl,
      title: d.title || pageTitleFallback(),
    };
    if (IS_TOP) {
      frameReports.set(frameEl, { c, at: Date.now() });
    } else {
      try {
        window.parent.postMessage({ [MSG]: 1, rect: c.rect, score: c.score, pageUrl: c.pageUrl, title: c.title }, "*");
      } catch (_) {}
    }
  });

  if (!IS_TOP) return;

  // ── Top frame: pick the best video (own or embedded) and drive the native button.
  let lastKey = "";
  let lastVideo = null;

  function send(show, x, y, pageUrl, title) {
    if (show && !isActiveTab()) show = false;
    const labelBase = t("fabLabel", "Download");
    const shortTitle = (title || "").slice(0, 36);
    const label = show && shortTitle ? `${labelBase}: ${shortTitle}` : labelBase;
    const payload = {
      type: "VIDEO_PANEL",
      show: !!show,
      x: x || 0,
      y: y || 0,
      label,
      pageUrl: pageUrl || location.href,
      title: title || "",
    };
    const key = `${payload.show}|${payload.x}|${payload.y}|${payload.pageUrl}|${payload.title}`;
    if (key === lastKey) return;
    lastKey = key;
    try {
      // No response channel — prevents Chrome wait/busy cursor.
      chrome.runtime.sendMessage(payload);
    } catch (_) {}
  }

  function hidePanel() {
    lastVideo = null;
    send(false, 0, 0, location.href, "");
  }

  function toScreen(rect) {
    const chromeH = Math.max(0, window.outerHeight - window.innerHeight);
    const chromeW = Math.max(0, window.outerWidth - window.innerWidth);
    return {
      left: Math.round(window.screenX + chromeW / 2 + rect.left),
      top: Math.round(window.screenY + chromeH + rect.top),
      width: Math.round(rect.width),
    };
  }

  function tick() {
    if (!isActiveTab()) {
      hidePanel();
      return;
    }
    const now = Date.now();
    let best = localCandidate();
    for (const [el, rep] of frameReports) {
      if (now - rep.at > 1500 || !el.isConnected) {
        frameReports.delete(el);
        continue;
      }
      if (!best || rep.c.score > best.score) best = rep.c;
    }
    if (!best) {
      hidePanel();
      return;
    }
    if (best.el && best.el !== lastVideo) {
      lastVideo = best.el;
      lastKey = ""; // dominant video changed (scroll) → new URL / title
    }
    const s = toScreen(best.rect);
    // Anchor is the video's top-right corner. The native bar places its close
    // button on that corner, whatever the label width is.
    send(true, s.left + s.width, s.top, best.pageUrl, best.title);
  }

  setInterval(tick, 450);
  window.addEventListener("scroll", () => tick(), { passive: true, capture: true });
  window.addEventListener("resize", () => tick(), { passive: true });
  document.addEventListener(
    "visibilitychange",
    () => {
      lastKey = "";
      if (!isActiveTab()) hidePanel();
      else tick();
    },
    true
  );
  document.addEventListener(
    "yt-navigate-finish",
    () => {
      lastKey = "";
      lastVideo = null;
      tick();
    },
    true
  );
  window.addEventListener("pagehide", hidePanel);
  tick();
})();
