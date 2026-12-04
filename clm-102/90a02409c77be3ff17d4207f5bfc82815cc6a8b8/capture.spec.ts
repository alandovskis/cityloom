// Evidence capture for CLM-102 (not part of the change): the map zoomed out, in the light and the dark theme.
import { mapReady, mapStill, test } from "./fixtures";

const OUT = process.env.SHOTS!;

test("the map zoomed out, light then dark", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto("/map.html");
  await mapReady(page);
  await mapStill(page);
  // wait up to 10 s for the context source (there is none before the change)
  const hasContext = await page
    .waitForFunction(() => !!(window as any).cityloomMap.getSource("context"), null, { timeout: 10_000 })
    .then(() => true, () => false);
  const lines = hasContext
    ? await page.evaluate(() => (window as any).cityloomMap.getSource("context").serialize().data.features.length)
    : 0;
  console.log(`context source: ${hasContext}, context lines: ${lines}`);
  await page.evaluate(() => (window as any).cityloomMap.jumpTo({ zoom: (window as any).cityloomMap.getZoom() - 1.5 }));
  await mapStill(page);
  await page.screenshot({ path: `${OUT}/light-zoomed-out.png` });
  await page.locator("#account-btn").click();
  await page.locator('[data-theme-set="dark"]').click();
  await page.keyboard.press("Escape");
  await page.waitForTimeout(1500);
  await mapStill(page);
  await page.screenshot({ path: `${OUT}/dark-zoomed-out.png` });
  const layers: string[] = await page.evaluate(() => (window as any).cityloomMap.getStyle().layers.map((l: any) => l.id));
  console.log(`layers bottom to top: ${layers.join(", ")}`);
});
