import { test, expect, type Page } from '@playwright/test';

const PASSWORD = 'Passw0rd!23';

const filesRegion = (page: Page) => page.locator('.messenger-sidebar-files-region').first();
const rowByName = (page: Page, name: string) =>
  filesRegion(page)
    .locator('.workspace-file-row')
    .filter({ has: page.locator('.workspace-file-name').filter({ hasText: name }) });

const openPreview = async (page: Page, name: string) => {
  const row = rowByName(page, name);
  await expect(row).toBeVisible({ timeout: 20_000 });
  await row.click({ button: 'right' });
  const menu = page.locator('.workspace-files-menu');
  await expect(menu).toBeVisible();
  await menu.locator('.workspace-files-menu-item').filter({ hasText: /^预览$/ }).click();
};

test.use({ locale: 'zh-CN', viewport: { width: 1440, height: 1000 } });

test('云端 CSV 默认表格浏览，支持引号、分页与源码切换', async ({ page, request }) => {
  test.setTimeout(120_000);
  const nonce = `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
  const username = `e2e_csv_${nonce}`;
  const filename = `data-${nonce}.csv`;
  const pageErrors: string[] = [];
  page.on('pageerror', (error) => pageErrors.push(String(error)));

  const registered = await request.post('/wunder/auth/register', {
    data: { username, password: PASSWORD }
  });
  expect(registered.ok(), `register failed: ${registered.status()}`).toBeTruthy();

  await page.addInitScript(() => localStorage.setItem('wunder_language', 'zh-CN'));
  await page.goto('/login');
  await page.locator('.auth-input[type="text"]').first().fill(username);
  await page.locator('.auth-input[type="password"]').first().fill(PASSWORD);
  await page.locator('.auth-submit-btn').first().click();
  await expect(filesRegion(page)).toBeVisible({ timeout: 30_000 });

  const records = [
    'name,note,group',
    'Alpha,"hello, world",A',
    'Beta,"line 1\nline 2",B',
    'Gamma,"said ""hi""",C',
    ...Array.from({ length: 100 }, (_, index) => `row-${index + 4},value ${index + 4},D`)
  ];
  await filesRegion(page).locator('input[type="file"]').setInputFiles({
    name: filename,
    mimeType: 'text/csv',
    buffer: Buffer.from(records.join('\r\n'), 'utf-8')
  });
  await expect(rowByName(page, filename)).toBeVisible({ timeout: 30_000 });
  const updateDialog = page.getByRole('dialog', { name: '更新', exact: true });
  if (await updateDialog.isVisible()) {
    await updateDialog.getByRole('button', { name: '知道了', exact: true }).click();
    await expect(updateDialog).toBeHidden();
  }
  await openPreview(page, filename);

  const dialog = page.locator('.workspace-dialog.workspace-dialog--file-preview');
  await expect(dialog).toBeVisible({ timeout: 20_000 });
  const table = dialog.locator('.workspace-csv-table');
  await expect(table).toBeVisible({ timeout: 20_000 });
  await expect(table.locator('thead')).toContainText('name');
  await expect(table.locator('thead')).toContainText('note');
  await expect(table.locator('tbody')).toContainText('hello, world');
  await expect(table.locator('tbody')).toContainText(/line 1\s+line 2/);
  await expect(table.locator('tbody')).toContainText('said "hi"');
  await expect(table.locator('tbody tr')).toHaveCount(100);
  await expect(dialog.locator('.workspace-csv-status')).toContainText('共 103 行 · 3 列');

  await dialog.getByRole('button', { name: '下一页', exact: true }).click();
  await expect(table.locator('tbody tr')).toHaveCount(3);
  await expect(table.locator('tbody')).toContainText('row-103');
  await dialog.getByRole('button', { name: '上一页', exact: true }).click();
  await expect(table.locator('tbody tr')).toHaveCount(100);

  await dialog.getByRole('button', { name: '编辑', exact: true }).click();
  await expect(dialog.locator('.cm-content')).toContainText('"hello, world"');
  await expect(dialog.locator('.workspace-csv-table')).toHaveCount(0);
  await dialog.getByRole('button', { name: '预览', exact: true }).click();
  await expect(dialog.locator('.workspace-csv-table')).toBeVisible();

  expect(pageErrors).toEqual([]);
});
