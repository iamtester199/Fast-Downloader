// FastDownloader — content bootstrap (IDM-style: early inject + HTML only)
(function () {
  "use strict";
  if (window.__fd_init__) return;
  try {
    if (!document.documentElement || document.documentElement.localName !== "html") return;
  } catch (_) {
    return;
  }
  window.__fd_init__ = true;

  const DEFAULT_EXTS = [
    "zip", "rar", "7z", "tar", "gz", "bz2", "xz", "iso", "bin", "cue",
    "exe", "msi", "dmg", "pkg", "deb", "rpm", "apk", "appx", "msix",
    "mp3", "flac", "wav", "m4a", "aac", "ogg", "wma",
    "mp4", "mkv", "avi", "mov", "wmv", "flv", "webm", "m4v", "3gp",
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "torrent",
  ];
  let DOWNLOAD_EXTS = new Set(DEFAULT_EXTS);
  let insertHeld = false;
  // Mirrors the popup's "Catch downloads" switch — when off, links behave normally.
  let interceptOn = true;

  function applyExts(list) {
    if (Array.isArray(list) && list.length) {
      DOWNLOAD_EXTS = new Set(
        list.map((x) => String(x).replace(/^\./, "").toLowerCase()).filter(Boolean)
      );
    }
  }

  try {
    chrome.storage.local.get(["downloadExts", "interceptionEnabled"], (res) => {
      if (res && res.downloadExts) applyExts(res.downloadExts);
      if (res && res.interceptionEnabled === false) interceptOn = false;
    });
    chrome.storage.onChanged.addListener((changes, area) => {
      if (area !== "local") return;
      if (changes.downloadExts) applyExts(changes.downloadExts.newValue);
      if (changes.interceptionEnabled) interceptOn = changes.interceptionEnabled.newValue !== false;
    });
  } catch (_) {}

  window.addEventListener("keydown", (e) => {
    if (e.key === "Insert") insertHeld = true;
  }, true);
  window.addEventListener("keyup", (e) => {
    if (e.key === "Insert") insertHeld = false;
  }, true);
  window.addEventListener("blur", () => {
    insertHeld = false;
  });

  function isGoogleDriveUrl(url) {
    try {
      const u = new URL(url, location.href);
      const h = u.hostname;
      if (!/google\.com$/i.test(h) && h !== "drive.usercontent.google.com") return false;
      return (
        /\/file\/d\//i.test(u.pathname) ||
        /[?&]id=/i.test(u.search) ||
        /\/uc(\?|$)/i.test(u.pathname + u.search) ||
        /\/open(\?|$)/i.test(u.pathname + u.search)
      );
    } catch (_) {
      return false;
    }
  }

  function isDownloadableUrl(url) {
    try {
      if (isGoogleDriveUrl(url)) return true;
      const parsed = new URL(url, location.href);
      if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return false;
      const pathname = parsed.pathname.toLowerCase();
      const dotIdx = pathname.lastIndexOf(".");
      if (dotIdx === -1) return false;
      return DOWNLOAD_EXTS.has(pathname.substring(dotIdx + 1));
    } catch (_) {
      return false;
    }
  }

  document.addEventListener(
    "click",
    function (e) {
      const anchor = e.target.closest && e.target.closest("a");
      if (!anchor || !anchor.href) return;
      if (!interceptOn && !insertHeld) return;
      if (e.altKey && !insertHeld) return;
      if (e.button !== 0) return;
      const href = anchor.href;
      // Client-generated files (blob:/data:) can only be saved by the browser itself.
      if (/^(blob:|data:|javascript:)/i.test(href)) return;
      const isMagnet = /^magnet:/i.test(href);
      const isTorrentFile = (() => {
        try {
          return new URL(href, location.href).pathname.toLowerCase().endsWith(".torrent");
        } catch (_) {
          return /\.torrent(\?|#|$)/i.test(href);
        }
      })();
      if (
        insertHeld
        || anchor.hasAttribute("download")
        || isDownloadableUrl(href)
        || isMagnet
        || isTorrentFile
      ) {
        e.preventDefault();
        e.stopPropagation();
        try {
          chrome.runtime.sendMessage({
            type: "INTERCEPT_CLICK",
            url: href,
            filename: anchor.getAttribute("download") || "",
            referrer: location.href,
          });
        } catch (_) {}
      }
    },
    true
  );

  function guessName(url, downloadAttr) {
    if (downloadAttr && String(downloadAttr).trim()) {
      return String(downloadAttr).split(/[\\/]/).pop();
    }
    try {
      const u = new URL(url, location.href);
      const base = u.pathname.split("/").filter(Boolean).pop() || "download";
      return decodeURIComponent(base.split("?")[0]) || "download";
    } catch (_) {
      return "download";
    }
  }

  function scanGrabLinks() {
    const seen = new Set();
    const out = [];
    const push = (raw, nameHint, preferSelected) => {
      try {
        if (!raw || /^(javascript:|mailto:|blob:|data:|#)/i.test(String(raw).trim())) return;
        const abs = new URL(raw, location.href).href;
        if (!/^https?:/i.test(abs)) return;
        if (seen.has(abs)) return;
        seen.add(abs);
        const dl = nameHint && String(nameHint).trim() ? String(nameHint) : "";
        const selected = !!(preferSelected || dl || isDownloadableUrl(abs));
        out.push({
          url: abs,
          filename: guessName(abs, dl),
          selected,
        });
      } catch (_) {}
    };

    // IDM-style: list every http(s) link; pre-check likely downloads.
    document.querySelectorAll("a[href]").forEach((a) => {
      const href = a.href || a.getAttribute("href");
      push(href, a.getAttribute("download"), false);
    });
    document.querySelectorAll("video[src], audio[src], source[src], video source, audio source").forEach((el) => {
      const src = el.currentSrc || el.src || el.getAttribute("src");
      push(src, "", true);
    });
    out.sort((a, b) => Number(b.selected) - Number(a.selected));
    return out.slice(0, 1000);
  }

  try {
    chrome.runtime.onMessage.addListener((req, _sender, sendResponse) => {
      if (req && req.type === "GRAB_SCAN") {
        if (window !== window.top) {
          sendResponse({ links: [], pageUrl: location.href, frame: "child" });
          return true;
        }
        sendResponse({ links: scanGrabLinks(), pageUrl: location.href });
        return true;
      }
    });
  } catch (_) {}
})();
