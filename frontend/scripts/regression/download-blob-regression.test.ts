import assert from 'node:assert/strict';
import test from 'node:test';

import { saveBlobAsDownload } from '../../src/utils/downloadBlob';

test('文档下载统一使用二进制 Blob 和 download 锚点，不触发页面打开', async () => {
  const createdBlobs: Blob[] = [];
  const anchors: Array<Record<string, unknown>> = [];
  const urlCreateDescriptor = Object.getOwnPropertyDescriptor(URL, 'createObjectURL');
  const urlRevokeDescriptor = Object.getOwnPropertyDescriptor(URL, 'revokeObjectURL');
  const windowDescriptor = Object.getOwnPropertyDescriptor(globalThis, 'window');
  const documentDescriptor = Object.getOwnPropertyDescriptor(globalThis, 'document');

  Object.defineProperty(URL, 'createObjectURL', {
    configurable: true,
    value: (blob: Blob) => {
      createdBlobs.push(blob);
      return `blob:download-${createdBlobs.length}`;
    }
  });
  Object.defineProperty(URL, 'revokeObjectURL', { configurable: true, value: () => {} });
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: { setTimeout: () => 1 }
  });
  Object.defineProperty(globalThis, 'document', {
    configurable: true,
    value: {
      body: { appendChild: () => {} },
      createElement: () => {
        const anchor: Record<string, unknown> = {
          style: {},
          click: () => { anchor.clicked = true; },
          remove: () => { anchor.removed = true; }
        };
        anchors.push(anchor);
        return anchor;
      }
    }
  });

  const restore = () => {
    if (urlCreateDescriptor) Object.defineProperty(URL, 'createObjectURL', urlCreateDescriptor);
    if (urlRevokeDescriptor) Object.defineProperty(URL, 'revokeObjectURL', urlRevokeDescriptor);
    if (windowDescriptor) Object.defineProperty(globalThis, 'window', windowDescriptor);
    else Reflect.deleteProperty(globalThis, 'window');
    if (documentDescriptor) Object.defineProperty(globalThis, 'document', documentDescriptor);
    else Reflect.deleteProperty(globalThis, 'document');
  };

  try {
    for (const [name, type, content] of [
      ['guide.pdf', 'application/pdf', '%PDF-1.7'],
      ['page.html', 'text/html', '<h1>document</h1>'],
      ['report.docx', 'application/vnd.openxmlformats-officedocument.wordprocessingml.document', 'document']
    ] as const) {
      saveBlobAsDownload(new Blob([content], { type }), name, { notify: false });
      const saved = createdBlobs.at(-1);
      const anchor = anchors.at(-1);
      assert.equal(saved?.type, 'application/octet-stream');
      assert.equal(await saved?.text(), content);
      assert.equal(anchor?.download, name);
      assert.equal(anchor?.target, undefined);
      assert.equal(anchor?.clicked, true);
      assert.equal(anchor?.removed, true);
    }
  } finally {
    restore();
  }
});
