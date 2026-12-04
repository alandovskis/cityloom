// Evidence capture for CLM-105 (not part of the change): a width typed in feet, in English and French.
import { expect, openStreet, test } from "./fixtures";

const OUT = process.env.SHOTS!;

for (const lang of ["en", "fr-CA"]) {
  test(`a width typed in feet (${lang})`, async ({ page }) => {
    if (lang === "fr-CA") await page.addInitScript(() => localStorage.setItem("cityloom-lang", "fr-CA"));
    await openStreet(page);
    await expect(page.locator("#drawing")).toBeVisible();
    await page.locator("#account-btn").click();
    await page.locator('[data-unit="ft"]').click();
    await page.keyboard.press("Escape");
    await page.locator("#wrap").focus();
    await page.keyboard.press("ArrowRight");
    for (const typed of lang === "en" ? ["5", "4.9"] : ["5", "4,9"]) {
      await page.keyboard.press("Enter");
      const width = page.locator("#inspector input").first();
      await expect(width).toBeFocused();
      await width.fill(typed);
      await width.press("Enter");
      await page.waitForTimeout(300);
      const value = await page.locator("#inspector input").first().inputValue();
      const fit = (await page.locator("#fit").innerText()).trim();
      console.log(`${lang}: typed "${typed}" -> field "${value}", fit line "${fit}"`);
      await page.screenshot({ path: `${OUT}/${lang}-typed-${typed.replace(/[.,]/, "_")}.png`, fullPage: false });
    }
  });
}
