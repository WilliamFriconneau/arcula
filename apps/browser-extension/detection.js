// SPDX-License-Identifier: AGPL-3.0-only
// What each site's page shows of a call: is one on, and its title. Nothing else is read: no participants,
// no chat, no captions. Nothing on the page is clicked or changed.
// The signs below have been tried on fictitious pages only: the real pages change often.
"use strict";

var ScribeDetection = (() => {
  const TITLE_MAX = 200;
  // Not the title of a meeting: the site's own name, or Zoom's default topic, which names the host.
  const GENERIC = /^(google meet|meet|microsoft teams|teams|zoom|zoom meeting|réunion zoom)$/i;
  const NAMES_THE_HOST = /['’]s? (zoom meeting|personal meeting room)$|^(réunion zoom|salle de réunion personnelle) de /i;

  // A title that is only a meeting code, a number, a link or an address is not passed on.
  function cleanTitle(raw) {
    const title = String(raw || "")
      .replace(/\s+/g, " ")
      .trim()
      .replace(/^\(\d+\) /, "");
    if (GENERIC.test(title) || NAMES_THE_HOST.test(title)) return "";
    if (/^[a-z]{3}-[a-z]{4}-[a-z]{3}$/i.test(title) || /^[\d\s-]+$/.test(title)) return "";
    if (/:\/\/|\b[\w.-]+\.(com|us|google)\/|\S@\S+\.\S/i.test(title)) return "";
    return title.slice(0, TITLE_MAX);
  }

  const shown = (el) => (el.checkVisibility ? el.checkVisibility() : true);
  const has = (doc, selector) => [...doc.querySelectorAll(selector)].some(shown);
  const hasButton = (doc, label) =>
    [...doc.querySelectorAll("button[aria-label], [role=button][aria-label]")].some(
      (b) => label.test(b.getAttribute("aria-label")) && shown(b),
    );
  const textOf = (doc, selector) => doc.querySelector(selector)?.textContent || "";

  const SITES = {
    meet: {
      matches: (at) => at.hostname === "meet.google.com",
      inCall: (doc) => hasButton(doc, /^\s*(leave call|quitter l.appel|salir de la llamada)/i),
      title: (doc) =>
        doc.querySelector("[data-meeting-title]")?.getAttribute("data-meeting-title") ||
        doc.title.replace(/^Meet\s*[-–—:]\s*/i, ""),
      // The meeting's code, to tell one meeting from the next in the same tab. It stays in the page.
      key: (at) => at.pathname.split("/")[1] || "",
    },
    teams: {
      matches: (at) => /^teams\.(microsoft\.com|live\.com|cloud\.microsoft)$/.test(at.hostname),
      inCall: (doc) =>
        has(doc, "#hangup-button, [data-tid='hangup-main-btn'], [data-tid='call-hangup'], [data-tid='hangup-button']") ||
        (has(doc, "[data-tid='calling-screen'], [data-tid='call-screen']") &&
          hasButton(doc, /^\s*(leave|quitter|raccrocher|hang ?up)/i)),
      // Only the call's own title: the tab's title can name a chat, hence a person.
      title: (doc) => textOf(doc, "[data-tid='call-title'], [data-tid='meeting-title']"),
      key: () => "",
    },
    zoom: {
      matches: (at) => at.hostname === "app.zoom.us" && at.pathname.startsWith("/wc/"),
      inCall: (doc) => has(doc, "button.footer__leave-btn, .footer__leave-btn-container button"),
      title: (doc) => textOf(doc, ".meeting-info-container__meeting-topic, .meeting-topic"),
      key: (at) => at.pathname.match(/\d{8,}/)?.[0] || "",
    },
  };

  function siteFor(at) {
    for (const [service, site] of Object.entries(SITES)) if (site.matches(at)) return { service, ...site };
    return null;
  }

  return { cleanTitle, siteFor };
})();
