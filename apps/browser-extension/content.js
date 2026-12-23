// SPDX-License-Identifier: AGPL-3.0-only
// Watches one page and tells the extension: in a call (with its title), call over, page gone.
"use strict";

(() => {
  const site = ScribeDetection.siteFor(location);
  if (!site) return;
  const api = globalThis.browser || globalThis.chrome;
  // The leave button may vanish for a moment while the page redraws.
  const END_GRACE = 4000;
  // In a call, say so again now and then: silence means the page is gone.
  const BEAT = 10000;

  let call = null; // { title, key, sentAt, missingSince }
  let lookedAt = 0;

  function send(state, title = "") {
    try {
      api.runtime.sendMessage({ type: "scribe-call", service: site.service, state, title }).catch(() => {});
    } catch {
      // The extension was reloaded: this page's script is left without it.
    }
  }

  function look() {
    const now = (lookedAt = Date.now());
    if (!site.inCall(document)) {
      if (!call) return;
      call.missingSince ||= now;
      if (now - call.missingSince >= END_GRACE) {
        call = null;
        send("ended");
      }
      return;
    }
    const key = site.key(location);
    // Another meeting code in the same tab: another meeting.
    if (call && call.key && key && call.key !== key) {
      call = null;
      send("ended");
    }
    const title = ScribeDetection.cleanTitle(site.title(document)) || call?.title || "";
    const news = !call || title !== call.title || now - call.sentAt >= BEAT;
    call = { title, key: key || call?.key || "", sentAt: news ? now : call.sentAt, missingSince: 0 };
    if (news) send("active", title);
  }

  // Page changes as well as the clock: the browser slows the timers of hidden tabs.
  new MutationObserver(() => {
    if (Date.now() - lookedAt >= 500) look();
  }).observe(document.documentElement, { subtree: true, childList: true, attributes: true });
  setInterval(look, 1000);
  addEventListener("pagehide", () => {
    if (!call) return;
    call = null;
    send("gone");
  });
})();
