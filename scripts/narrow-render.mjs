// Renders the pages at 390 px wide in Chromium and fails when the page scrolls
// sideways. Run it against a throwaway instance:
//
//   node scripts/narrow-render.mjs http://127.0.0.1:18792
//
// It creates the first account on an empty instance (name "render-check"), so
// never point it at real data. Playwright is only needed here, not by cargo test.
import { createRequire } from "node:module";
const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_PATH || "playwright");

const base = process.argv[2] || "http://127.0.0.1:18792";
const pages = ["/", "/app", "/account", "/settings", "/aide"];
const failures = [];

const browser = await chromium.launch({ headless: true });
const context = await browser.newContext({
  viewport: { width: 390, height: 844 },
  locale: "fr-FR",
});
const page = await context.newPage();

await page.goto(base + "/", { waitUntil: "networkidle" });
if (await page.locator('form[action="/onboarding"]').count()) {
  await page.fill('form[action="/onboarding"] input[name="account"]', "render-check");
  const accept = page.locator('form[action="/onboarding"] input[name="accept"]');
  if (await accept.count()) await accept.check();
  await page.click('form[action="/onboarding"] button[type="submit"]');
  await page.waitForLoadState("networkidle");
}

for (const path of pages) {
  await page.goto(base + path, { waitUntil: "networkidle" });
  const report = await page.evaluate(() => {
    const doc = document.scrollingElement || document.documentElement;
    const tables = Array.from(document.querySelectorAll("table")).map((table) => ({
      display: getComputedStyle(table).display,
      insideWrapper: Boolean(table.closest(".table-wrap")),
    }));
    return {
      url: location.pathname,
      scrollWidth: doc.scrollWidth,
      clientWidth: doc.clientWidth,
      tables,
    };
  });
  if (report.scrollWidth > 390) {
    failures.push(`${path}: page scrolls to ${report.scrollWidth}px at 390px wide`);
  }
  for (const table of report.tables) {
    if (table.display !== "table") {
      failures.push(`${path}: a table renders with display ${table.display}`);
    }
    if (!table.insideWrapper) {
      failures.push(`${path}: a table is not inside .table-wrap`);
    }
  }
  console.log(
    `${path}: ${report.scrollWidth}px wide, ${report.tables.length} table(s)`,
  );
}

await browser.close();
if (failures.length) {
  console.error("FAIL\n" + failures.join("\n"));
  process.exit(1);
}
console.log("OK: no horizontal overflow at 390px");
