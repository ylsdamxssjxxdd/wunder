// AI生成 · 时间线工具条目回归：错误/输出去重、参数化摘要、编辑类 diff 卡片。
import test from 'node:test';
import assert from 'node:assert/strict';

import {
  buildTimelineToolEntry,
  type TimelineToolEntry
} from '../../src/components/chat/toolTimelineModel';
import {
  buildTimelineEditPatchView,
  buildTimelinePatchView,
  isTimelineEditToolRun
} from '../../src/components/chat/toolTimelinePatch';
import type { RawToolRun, WorkflowItem } from '../../src/components/chat/toolWorkflowRunModel';
import { buildWorkflowToolRuns } from '../../src/components/chat/toolWorkflowRunModel';
import { buildTimelineStructuredView } from '../../src/components/chat/toolTimelineStructured';
import { extractToolResultDataObject } from '../../src/components/chat/toolWorkflowResultPayload';
import { formatDurationLabel, formatTokenLabel } from '../../src/components/chat/toolWorkflowCollapsedMetadata';

const t = (key: string, params?: Record<string, unknown>): string =>
  params && params.line !== undefined ? `${key}:${params.line}` : key;

const callItem = (detail: unknown, extra: Partial<WorkflowItem> = {}): WorkflowItem => ({
  detail: typeof detail === 'string' ? detail : JSON.stringify(detail),
  ...extra
});

const baseRun = (overrides: Partial<RawToolRun> = {}): RawToolRun => ({
  key: 'run-1',
  toolName: 'execute_command',
  toolDisplayName: '执行命令',
  toolRuntimeName: 'execute_command',
  toolFunctionName: '',
  callItem: null,
  outputItem: null,
  resultItem: null,
  ...overrides
});

const TRACEBACK = [
  'Traceback (most recent call last):',
  '  File "draw.py", line 18, in <module>',
  '    path = Path(np.vstack([verts, verts[0]]))',
  "ValueError: 'codes' must be a 1D list or array"
].join('\n');

test('a durable command yield does not become a running entry again after reload', () => {
  const run = baseRun({
    callItem: callItem({ args: { content: 'fixture-command --wait' } }, {
      eventType: 'tool_call', status: 'running'
    }),
    resultItem: callItem({
      data: { command_session_id: 'fixture-command', status: 'running', output: 'partial output' }
    }, { eventType: 'tool_result', status: 'completed' })
  });
  const entry = buildTimelineToolEntry(run, t);

  assert.equal(entry.status, 'completed');
  assert.equal(entry.commandSettled, false);
  assert.equal(entry.summary, 'fixture-command --wait');
  assert.equal(entry.detailText, 'partial output');
});

test('a zero-exit command stays successful when it writes stderr', () => {
  const entry = buildTimelineToolEntry(baseRun({
    callItem: callItem({ args: { content: 'fixture-command --warn' } }),
    resultItem: callItem({
      data: { status: 'exited', exit_code: 0, stdout: 'ready\n', stderr: 'warning\n', error: null }
    }, { eventType: 'tool_result', status: 'completed' })
  }), t);

  assert.equal(entry.status, 'completed');
  assert.equal(entry.commandSettled, true);
  assert.equal(entry.exitCode, 0);
  assert.equal(entry.errorText, '');
  assert.match(entry.detailText, /warning/);
});

test('a completed tool invocation cannot hide a non-zero command exit', () => {
  const entry = buildTimelineToolEntry(baseRun({
    callItem: callItem({ args: { content: 'fixture-command --fail' } }),
    resultItem: callItem({
      data: { status: 'exited', exit_code: 3, stdout: 'expected failure\n', error: null }
    }, { eventType: 'tool_result', status: 'completed' })
  }), t);

  assert.equal(entry.status, 'failed');
  assert.equal(entry.commandSettled, true);
  assert.equal(entry.exitCode, 3);
});

test('failed command keeps one error surface: duplicated stderr is dropped from the output body', () => {
  const run = baseRun({
    callItem: callItem({ args: { content: 'python draw.py' } }),
    resultItem: callItem({
      data: { exit_code: 1, stderr: TRACEBACK }
    })
  });
  const entry: TimelineToolEntry = buildTimelineToolEntry(run, t);

  assert.equal(entry.status, 'failed');
  // 摘要显示调用参数（命令），不再塞错误堆栈。
  assert.equal(entry.summary, 'python draw.py');
  assert.equal(entry.summaryMono, true);
  // stderr 同时是错误摘要与输出正文：输出块去重丢弃。
  assert.ok(entry.errorText.includes("ValueError: 'codes' must be a 1D list or array"));
  assert.equal(entry.detailText, '');
  assert.equal(entry.exitCode, 1);
  assert.equal(entry.expandable, true);
});

test('failed command keeps distinct stdout output alongside the error block', () => {
  const run = baseRun({
    callItem: callItem({ args: { content: 'python build.py' } }),
    resultItem: callItem({
      data: {
        exit_code: 1,
        stdout: 'partial build output',
        error: 'TOOL_EXEC_NON_ZERO_EXIT',
        stderr: 'real traceback body'
      }
    })
  });
  const entry = buildTimelineToolEntry(run, t);

  assert.equal(entry.status, 'failed');
  assert.equal(entry.errorText, 'TOOL_EXEC_NON_ZERO_EXIT');
  // stdout 与错误摘要内容不同：输出块保留。
  assert.equal(entry.detailText, 'partial build output');
  assert.equal(entry.exitCode, 1);
});

test('error head that is a truncated copy of the output does not render twice', () => {
  const longStderr = `${TRACEBACK}\n${'x'.repeat(600)}`;
  const run = baseRun({
    callItem: callItem({ args: { content: 'python draw.py' } }),
    resultItem: callItem({
      data: {
        exit_code: 1,
        error_detail_head: longStderr.slice(0, 500),
        stderr: longStderr
      }
    })
  });
  const entry = buildTimelineToolEntry(run, t);

  assert.equal(entry.status, 'failed');
  assert.ok(entry.errorText.length > 160);
  // 错误摘要是输出的前缀拷贝（接近全文），输出块丢弃。
  assert.equal(entry.detailText, '');
});

test('tool results never leak into the collapsed summary', () => {
  const leaked = buildTimelineToolEntry(baseRun({
    toolName: 'execute_command',
    callItem: null,
    resultItem: callItem({
      data: { output: 'RESULT CONTENT SHOULD NOT APPEAR' }
    })
  }), t);
  assert.equal(leaked.summary, '');

  const query = buildTimelineToolEntry(baseRun({
    toolName: 'search_content',
    toolDisplayName: '搜索内容',
    toolRuntimeName: 'search_content',
    callItem: callItem({ args: { query: 'timeline dedup' } }),
    resultItem: callItem({
      data: { query: 'RESULT QUERY LEAK', matches: [] }
    })
  }), t);
  assert.equal(query.summary, 'timeline dedup');
});

test('question panels retain questions, options and recommendation through nested result envelopes', () => {
  for (const toolName of ['问询面板', 'question_panel', 'ask_panel']) {
    const run = baseRun({
      toolName,
      resultItem: callItem({ result: { ok: true, data: { action: 'question_panel', state: 'awaiting_input',
        summary: 'Fixture panel summary', data: { questions: [
          { question: 'Choose a fixture option?', multiple: true, options: [
            { label: 'Option A', description: 'Fixture description', recommended: true }, 'Option B'
          ] }
        ] } } } })
    });
    const view = buildTimelineStructuredView(run, t);
    assert.equal(view?.variant, 'question');
    assert.equal(view?.groups[0].title, 'Choose a fixture option?');
    assert.equal(view?.groups[0].rows[0].title, 'chat.toolWorkflow.detail.multipleChoice');
    assert.equal(view?.groups[0].rows[1].body, 'Fixture description');
    assert.equal(view?.groups[0].rows[1].meta, 'chat.inquiry.recommended');
    assert.equal(view?.groups[0].rows[2].title, 'Option B');
    assert.ok(buildTimelineToolEntry(run, t).detailText.includes('Choose a fixture option?'));
  }
});

test('legacy and pending question panels recover the call payload without requiring a result', () => {
  const run = baseRun({ toolName: '问询面板', callItem: callItem({
    args: { question: 'Fixture question?', options: ['Option A', 'Option B'] }
  }, { status: 'running' }) });
  const view = buildTimelineStructuredView(run, t);
  assert.equal(view?.groups[0].title, 'Fixture question?');
  assert.equal(view?.groups[0].rows[1].title, 'Option A');
  assert.equal(buildTimelineToolEntry(run, t).expandable, true);
});

test('read image preserves source metadata beside the processed media result', () => {
  const data = { path: 'fixtures/sample.png', resolved_path: 'hidden-source', media_kind: 'image', size_bytes: 128,
    result: { kind: 'image', name: 'sample.png', frame_count: 1, warnings: ['Fixture warning'],
      attachments: [{ name: 'sample.png', content_type: 'image/png', public_path: 'hidden-resource' }] } };
  // A media result is useful payload, not another envelope to unwrap.
  assert.equal(extractToolResultDataObject({ data })?.path, 'fixtures/sample.png');
  for (const toolName of ['读图工具', 'read_image', 'view_image']) {
    const run = baseRun({ toolName, resultItem: callItem({ result: { data: { action: 'read_image', data } } }) });
    const view = buildTimelineStructuredView(run, t);
    assert.equal(view?.variant, 'media');
    assert.equal(view?.groups[0].rows[0].title, 'fixtures/sample.png');
    assert.match(view!.groups[0].rows[0].body!, /128/);
    assert.match(view!.groups[0].rows[0].body!, /Fixture warning/);
    assert.doesNotMatch(JSON.stringify(view), /hidden-source|hidden-resource|attachments/);
    assert.doesNotMatch(buildTimelineToolEntry(run, t).detailText, /hidden-source|hidden-resource/);
  }
});

test('durable terminal panels recover stored arguments and raw tool results', () => {
  const [run] = buildWorkflowToolRuns([{ id: 'fixture-panel', toolName: '问询面板', eventType: 'tool_result',
    status: 'completed', detail: '{}', toolCallRawDetail: JSON.stringify({
      arguments: JSON.stringify({ question: 'Stored fixture question?', options: ['Option A'] })
    }) }]);
  assert.equal(buildTimelineStructuredView(run, t)?.groups[0].title, 'Stored fixture question?');
  const rawRun = baseRun({ toolName: 'read_file', resultItem: callItem({}, {
    toolResultRawDetail: JSON.stringify({ data: { data: { content: 'Stored fixture content' } } })
  }) });
  assert.equal(buildTimelineToolEntry(rawRun, t).detailText, 'Stored fixture content');
  assert.match(JSON.stringify(buildTimelineStructuredView(rawRun, t)), /Stored fixture content/);
});

test('generic tool text, content blocks and structured payloads stay readable without internal handles', () => {
  for (const data of [
    { data: { text: 'Fixture nested content' } },
    { content: [{ type: 'text', text: 'Fixture block content' }] },
    { structuredContent: { value: 'Fixture structured content', query_handle: 'hidden-handle' } },
    { count: 2, query_handle: 'hidden-handle', resolved_path: 'hidden-source' }
  ]) {
    const entry = buildTimelineToolEntry(baseRun({ toolName: 'fixture_tool',
      resultItem: callItem({ result: { data } }) }), t);
    assert.ok(entry.detailText);
    assert.doesNotMatch(entry.detailText, /hidden-handle|hidden-source/);
    assert.equal(entry.summary, '');
  }
});

test('panel and plan projections cap item counts and text length', () => {
  const question = { question: 'q'.repeat(2000), options: Array(30).fill('o'.repeat(2000)) };
  const view = buildTimelineStructuredView(baseRun({ toolName: 'question_panel',
    resultItem: callItem({ data: { questions: Array(30).fill(question) } }) }), t)!;
  assert.equal(view.groups.length, 4);
  assert.equal(view.groups[0].rows.length, 5);
  assert.equal(view.groups[0].title!.length, 801);
  const plan = buildTimelineStructuredView(baseRun({ toolName: '计划面板',
    callItem: callItem({ args: { plan: Array(30).fill({ step: 'Fixture step', status: 'in_progress' }) } }),
    resultItem: callItem({ data: { status: 'ok' } }) }), t)!;
  assert.equal(plan.variant, 'plan');
  assert.equal(plan.groups[0].rows.length, 12);
  assert.equal(plan.groups[0].rows[0].meta, 'chat.toolWorkflow.statusRunning');
});

test('path tools do not render the same file name twice beside the target chip', () => {
  // 文本编辑：调用参数 file_path 同时进徽章与摘要，摘要必须让位。
  const edit = buildTimelineToolEntry(baseRun({
    toolName: 'text_edit',
    toolDisplayName: '文本编辑',
    toolRuntimeName: 'text_edit',
    callItem: callItem({ args: { file_path: 'temp/draw_duck.py', old_string: 'a', new_string: 'b' } })
  }), t);
  assert.equal(edit.targets.length, 1);
  assert.equal(edit.targets[0].path, 'temp/draw_duck.py');
  assert.equal(edit.summary, '');

  // 读图工具：摘要取 basename，与徽章同一份文件名，同样去重。
  const readImage = buildTimelineToolEntry(baseRun({
    toolName: 'read_image',
    toolDisplayName: '读图工具',
    toolRuntimeName: 'read_image',
    callItem: callItem({ args: { path: 'temp/鸭子.png' } }),
    resultItem: callItem({ result: { data: { path: 'temp/鸭子.png', media_kind: 'image' } } })
  }), t);
  assert.equal(readImage.targets[0]?.path, 'temp/鸭子.png');
  assert.equal(readImage.summary, '');

  // 深层路径：徽章只印文件名，摘要的折叠写法 `.../src/lib.rs` 仍判定为重复。
  const deep = buildTimelineToolEntry(baseRun({
    toolName: 'write_file',
    toolDisplayName: '写入文件',
    toolRuntimeName: 'write_file',
    callItem: callItem({ args: { path: 'crates/engine/src/lib.rs', content: '# hi\n' } })
  }), t);
  assert.equal(deep.targets[0]?.label, 'lib.rs');
  assert.equal(deep.targets[0]?.path, 'crates/engine/src/lib.rs');
  assert.equal(deep.summary, '');

  // 长文件名：徽章文字裁到 166px 宽度并补省略号，而不是交给 CSS 吞掉尾部。
  const longName = 'desktop_timeline_target_label_fixture_test.rs';
  const long = buildTimelineToolEntry(baseRun({
    toolName: 'write_file',
    toolDisplayName: '写入文件',
    toolRuntimeName: 'write_file',
    callItem: callItem({ path: `crates/engine/src/${longName}`, content: '# hi\n' })
  }), t);
  const longLabel = long.targets[0]?.label || '';
  assert.ok(longLabel.endsWith('…'), longLabel);
  assert.ok(longLabel.length > 20, longLabel);
  assert.ok(longName.startsWith(longLabel.slice(0, -1)), longLabel);
  assert.equal(long.targets[0]?.path, `crates/engine/src/${longName}`);

  // 摘要与徽章内容不同（命令/query）时保持原样。
  const command = buildTimelineToolEntry(baseRun({
    toolName: 'execute_command',
    toolDisplayName: '执行命令',
    toolRuntimeName: 'execute_command',
    callItem: callItem({ args: { content: 'python draw.py' } })
  }), t);
  assert.equal(command.summary, 'python draw.py');
});

test('edit and write entries carry inline +/- line stats beside the target chip', () => {
  // replace：+2 -1（与 diff 卡片头部同一口径）。
  const replace = buildTimelineToolEntry(baseRun({
    toolName: 'text_edit',
    toolDisplayName: '文本编辑',
    toolRuntimeName: 'text_edit',
    callItem: callItem({
      args: { file_path: 'src/a.rs', old_string: 'const A = 1;', new_string: 'const A = 2;\nconst B = 3;' }
    })
  }), t);
  assert.deepEqual(replace.diffStats, { added: 2, deleted: 1 });

  // create：旧文本不存在，只有新增行。
  const create = buildTimelineToolEntry(baseRun({
    toolName: 'text_edit',
    toolDisplayName: '文本编辑',
    toolRuntimeName: 'text_edit',
    callItem: callItem({
      args: { file_path: 'src/b.rs', command: 'create', file_text: 'line one\nline two\n' }
    })
  }), t);
  assert.deepEqual(create.diffStats, { added: 2, deleted: 0 });

  // 无参数变化的 replace 与非编辑工具没有统计。
  const noop = buildTimelineToolEntry(baseRun({
    toolName: 'text_edit',
    toolDisplayName: '文本编辑',
    toolRuntimeName: 'text_edit',
    callItem: callItem({ args: { file_path: 'src/a.rs', old_string: 'a', new_string: 'a' } })
  }), t);
  assert.equal(noop.diffStats, null);
  const command = buildTimelineToolEntry(baseRun({
    callItem: callItem({ args: { content: 'python draw.py' } })
  }), t);
  assert.equal(command.diffStats, null);

  // apply_patch：按补丁 +/- 行计数。
  const patch = buildTimelineToolEntry(baseRun({
    toolName: 'apply_patch',
    toolDisplayName: '应用补丁',
    toolRuntimeName: 'apply_patch',
    callItem: callItem({
      args: { patch: '*** Begin Patch\n*** Update File: src/a.rs\n@@\n-old line\n+new line\n+another\n*** End Patch' }
    })
  }), t);
  assert.deepEqual(patch.diffStats, { added: 2, deleted: 1 });
});

test('edit entries keep the +/- stats when only the result carries the numbers', () => {
  // 流式参数预览被截断时调用侧解析不出 old/new：结果侧 files[] 才是权威口径，
  // 否则折叠行会只剩文件名，看不出改了多大。
  const truncated = buildTimelineToolEntry(baseRun({
    toolName: '文本编辑',
    toolDisplayName: '文本编辑',
    toolRuntimeName: '文本编辑',
    callItem: callItem('{"args":{"file_path":"src/a.rs","old_string":"const A = 1;","new_str'),
    resultItem: callItem({
      result: { data: { files: [{ path: 'src/a.rs', action: 'update', added_lines: 7, deleted_lines: 3 }] } }
    })
  }), t);
  assert.deepEqual(truncated.diffStats, { added: 7, deleted: 3 });

  // 没有 old/new 字段的 `input` 补丁语法按 +/- 行计数。
  const patchInput = buildTimelineToolEntry(baseRun({
    toolName: '文本编辑',
    toolDisplayName: '文本编辑',
    toolRuntimeName: '文本编辑',
    callItem: callItem({
      args: {
        file_path: 'src/a.rs',
        input: '*** Begin Patch\n*** Update File: src/a.rs\n@@\n-old\n+new\n+extra\n*** End Patch'
      }
    })
  }), t);
  assert.deepEqual(patchInput.diffStats, { added: 2, deleted: 1 });
});

test('read entries state the returned line count beside the target chip', () => {
  // 整文件读取：只显示实际行数；摘要与徽章重复，已经让位。
  const full = buildTimelineToolEntry(baseRun({
    toolName: '读取文件',
    toolDisplayName: '读取文件',
    toolRuntimeName: '读取文件',
    callItem: callItem({ args: { path: 'src/a.rs' } }),
    resultItem: callItem({ data: { content: '>>> src/a.rs\nline', read_lines: 142, total_lines: 142 } })
  }), t);
  assert.deepEqual(full.readLines, { read: 142, total: 142 });
  assert.equal(full.summary, '');

  // 窗口读取：带上文件总行数，读者知道只读了一部分。
  const windowed = buildTimelineToolEntry(baseRun({
    toolName: 'read_file',
    toolDisplayName: '读取文件',
    toolRuntimeName: 'read_file',
    callItem: callItem({ args: { path: 'src/b.rs' } }),
    resultItem: callItem({ data: { content: '>>> src/b.rs\nline', read_lines: 120, total_lines: 676 } })
  }), t);
  assert.deepEqual(windowed.readLines, { read: 120, total: 676 });

  // 旧记录只保留逐文件摘要时按文件汇总。
  const legacy = buildTimelineToolEntry(baseRun({
    toolName: 'read_file',
    toolDisplayName: '读取文件',
    toolRuntimeName: 'read_file',
    callItem: callItem({ args: { path: 'src/c.rs' } }),
    resultItem: callItem({
      data: {
        content: 'line',
        files: [{ read_lines: 3, total_lines: 8 }, { read_lines: 2, total_lines: 4 }]
      }
    })
  }), t);
  assert.deepEqual(legacy.readLines, { read: 5, total: 12 });

  // 失败/取消的读取没有返回行数；其他工具不显示该指标。
  const failed = buildTimelineToolEntry(baseRun({
    toolName: '读取文件',
    toolDisplayName: '读取文件',
    toolRuntimeName: '读取文件',
    callItem: callItem({ args: { path: 'src/a.rs' } }),
    resultItem: callItem({ error: 'file not found' }, { status: 'failed' })
  }), t);
  assert.equal(failed.status, 'failed');
  assert.equal(failed.readLines, null);
  const command = buildTimelineToolEntry(baseRun({
    callItem: callItem({ args: { content: 'cat src/a.rs' } }),
    resultItem: callItem({ data: { read_lines: 12, total_lines: 12 } })
  }), t);
  assert.equal(command.readLines, null);
});

test('failed edit entries drop the inline +/- stats', () => {
  // 失败的编辑没有改出这组行数，条目行不再显示统计。
  const failed = buildTimelineToolEntry(baseRun({
    toolName: 'text_edit',
    toolDisplayName: '文本编辑',
    toolRuntimeName: 'text_edit',
    callItem: callItem({ args: { file_path: 'src/a.rs', old_string: 'a', new_string: 'b' } }),
    resultItem: callItem({ data: { error: 'string to replace not found' } })
  }), t);
  assert.equal(failed.status, 'failed');
  assert.equal(failed.diffStats, null);

  const cancelled = buildTimelineToolEntry(baseRun({
    toolName: 'text_edit',
    toolDisplayName: '文本编辑',
    toolRuntimeName: 'text_edit',
    callItem: callItem({ args: { file_path: 'src/a.rs', old_string: 'a', new_string: 'b' } }),
    resultItem: callItem({ data: {} }, { status: 'cancelled' })
  }), t);
  assert.equal(cancelled.status, 'cancelled');
  assert.equal(cancelled.diffStats, null);
});

test('text_edit replace folds into a red/green diff card with +/- stats', () => {
  const run = baseRun({
    toolName: 'text_edit',
    toolDisplayName: '文本编辑',
    toolRuntimeName: 'text_edit',
    callItem: callItem({
      args: {
        file_path: 'src/a.rs',
        old_string: 'const A = 1;',
        new_string: 'const A = 2;\nconst B = 3;'
      }
    })
  });
  const view = buildTimelineEditPatchView(run, t);
  assert.ok(view, 'replace edit should build a patch view');
  assert.equal(view.files.length, 1);

  const file = view.files[0];
  assert.equal(file.title, 'src/a.rs');
  assert.equal(file.meta, 'chat.timeline.patch.actionUpdate');
  const kinds = file.lines.map((line) => line.kind);
  assert.deepEqual(kinds, ['delete', 'add', 'add']);
  assert.equal(file.lines[0].text, 'const A = 1;');
  assert.equal(file.lines[1].text, 'const A = 2;');
  assert.equal(file.lines[2].text, 'const B = 3;');
  assert.equal(view.metrics[1].value, '2');
  assert.equal(view.metrics[2].value, '1');

  // 与 apply_patch 走同一个入口。
  assert.deepEqual(buildTimelinePatchView(run, t), view);
});

test('str_replace_editor create/insert map to add-only diffs with insert line numbers', () => {
  const create = buildTimelineEditPatchView(baseRun({
    toolName: 'str_replace_editor',
    toolRuntimeName: 'str_replace_editor',
    callItem: callItem({
      args: { command: 'create', path: 'docs/new.md', file_text: '# title\nbody' }
    })
  }), t);
  assert.ok(create);
  assert.equal(create.files[0].meta, 'chat.timeline.patch.actionAdd');
  assert.deepEqual(create.files[0].lines.map((line) => line.kind), ['add', 'add']);

  const insert = buildTimelineEditPatchView(baseRun({
    toolName: '文本编辑',
    toolRuntimeName: 'text_edit',
    callItem: callItem({
      args: { command: 'insert', path: 'docs/new.md', new_str: 'inserted', insert_line: 5 }
    })
  }), t);
  assert.ok(insert);
  assert.equal(insert.files[0].meta, `chat.timeline.patch.actionInsert · ${t('chat.timeline.patch.insertAfterLine', { line: 5 })}`);
  const inserted = insert.files[0].lines[0];
  assert.equal(inserted.kind, 'add');
  assert.equal(inserted.newLine, 6);
});

test('write_file content folds into an add-only diff and view command stays plain output', () => {
  const write = buildTimelineEditPatchView(baseRun({
    toolName: 'write_file',
    toolDisplayName: '写入文件',
    toolRuntimeName: 'write_file',
    callItem: callItem({ args: { path: 'docs/x.md', content: '# hi\n' } })
  }), t);
  assert.ok(write);
  assert.equal(write.files[0].meta, 'chat.timeline.patch.actionWrite');
  assert.deepEqual(write.files[0].lines.map((line) => [line.kind, line.text]), [['add', '# hi']]);

  const view = buildTimelineEditPatchView(baseRun({
    toolName: 'str_replace_editor',
    toolRuntimeName: 'str_replace_editor',
    callItem: callItem({ args: { command: 'view', path: 'docs/x.md' } })
  }), t);
  assert.equal(view, null);

  const unrelated = buildTimelineEditPatchView(baseRun({
    toolName: 'web_search',
    toolRuntimeName: 'web_search',
    callItem: callItem({ args: { query: 'x' } })
  }), t);
  assert.equal(unrelated, null);
});

test('replace_all and identical no-op edits are handled explicitly', () => {
  const replaceAll = buildTimelineEditPatchView(baseRun({
    toolName: 'text_edit',
    toolRuntimeName: 'text_edit',
    callItem: callItem({
      args: { file_path: 'a.txt', old_string: 'x', new_string: 'y', replace_all: true }
    })
  }), t);
  assert.ok(replaceAll);
  assert.equal(replaceAll.files[0].meta, `chat.timeline.patch.actionUpdate · chat.timeline.patch.replaceAll`);

  const noop = buildTimelineEditPatchView(baseRun({
    toolName: 'text_edit',
    toolRuntimeName: 'text_edit',
    callItem: callItem({
      args: { file_path: 'a.txt', old_string: 'same', new_string: 'same' }
    })
  }), t);
  assert.equal(noop, null);
});

test('edit tool detection covers runtime and display name aliases', () => {
  assert.equal(isTimelineEditToolRun(baseRun({ toolName: 'text_edit' })), true);
  assert.equal(isTimelineEditToolRun(baseRun({ toolName: 'unknown', toolDisplayName: '文本编辑' })), true);
  assert.equal(isTimelineEditToolRun(baseRun({ toolName: 'unknown', toolDisplayName: '写入文件' })), true);
  assert.equal(isTimelineEditToolRun(baseRun({ toolName: 'execute_command' })), false);
});

test('memory entries name the concrete operation in summary and detail', () => {
  const run = baseRun({
    toolName: 'memory_manager',
    toolDisplayName: '记忆管理',
    toolRuntimeName: 'memory_manager',
    callItem: callItem({ args: { action: 'add', title: '回复语言', content: '默认用中文回复。' } }),
    resultItem: callItem({
      ok: true,
      data: {
        action: 'add', memory_id: 'preftone', saved: true, title: '回复语言',
        detail: '已保存记忆「回复语言」'
      }
    })
  });
  const entry = buildTimelineToolEntry(run, t);
  assert.equal(entry.summary, '保存「回复语言」');
  assert.equal(entry.detailText, '已保存记忆「回复语言」');

  const search = baseRun({
    toolName: '记忆管理',
    toolDisplayName: '记忆管理',
    toolRuntimeName: 'memory_manager',
    callItem: callItem({ args: { action: 'search', query: '语言偏好' } }),
    resultItem: callItem({
      ok: true,
      data: {
        action: 'search', query: '语言偏好', count: 2, detail: '已搜索记忆「语言偏好」，命中 2 条',
        items: [
          { memory_id: 'preftone', title: '回复语言', snippet: '默认用中文回复' },
          { memory_id: 'preffmt', title: '排版偏好', snippet: '列表用短横线' }
        ]
      }
    })
  });
  const searchEntry = buildTimelineToolEntry(search, t);
  assert.equal(searchEntry.summary, '搜索「语言偏好」');
  assert.ok(searchEntry.detailText.includes('已搜索记忆「语言偏好」，命中 2 条'));
  assert.ok(searchEntry.detailText.includes('回复语言 · 默认用中文回复'));

  const view = buildTimelineStructuredView(search, t);
  assert.equal(view?.variant, 'list');
  assert.equal(view?.groups[0].rows[0].title, '已搜索记忆「语言偏好」，命中 2 条');
  assert.equal(view?.groups[1].rows[0].title, '回复语言 · 默认用中文回复');

  const legacy = baseRun({
    toolName: '记忆管理',
    toolDisplayName: '记忆管理',
    toolRuntimeName: 'memory_manager',
    callItem: callItem({ args: { action: 'add', content: '旧数据没有 detail 字段。' } }),
    resultItem: callItem({ ok: true, data: { memory_id: 'preftone', saved: true } })
  });
  const legacyEntry = buildTimelineToolEntry(legacy, t);
  assert.equal(legacyEntry.summary, '保存记忆');
  assert.equal(legacyEntry.detailText, '旧数据没有 detail 字段。');
});

test('collapsed tool entry exposes context occupancy and duration metrics', () => {
  // 实时投影把运行指标提炼到字段上；线程视图的持久条目则保留在 detail 原文里。
  const live = buildTimelineToolEntry(baseRun({
    toolName: 'read_file',
    callItem: callItem(
      { args: { path: 'src/main.rs' } },
      { runtimeMetrics: true, request_context_tokens: 1800, duration_ms: 1250 }
    )
  }), t);
  assert.deepEqual(live.metrics, { tokens: 1800, durationMs: 1250 });

  const durable = buildTimelineToolEntry(baseRun({
    toolName: 'read_file',
    callItem: callItem({ args: { path: 'src/main.rs' } }),
    resultItem: callItem({
      data: { content: 'Fixture output' },
      meta: { duration_ms: 1250 },
      request_context_tokens: 1800
    })
  }), t);
  assert.deepEqual(durable.metrics, { tokens: 1800, durationMs: 1250 });
});

test('metric labels stay numeric: no token unit on the folded row', () => {
  assert.equal(formatTokenLabel(1800), '1.8k');
  assert.equal(formatTokenLabel(14200), '14.2k');
  assert.equal(formatTokenLabel(null), '');
  assert.equal(formatDurationLabel(1250), '1.3s');
});
