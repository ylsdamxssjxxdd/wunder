import assert from 'node:assert/strict';
import test from 'node:test';

import {
  isWorkspaceCsvDocumentPath,
  parseWorkspaceCsv,
  workspaceCsvColumnLabel
} from '../../src/utils/workspaceCsvPreview';

test('CSV 路径识别忽略大小写和查询参数', () => {
  assert.equal(isWorkspaceCsvDocumentPath('data.csv'), true);
  assert.equal(isWorkspaceCsvDocumentPath('DATA.CSV'), true);
  assert.equal(isWorkspaceCsvDocumentPath('data.csv?download=1'), true);
  assert.equal(isWorkspaceCsvDocumentPath('data.txt'), false);
});

test('CSV 解析保留空单元格并兼容 BOM 与 CRLF', () => {
  assert.deepEqual(parseWorkspaceCsv('\uFEFFname,note,empty\r\nAlpha,hello,\r\n'), [
    ['name', 'note', 'empty'],
    ['Alpha', 'hello', '']
  ]);
});

test('CSV 引号内逗号、换行和双引号不会拆错单元格', () => {
  assert.deepEqual(parseWorkspaceCsv('name,note\nAlpha,"hello, world"\nBeta,"line 1\nline 2"\nGamma,"said ""hi"""'), [
    ['name', 'note'],
    ['Alpha', 'hello, world'],
    ['Beta', 'line 1\nline 2'],
    ['Gamma', 'said "hi"']
  ]);
});

test('CSV 末行逗号产生空单元格，末尾换行不产生幻影行', () => {
  assert.deepEqual(parseWorkspaceCsv('a,b,\n1,2,'), [
    ['a', 'b', ''],
    ['1', '2', '']
  ]);
  assert.deepEqual(parseWorkspaceCsv(''), []);
  assert.deepEqual(parseWorkspaceCsv('""'), [['']]);
  assert.deepEqual(parseWorkspaceCsv('""\n'), [['']]);
});

test('CSV 空表头使用连续表格列名', () => {
  assert.deepEqual([0, 25, 26, 51, 52, 701, 702].map(workspaceCsvColumnLabel), [
    'A',
    'Z',
    'AA',
    'AZ',
    'BA',
    'ZZ',
    'AAA'
  ]);
});
