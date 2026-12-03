document.addEventListener("DOMContentLoaded", () => {
  const $ = (id) => document.getElementById(id);
  const status = $("status");
  const statusText = $("statusText");
  const toggle = $("interceptToggle");
  const grabBtn = $("grabBtn");
  const dlPageBtn = $("dlPageBtn");
  const msg = $("msg");

  const t = (key, fallback) => {
    try {
      return chrome.i18n.getMessage(key) || fallback;
    } catch (_) {
      return fallback;
    }
  };
  document.querySelectorAll("[data-i18n]").forEach((el) => {
    el.textContent = t(el.dataset.i18n, el.textContent);
  });
  $("version").textContent = "v" + chrome.runtime.getManifest().version;

  function setStatus(kind, text) {
    status.className = "pill " + kind;
    statusText.textContent = text;
  }

  function showMessage(text) {
    msg.textContent = text;
    msg.classList.toggle("show", !!text);
  }

  function refreshStatus() {
    chrome.runtime.sendMessage({ type: "GET_STATUS" }, (res) => {
      if (chrome.runtime.lastError || !res) {
        setStatus("bad", t("statusOffline", "Offline"));
        return;
      }
      toggle.checked = !!res.interceptionEnabled;
      if (res.connected) setStatus("ok", t("statusConnected", "Connected"));
      else setStatus("warn", t("statusNoApp", "App not running"));
    });
  }

  // Grab / video only make sense on a normal website tab.
  chrome.tabs.query({ active: true, currentWindow: true }, (tabs) => {
    const url = (tabs && tabs[0] && tabs[0].url) || "";
    const web = /^https?:\/\//i.test(url);
    grabBtn.disabled = !web;
    dlPageBtn.disabled = !web;
    if (!web) showMessage(t("needWebTab", "Open a normal website tab to grab links or videos."));
  });

  toggle.addEventListener("change", () => {
    chrome.runtime.sendMessage({ type: "TOGGLE_INTERCEPTION", value: toggle.checked }, () => {
      void chrome.runtime.lastError;
    });
  });

  $("openAppBtn").addEventListener("click", () => {
    chrome.runtime.sendMessage({ type: "OPEN_APP" }, () => void chrome.runtime.lastError);
    window.close();
  });

  grabBtn.addEventListener("click", () => {
    showMessage("");
    grabBtn.disabled = true;
    const label = grabBtn.querySelector("[data-i18n=grabTitle]");
    const old = label.textContent;
    label.textContent = t("scanning", "Scanning…");
    chrome.runtime.sendMessage({ type: "GRAB_PAGE" }, (resp) => {
      if (chrome.runtime.lastError || !resp || !resp.success) {
        grabBtn.disabled = false;
        label.textContent = old;
        showMessage(
          (resp && resp.message) ||
            (chrome.runtime.lastError && chrome.runtime.lastError.message) ||
            t("grabFailed", "Grab failed — is Fast Downloader running?")
        );
        return;
      }
      window.close();
    });
  });

  dlPageBtn.addEventListener("click", () => {
    chrome.tabs.query({ active: true, currentWindow: true }, (tabs) => {
      const tab = tabs && tabs[0];
      if (!tab || !tab.url) return;
      chrome.runtime.sendMessage({
        type: "VIDEO_DOWNLOAD",
        mode: "yt",
        pageUrl: tab.url,
        formatId: "bv*+ba/b",
        qualityLabel: "Best",
        sourceLabel: "Popup",
        referrer: tab.url,
      }, () => void chrome.runtime.lastError);
      window.close();
    });
  });

  refreshStatus();
});
