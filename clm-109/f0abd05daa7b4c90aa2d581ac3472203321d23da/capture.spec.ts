// Evidence capture for CLM-109 (not part of the change): the profile's grouped form, and a calming figure at work.
import type { Page } from "@playwright/test";
import { addFromMenu, chooseCell, expect, openStreet, placesOnMap, showStreetLevel, streetLength, test } from "./fixtures";

const OUT = process.env.SHOTS!;

async function createProfile(page: Page, name: string) {
  const manage = page.locator(".standards-manage");
  if (!(await manage.evaluate((d) => (d as HTMLDetailsElement).open))) await manage.locator("> summary").click();
  await page.locator("#standards-name").fill(name);
  await page.locator("#standards-create").click();
  await expect(page.locator("#standards-edit-form")).toBeVisible();
}

for (const lang of ["en", "fr-CA"]) {
  test(`the profile's edit form (${lang})`, async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 6000 });
    if (lang === "fr-CA") await page.addInitScript(() => localStorage.setItem("cityloom-lang", "fr-CA"));
    await openStreet(page);
    await expect(page.locator("#drawing")).toBeVisible();
    await showStreetLevel(page);
    await createProfile(page, "Capture");
    const form = page.locator("#standards-edit-form");
    const legends = await form.locator("fieldset.standards-group > legend").allTextContents();
    const inputs = await form.locator("input[id^=standards-]").evaluateAll((es) => es.map((e) => e.id));
    console.log(`${lang}: groups ${legends.length}: ${legends.join(" | ")}`);
    console.log(`${lang}: ${inputs.length} inputs: ${inputs.join(", ")}`);
    await form.screenshot({ path: `${OUT}/${lang}-edit-form.png` });
    const groups = form.locator("fieldset.standards-group");
    for (let i = 0; i < (await groups.count()); i++) {
      await groups.nth(i).scrollIntoViewIfNeeded();
      await groups.nth(i).screenshot({ path: `${OUT}/${lang}-group-${i + 1}.png` });
    }
    if ((await page.locator("#standards-table-min").count()) > 0) {
      const ramp = form.locator("label[for=standards-ramp]");
      console.log(`${lang}: ramp label: ${(await ramp.innerText()).replace(/\s+/g, " ")}`);
      console.log(`${lang}: table speed label: ${(await form.locator("label[for=standards-table-speed]").innerText()).replace(/\s+/g, " ")}`);
      console.log(`${lang}: small tree soil label: ${(await form.locator("label[for=standards-tree-soil-s]").innerText()).replace(/\s+/g, " ")}`);
      await page.locator("#standards-table-min").fill(lang === "en" ? "2" : "2");
      await page.locator("#standards-save").click();
      await expect(page.locator("#standards-error")).toBeVisible();
      console.log(`${lang}: table-min 2 -> error: ${await page.locator("#standards-error").innerText()}`);
      await page.locator("#standards-table-min").fill("6");
      await page.locator("#standards-table-speed").fill("120");
      await page.locator("#standards-save").click();
      await expect(page.locator("#standards-error")).toBeVisible();
      console.log(`${lang}: table-speed 120 -> error: ${await page.locator("#standards-error").innerText()}`);
      await page.locator("#standards-error").scrollIntoViewIfNeeded();
      await page.screenshot({ path: `${OUT}/${lang}-refused.png` });
    }
  });
}

test("a calming figure set in its group changes the raised-element check (en)", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 1000 });
  await page.goto("/map.html");
  let found = false;
  for (const href of (await placesOnMap(page)).streets) {
    await page.goto("/" + href);
    await expect(page.locator("#plan svg")).toBeVisible();
    if ((await page.locator("#calming-strip").count()) === 0) continue;
    if ((await streetLength(page)) >= 20) { found = true; break; }
  }
  expect(found).toBe(true);
  await chooseCell(page, page.locator("#calming-0"));
  await addFromMenu(page, "Raised table");
  await chooseCell(page, page.locator("#calming-0"));
  await page.locator("#calming-length").fill("7");
  await page.locator("#calming-length").press("Enter");
  await showStreetLevel(page);
  await createProfile(page, "Long tables");
  if ((await page.locator("#standards-table-min").count()) === 0) {
    console.log("no #standards-table-min field: a profile cannot set the shortest raised table");
    await page.locator("#standards-edit-form").screenshot({ path: `${OUT}/calming-no-field.png` });
    return;
  }
  await page.locator("#standards-table-min").fill("9");
  await page.locator("#standards-save").click();
  await page.locator("#standards-in-force").selectOption({ label: "Long tables" });
  await page.locator("#t-checks").click();
  const row = page.locator("#checks li").filter({ hasText: "Raised elements long enough, on a roadway" });
  await expect(row).toHaveClass(/\bbad\b/);
  console.log(`with "Long tables": class ${await row.getAttribute("class")}; text: ${(await row.innerText()).replace(/\s+/g, " ")}`);
  await row.scrollIntoViewIfNeeded();
  await page.screenshot({ path: `${OUT}/calming-check-with-profile.png` });
  await showStreetLevel(page);
  await page.locator("#standards-in-force").selectOption({ value: "" });
  await page.locator("#t-checks").click();
  const passing = page.locator("#checks-passing");
  if ((await passing.getAttribute("aria-expanded")) === "false") await passing.click();
  await expect(row).toHaveClass(/\bok\b/);
  console.log(`with the built-in standards: class ${await row.getAttribute("class")}; text: ${(await row.innerText()).replace(/\s+/g, " ")}`);
  await row.scrollIntoViewIfNeeded();
  await page.screenshot({ path: `${OUT}/calming-check-built-in.png` });
});
