import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import test from 'node:test';

const frontendRoot = process.cwd();
const repoRoot = resolve(frontendRoot, '..');
const frontendPublic = resolve(frontendRoot, 'public');
const webRoot = resolve(repoRoot, 'web');

const parseLocalRefs = (html: string, prefix: string): string[] => {
  const pattern = new RegExp(`(?:href|src)="(${prefix.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}[^"]+)"`, 'g');
  return Array.from(html.matchAll(pattern), (match) => match[1].replace(/[?#].*$/, ''));
};

const verifyAssetAndCssUrls = (assetPath: string, roots: string[]) => {
  for (const root of roots) {
    const file = resolve(root, assetPath.replace(/^\/+/, ''));
    assert.ok(existsSync(file), `missing asset: ${file}`);
    if (!file.endsWith('.css')) continue;
    const css = readFileSync(file, 'utf8');
    for (const match of css.matchAll(/url\(\s*['"]?([^'")]+)['"]?\s*\)/g)) {
      const raw = match[1];
      if (/^(?:data:|https?:|blob:|\/\/)/i.test(raw)) continue;
      const referenced = resolve(dirname(file), raw.replace(/[?#].*$/, ''));
      assert.ok(existsSync(referenced), `missing CSS dependency ${raw} referenced by ${file}`);
    }
  }
};

test('cloud frontend /third assets exist in both public and backend web roots', () => {
  const html = readFileSync(resolve(frontendRoot, 'index.html'), 'utf8');
  const refs = parseLocalRefs(html, '/third/');
  assert.ok(refs.length > 0, 'expected cloud frontend to reference /third assets');
  for (const ref of refs) {
    verifyAssetAndCssUrls(ref, [frontendPublic, webRoot]);
  }
});

test('admin /third assets exist under web/third', () => {
  const html = readFileSync(resolve(webRoot, 'index.html'), 'utf8');
  const refs = parseLocalRefs(html, './third/');
  assert.ok(refs.length > 0, 'expected admin page to reference ./third assets');
  for (const ref of refs) {
    verifyAssetAndCssUrls(ref.replace(/^\.\/third\//, '/'), [resolve(webRoot, 'third')]);
  }
});
