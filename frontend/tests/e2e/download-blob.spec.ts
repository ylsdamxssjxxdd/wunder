import { expect, test } from '@playwright/test';

type DownloadWindow = Window & {
  __downloadBlobType?: string;
  __saveBlobAsDownload: (blob: Blob, name: string, options: { notify: boolean }) => void;
};

test('PDF、HTML 和 DOCX 只触发保存，不打开新页面', async ({ page }) => {
  await page.goto('/__e2e/messenger-heavy-history');
  await page.evaluate(async () => {
    const scope = window as DownloadWindow;
    const createObjectUrl = URL.createObjectURL.bind(URL);
    URL.createObjectURL = (blob: Blob) => {
      scope.__downloadBlobType = blob.type;
      return createObjectUrl(blob);
    };
    const modulePath = '/src/utils/downloadBlob.ts';
    const { saveBlobAsDownload } = await import(modulePath);
    scope.__saveBlobAsDownload = saveBlobAsDownload;
  });

  const pageCount = page.context().pages().length;
  for (const [filename, type, content] of [
    ['guide.pdf', 'application/pdf', '%PDF-1.7'],
    ['page.html', 'text/html', '<h1>document</h1>'],
    ['report.docx', 'application/vnd.openxmlformats-officedocument.wordprocessingml.document', 'document']
  ] as const) {
    const downloadPromise = page.waitForEvent('download');
    await page.evaluate(async ({ filename, type, content }) => {
      const scope = window as DownloadWindow;
      scope.__saveBlobAsDownload(new Blob([content], { type }), filename, { notify: false });
    }, { filename, type, content });
    const download = await downloadPromise;
    expect(download.suggestedFilename()).toBe(filename);
    expect(
      await page.evaluate(() => (window as Window & { __downloadBlobType?: string }).__downloadBlobType)
    ).toBe('application/octet-stream');
    expect(page.context().pages().length).toBe(pageCount);
  }
});
