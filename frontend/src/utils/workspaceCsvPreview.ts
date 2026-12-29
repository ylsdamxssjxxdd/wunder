import { extractWorkspaceResourceExtension } from './workspaceResourceMetadata';

export const isWorkspaceCsvDocumentPath = (path = ''): boolean =>
  extractWorkspaceResourceExtension(path) === 'csv';

export const parseWorkspaceCsv = (source: string): string[][] => {
  const text = String(source || '').replace(/^\uFEFF/, '');
  if (!text) return [];

  const rows: string[][] = [];
  let row: string[] = [];
  let field = '';
  let quoted = false;

  const finishRow = () => {
    row.push(field);
    rows.push(row);
    row = [];
    field = '';
  };

  for (let index = 0; index < text.length; index += 1) {
    const char = text[index];
    if (quoted) {
      if (char === '"') {
        if (text[index + 1] === '"') {
          field += '"';
          index += 1;
        } else {
          quoted = false;
        }
      } else {
        field += char;
      }
      continue;
    }

    if (char === '"' && !field) {
      quoted = true;
    } else if (char === ',') {
      row.push(field);
      field = '';
    } else if (char === '\n' || char === '\r') {
      if (char === '\r' && text[index + 1] === '\n') index += 1;
      finishRow();
    } else {
      field += char;
    }
  }

  if (quoted || (!text.endsWith('\n') && !text.endsWith('\r'))) finishRow();
  return rows;
};

export const workspaceCsvColumnLabel = (index: number): string => {
  let value = Math.max(0, Math.floor(Number(index) || 0)) + 1;
  let label = '';
  while (value > 0) {
    value -= 1;
    label = String.fromCharCode(65 + (value % 26)) + label;
    value = Math.floor(value / 26);
  }
  return label;
};
