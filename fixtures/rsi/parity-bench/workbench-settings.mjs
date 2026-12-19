import {openSidebarSettings} from '../web-product/workbench-browser.mjs';

export async function openSettings(page, native, locale) {
  if (native) {
    await openSidebarSettings(page);
  } else {
    await page.getByRole('button', {name:locale === 'en' ? 'Account menu' : '账号菜单', exact:true}).click();
    await page.getByRole('menuitem', {name:locale === 'en' ? /^Settings\b/ : /^设置/}).click();
  }
  const overlay = page.getByRole('dialog', {name:/^(Settings|设置中心|设置)$/});
  await overlay.getByRole('button', {name:/^(Close|关闭)$/}).waitFor();
  return overlay;
}

export async function waitForTheme(page, native, theme) {
  await page.waitForFunction(({ native, theme }) => {
    const root = document.documentElement;
    return (native ? root.dataset.theme : root.style.colorScheme) === theme;
  }, { native, theme });
}
