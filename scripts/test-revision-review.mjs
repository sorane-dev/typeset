// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { chromium } from "@playwright/test";

// Run with --update-csp after editing the inline stylesheet or script.
const file = new URL("../crates/sorane-typeset/src/bin/revision/review.html", import.meta.url);
const template = (await readFile(file, "utf8")).replaceAll("\r\n", "\n");
let updated = template;
for (const tag of ["script", "style"]) {
  const body = template.split(`<${tag}>`)[1].split(`</${tag}>`)[0];
  const hash = createHash("sha256").update(body).digest("base64");
  updated = updated.replace(new RegExp(`${tag}-src 'sha256-[^']+'`), `${tag}-src 'sha256-${hash}'`);
}
if (process.argv[2] === "--update-csp") {
  await writeFile(file, updated);
  process.exit(0);
}
assert.ok(updated === template, "Refresh the HTML template with node scripts/test-revision-review.mjs --update-csp");
const cli = resolve(process.argv[2] || "target/debug/sorane-typeset");
const dir = await mkdtemp(join(tmpdir(), "sorane-review-"));
const browser = await chromium.launch();
try {
  const title = "Example </script><em>literal</em>";
  const html = join(dir, "proof.html");
  await writeFile(join(dir, "old.md"), "# Chapter\n\nPrevious edition.\n");
  await writeFile(join(dir, "new.md"), "# Chapter\n\nCurrent edition.\n");
  execFileSync(cli, ["--auto-fonts", "--title", title, "--lang", "en",
    "--diff-against", "old.md", "--diff-html", "proof.html", "--diff-json", "changes.json",
    "--diff-pdf", "redline.pdf", "-o", "new.pdf", "new.md"], { cwd: dir });
  const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
  const errors = [];
  page.on("pageerror", e => errors.push(e.message));
  page.on("console", m => { if (m.type() === "error") errors.push(m.text()); });
  page.on("request", r => { if (/^https?:/.test(r.url())) errors.push(r.url()); });
  await page.goto(pathToFileURL(html).href);
  assert.deepEqual(errors, []);
  assert.equal(await page.locator("#title").textContent(), title);
  assert.equal(await page.locator("#title em").count(), 0);
  assert.equal(await page.locator("#priority").textContent(), "1");
  assert.equal(await page.locator(".before mark").first().textContent(), "Previous");
  assert.equal(await page.locator(".after mark").first().textContent(), "Current");
  assert.equal(await page.locator("#links a[href*='.pdf']").count(), 2);
  assert.equal(await page.locator("#links a[href^='#']").getAttribute("href"), "#t0");
  const unsaved = () => page.evaluate(() => !window.dispatchEvent(new Event("beforeunload", { cancelable: true })));
  assert.equal(await unsaved(), false);
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth), 390);
  const data = JSON.parse(await page.locator("#review-data").textContent());
  assert.deepEqual(data.report, JSON.parse(await readFile(join(dir, "changes.json"), "utf8")));
  await page.locator("#memo").fill("Check wording");
  await page.locator("#choices [data-key=fix]").click();
  assert.equal(await unsaved(), true);
  const download = page.waitForEvent("download");
  await page.locator("#save").click();
  const record = await (await download).path();
  const saved = JSON.parse(await readFile(record, "utf8"));
  assert.equal(saved.entries[0].state, "fix");
  assert.equal(await unsaved(), false);
  await page.reload();
  await page.locator("#file").setInputFiles(record);
  await page.waitForFunction(() => document.getElementById("memo").value === "Check wording");
  await page.locator("#file").setInputFiles({
    name: "other.json", mimeType: "application/json",
    buffer: Buffer.from(JSON.stringify({ ...saved, reportId: "other" })),
  });
  await page.getByText("Invalid notes or a different revision.").waitFor();
  await page.locator("#tabs [data-key=page]").click();
  assert.equal(await page.locator("#list .row").count(), data.report.changed_pages.length);
  await page.locator("#links a[href^='#']").click();
  assert.equal(new URL(page.url()).hash, "#p1");
  await page.reload();
  assert.equal(await page.locator("#tabs [data-key=page]").getAttribute("aria-pressed"), "true");
  await page.goto(pathToFileURL(html).href + "#t0");
  await page.locator(".after mark").first().waitFor();
  assert.equal(await page.locator("#tabs [data-key=text]").getAttribute("aria-pressed"), "true");
  assert.deepEqual(errors, []);
} finally {
  await browser.close();
  await rm(dir, { recursive: true, force: true });
}
