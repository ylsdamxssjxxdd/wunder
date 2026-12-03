import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import test from 'node:test';

const panel = readFileSync(
  resolve(process.cwd(), 'src/views/messenger/workspace/WorkspaceFilesPanel.vue'),
  'utf8'
);

test('workspace file area exposes explicit upload and download controls', () => {
  assert.match(panel, /ref="uploadInputRef"/);
  assert.match(panel, /@click="openUploadPicker"/);
  assert.match(panel, /@change="handleUploadInputChange"/);
  assert.match(panel, /const handleUploadInputChange =/);
  assert.match(panel, /const handleDownloadCurrentDirectory =/);
  assert.match(panel, /archiveDirectory\(uploadTarget\.value,/);
});

test('file and archive downloads share visible progress, cancellation and retry', () => {
  assert.match(panel, /createWorkspaceDownloadQueue/);
  assert.match(panel, /class="workspace-files-uploads workspace-files-downloads"/);
  assert.match(panel, /downloadQueue\.cancel\(task\.id\)/);
  assert.match(panel, /downloadQueue\.retry\(task\.id\)/);
  assert.match(panel, /enqueueDownloads\(\[\{ path: row\.path, name: row\.name, size: row\.size \}\]\)/);
  assert.match(panel, /enqueueDownloads\(\[\{ path, name: `\$\{name\}\.zip`, archive: true \}\]\)/);
});
