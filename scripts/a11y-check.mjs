// Checks keyboard and touch basics in Chromium against a throwaway instance:
//
//   node scripts/a11y-check.mjs http://127.0.0.1:18813
//
// It creates the first account on an empty instance (name "a11y-check"), so
// never point it at real data. Playwright is only needed here, not by cargo
// test. It fails when the focus ring is invisible, an inline link in a list is
// too small to tap, the current tab is not marked or the skip link is missing.
import { createRequire } from "node:module";
const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_PATH || "playwright");

const base = process.argv[2] || "http://127.0.0.1:18813";
const failures = [];

const luminance = (color) => {
  const parts = color.match(/[\d.]+/g).map(Number);
  const [r, g, b] = parts.slice(0, 3).map((value) => {
    const c = value / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const ratio = (a, b) => {
  const [x, y] = [luminance(a), luminance(b)].sort((m, n) => n - m);
  return (x + 0.05) / (y + 0.05);
};

const browser = await chromium.launch({ headless: true });
const context = await browser.newContext({
  viewport: { width: 390, height: 844 },
  locale: "fr-FR",
});
const page = await context.newPage();

await page.goto(base + "/", { waitUntil: "networkidle" });
if (await page.locator('form[action="/onboarding"]').count()) {
  await page.fill('form[action="/onboarding"] input[name="account"]', "a11y-check");
  const accept = page.locator('form[action="/onboarding"] input[name="accept"]');
  if (await accept.count()) await accept.check();
  await page.click('form[action="/onboarding"] button[type="submit"]');
  await page.waitForLoadState("networkidle");
}

// Finish the storage step so the application pages are reachable.
await page.goto(base + "/setup", { waitUntil: "networkidle" });
if (await page.locator('form[action="/setup"] input[value="sqlite"]').count()) {
  await page.check('form[action="/setup"] input[value="sqlite"]');
  await page.click('form[action="/setup"] button[type="submit"]');
  await page.waitForLoadState("networkidle");
}

// An account without a password is sent to the password step.
await page.goto(base + "/app", { waitUntil: "networkidle" });
if (await page.locator('form[action="/set-password"]').count()) {
  await page.fill('form[action="/set-password"] input[name="new"]', "test-password-123");
  await page.fill('form[action="/set-password"] input[name="confirm"]', "test-password-123");
  await page.click('form[action="/set-password"] button[type="submit"]');
  await page.waitForLoadState("networkidle");
}

// 1. A skip link exists and moves the focus into the content.
await page.goto(base + "/app", { waitUntil: "networkidle" });
await page.keyboard.press("Tab");
const first = await page.evaluate(() => {
  const el = document.activeElement;
  return { tag: el.tagName, className: el.className, href: el.getAttribute("href") };
});
if (first.tag !== "A" || !String(first.className).includes("skip")) {
  failures.push(`first tab stop is ${first.tag}.${first.className}, not the skip link`);
}
if (!(await page.locator("main#contenu").count())) {
  failures.push("the content area has no id=contenu target");
}

// 2. The current tab is marked for assistive technology.
await page.goto(base + "/aide", { waitUntil: "networkidle" });
const current = await page.evaluate(() =>
  document.querySelector('nav.tabs a[aria-current="page"]')?.getAttribute("href") || null,
);
if (current !== "/aide") {
  failures.push(`no aria-current on the current tab (got ${current})`);
}

// 3. The focus ring stays visible on a dark button.
await page.goto(base + "/account", { waitUntil: "networkidle" });
const ring = await page.evaluate(() => {
  const button = document.querySelector("button");
  if (!button) return null;
  button.focus();
  const style = getComputedStyle(button);
  let background = "rgb(255, 255, 255)";
  for (let node = button; node; node = node.parentElement) {
    const value = getComputedStyle(node).backgroundColor;
    if (value && value !== "rgba(0, 0, 0, 0)" && value !== "transparent") {
      background = value;
      break;
    }
  }
  return {
    outline: style.outlineColor,
    style: style.outlineStyle,
    width: parseFloat(style.outlineWidth),
    shadow: style.boxShadow,
    background,
  };
});
if (!ring || ring.style === "none" || ring.width < 2) {
  failures.push(`no stylesheet focus ring on buttons: ${JSON.stringify(ring)}`);
} else if (ratio(ring.outline, ring.background) < 3 && !ring.shadow.includes("rgb")) {
  failures.push(
    `focus ring contrast ${ratio(ring.outline, ring.background).toFixed(2)}:1 against ${ring.background}`,
  );
}

// 4. Inline links in the memory list are at least 24 px tall.
await page.goto(base + "/app/space/inbox", { waitUntil: "networkidle" });
const sizes = await page.evaluate(() =>
  Array.from(document.querySelectorAll(".chips a, ul.notes a, main > p > a")).map((link) => ({
    text: link.textContent.trim().slice(0, 24),
    height: Math.round(link.getBoundingClientRect().height),
  })),
);
for (const link of sizes) {
  if (link.height > 0 && link.height < 24) {
    failures.push(`link "${link.text}" is ${link.height}px tall, under 24px`);
  }
}

await browser.close();
if (failures.length) {
  console.error("FAIL\n" + failures.join("\n"));
  process.exit(1);
}
console.log(`OK: skip link, focus ring, current tab, ${sizes.length} link(s) at 24px or more`);
