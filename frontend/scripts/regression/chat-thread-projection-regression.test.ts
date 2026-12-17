import test from 'node:test';
import assert from 'node:assert/strict';

import type {
  ChatThreadFrame,
  ChatThreadState,
  ThreadChangeFrame,
  ThreadItemTailFrame
} from '../../src/realtime/chat/chatThreadTypes';
import { emptyChatThreadState } from '../../src/realtime/chat/chatThreadTypes';
import { applyChatThreadFrame, applyChatThreadSnapshot, bindStreamStarted } from '../../src/realtime/chat/chatThreadState';
import { buildChatThreadRenderableMessages } from '../../src/realtime/chat/chatThreadProjection';
import { materializeChatRuntimeMessage } from '../../src/realtime/chat/chatRuntimeRenderAdapter';
import { summarizePlanProgress } from '../../src/components/chat/composerActivity';

type TestFrame = ChatThreadFrame;

test('durable question metadata reaches composer and terminal turns close it without losing content', () => {
  const state = emptyChatThreadState('fixture-question-session');
  const turn = {turn_id:'fixture-question-turn',user_round:1,status:'waiting_input',content:'Fixture input'};
  const item = textItemData(turn.turn_id,1,{status:'completed',content:'Fixture waiting',meta:{type:'question_panel',panel:{
    status:'pending',keep_open:true,questions:[{question:'Fixture choice?',multiple:false,options:[{label:'Fixture option',description:'',recommended:true}]}]}}});
  const read = () => materializeChatRuntimeMessage(buildChatThreadRenderableMessages(state).find(row=>row.role==='assistant'))!;
  applyFrames(state,[turnUpsert(1,turn),itemUpsert(2,item)]);
  assert.equal(read().questionPanel.status,'pending');
  assert.equal(read().questionPanel.keepOpen,true);
  applyChatThreadSnapshot(state,{cursor:2,turns:[turn],items:[item],blocks:[]});
  assert.equal(read().questionPanel.questions[0].options[0].recommended,true);
  applyFrames(state,[turnStatus(3,turn.turn_id,'cancelled')]);
  assert.equal(read().questionPanel.status,'dismissed');
  assert.equal(read().content,'Fixture waiting');
});

test('durable plan alone reaches the composer and revisions survive replay and snapshot recovery', () => {
  const state = emptyChatThreadState('fixture-plan-session');
  const turn = { turn_id: 'fixture-plan-turn', user_round: 1, status: 'running', content: 'Fixture input' };
  const plan = { item_id: `${turn.turn_id}:plan`, turn_id: turn.turn_id, kind: 'plan',
    event_type: 'plan_update', status: 'completed', visibility: 'user', revision: 1, created_seq: 2,
    explanation: 'Fixture plan', plan: [{ step: 'First step', status: 'in_progress' }, { step: 'Second step', status: 'pending' }] };
  const read = () => materializeChatRuntimeMessage(buildChatThreadRenderableMessages(state).find(row => row.role === 'assistant'))!;
  applyFrames(state, [turnUpsert(1, turn), itemUpsert(2, plan)]);
  assert.deepEqual(summarizePlanProgress(read().plan), { total: 2, done: 0 });
  assert.equal(read().plan.explanation, plan.explanation);
  assert.equal(read().content, ''); // no assistant text required to show the plan
  const updated = { ...plan, revision: 2, plan: [
    { step: 'First step', status: 'completed' }, { step: 'Second step', status: 'in_progress' }
  ] };
  applyFrames(state, [itemUpsert(3, updated)]);
  assert.deepEqual(summarizePlanProgress(read().plan), { total: 2, done: 1 });
  assert.equal(read().plan.revision, 2);
  const expected = read().plan;
  applyFrames(state, [itemUpsert(3, updated)]);
  assert.deepEqual(read().plan, expected);
  applyChatThreadSnapshot(state, { cursor: 3, turns: [turn], items: [updated] });
  assert.deepEqual(read().plan, expected);
  applyFrames(state, [itemUpsert(4, textItemData(turn.turn_id, 2, { content: 'Fixture result' })), turnStatus(5, turn.turn_id, 'completed')]);
  assert.deepEqual(read().plan, expected); // answer replacement and completion retain progress
});

test('durable subagents retain run identity, progress and independent lifecycle across replay and reload', () => {
  const state = emptyChatThreadState('fixture-session');
  const turn = { turn_id: 'fixture-parent', user_round: 1, status: 'completed', content: 'Fixture task' };
  const other = { turn_id: 'fixture-other', user_round: 2, status: 'running', content: 'Another task' };
  const child = (run: string, revision: number, latest: string, overrides: Record<string, unknown> = {}) => ({
    item_id: `${turn.turn_id}:subagent-${run}:rev${revision}`, turn_id: turn.turn_id, kind: 'subagent_run',
    status: 'completed', visibility: 'user', revision,
    runtime: { run_id: run, session_id: `session-${run}`, status: 'running', terminal: false,
      can_terminate: true, latest_message: latest, ...overrides,
      metrics: { tool_calls: revision, account_credits_consumed: 0, context_tokens: 2048, model_request_count: 3 } }
  });
  const first = child('run-a', 1, 'First update');
  const second = child('run-b', 1, 'Parallel update');
  const updated = child('run-a', 2, 'Latest update');
  const frames = [turnUpsert(1, turn), turnUpsert(2, other), itemUpsert(3, first),
    itemUpsert(4, second), itemUpsert(5, updated)];
  applyFrames(state, frames);
  applyFrames(state, frames);
  const read = () => buildChatThreadRenderableMessages(state).filter(row => row.role === 'assistant');
  assert.equal(read()[0].subagents?.length, 2);
  assert.equal(read()[1].subagents?.length, 0);
  assert.equal(read()[0].subagents?.[0].key, 'run-a');
  assert.equal(read()[0].subagents?.[0].latest_message, 'Latest update');
  const materialized = materializeChatRuntimeMessage(read()[0])!;
  assert.equal(materialized.subagents[0].status, 'running');
  assert.equal(materialized.subagents[0].canTerminate, true);
  assert.equal(materialized.subagents[0].metrics.account_credits_consumed, 0);
  const expected = read()[0].subagents;
  applyChatThreadSnapshot(state, { cursor: 5, turns: [turn, other], items: [first, second, updated] });
  assert.deepEqual(read()[0].subagents, expected);
  const settled = child('run-a', 3, 'Finished output', { status: 'success', terminal: true, can_terminate: false });
  applyFrames(state, [itemUpsert(6, settled)]);
  const finished = read()[0].subagents?.find((item) => item.key === 'run-a');
  assert.equal(finished?.status, 'success');
  assert.equal(finished?.terminal, true);
  assert.equal(finished?.latest_message, 'Finished output');
});

test('goal continuations share the root bubble live, after replay and after snapshot reload', () => {
  const state = emptyChatThreadState('fixture-goal-session');
  const root = { turn_id: 'fixture-root', root_turn_id: 'fixture-root', user_round: 5,
    status: 'completed', content: '/goal Fixture objective' };
  const child = { turn_id: 'fixture-child', root_turn_id: root.turn_id, user_round: 5, status: 'running' };
  const user = { item_id: `${root.turn_id}:user`, turn_id: root.turn_id, kind: 'user_message',
    status: 'completed', visibility: 'user', content: root.content, user_round: 5, revision: 1 };
  const text = textItemData(child.turn_id, 4, { root_turn_id: root.turn_id, content: 'Fixture first result' });
  const tool = toolItemData(child.turn_id, 'fixture-call', { root_turn_id: root.turn_id, status: 'completed' });
  const frames = [turnUpsert(1, root), itemUpsert(2, user), turnUpsert(3, child),
    itemUpsert(4, text), itemUpsert(5, tool)];
  const read = () => buildChatThreadRenderableMessages(state);
  applyFrames(state, frames);
  assert.deepEqual(read().map(row => [row.role, row.userTurnId]), [['user', root.turn_id], ['assistant', root.turn_id]]);
  assert.equal(read()[1].status, 'streaming');
  const stableId = read()[1].id;
  applyFrames(state, [turnStatus(6, child.turn_id, 'completed')]);
  const next = { turn_id: 'fixture-next', root_turn_id: root.turn_id, user_round: 5, status: 'running' };
  const nextText = textItemData(next.turn_id, 1, { root_turn_id: root.turn_id, content: 'Fixture final result' });
  applyFrames(state, [turnUpsert(7, next), itemUpsert(8, nextText), turnStatus(9, next.turn_id, 'completed')]);
  applyFrames(state, frames); // duplicate transport replay cannot add a bubble
  assert.equal(read().length, 2);
  assert.equal(read()[1].id, stableId);
  assert.equal(read()[1].content, 'Fixture final result'); // model round resets per execution
  assert.equal(read()[1].workflowItems?.length, 1);
  assert.equal(read()[1].status, 'final');
  const before = read().map(row => [row.id, row.content, row.status]);
  applyChatThreadSnapshot(state, { cursor: 9,
    turns: [root, { ...child, status: 'completed' }, { ...next, status: 'completed' }],
    items: [user, text, tool, nextText] }, 0);
  assert.deepEqual(read().map(row => [row.id, row.content, row.status]), before);
});

test('tool commentary stays out of the final body through streaming and snapshot recovery', () => {
  const state = emptyChatThreadState('reply-session');
  const turn = { turn_id: 'turn-1', user_round: 1, status: 'running', content: 'Fixture request' };
  const commentary = textItemData('turn-1', 1, { content: 'Preparing a fixture.',
    tool_calls: [{ id: 'call-1', type: 'function', function: { name: 'ptc', arguments: '{}' } }] });
  applyFrames(state, [turnUpsert(1, turn), itemUpsert(2, commentary)]);
  const reply = () => buildChatThreadRenderableMessages(state).find(message => message.role === 'assistant')!;
  assert.equal(reply().content, '');
  const final = textItemData('turn-1', 2, { status: 'running', content: '' });
  applyFrames(state, [itemUpsert(3, final), tailFrame('turn-1:text-2', 'content', 0, 'Final fixture answer.')]);
  assert.equal(reply().content, 'Final fixture answer.');
  // A late tail from a prior round cannot contaminate the active reply.
  applyFrames(state, [tailFrame('turn-1:text-1', 'content', -1, ' More preparation.')]);
  assert.equal(reply().content, 'Final fixture answer.');
  applyChatThreadSnapshot(state, { cursor: 4, turns: [{ ...turn, status: 'completed' }],
    items: [commentary, { ...final, status: 'completed', content: 'Final fixture answer.' }] });
  assert.equal(reply().content, 'Final fixture answer.');
  assert.equal(state.items.get('turn-1:text-1')?.content, 'Preparing a fixture.');
  // An empty final round must not resurrect earlier execution commentary.
  applyChatThreadSnapshot(state, { cursor: 5, turns: [{ ...turn, status: 'completed' }],
    items: [commentary, { ...final, status: 'completed' }] });
  assert.equal(reply().content, '');
});

test('durable tool result inherits its function identity from the assistant tool call', () => {
  const state = emptyChatThreadState('tool-name-recovery');
  const turn = { turn_id: 'turn-tool-name', user_round: 1, status: 'running', content: 'Fixture request' };
  const commentary = textItemData(turn.turn_id, 1, {
    tool_calls: [{ id: 'call-name-1', type: 'function', function: { name: 'read_file', arguments: '{}' } }]
  });
  const result = toolItemData(turn.turn_id, 'call-name-1', {
    status: 'completed', detail: 'done'
  });
  applyFrames(state, [turnUpsert(1, turn), itemUpsert(2, commentary), itemUpsert(3, result)]);
  const workflow = buildChatThreadRenderableMessages(state)
    .find((message) => message.role === 'assistant')?.workflowItems || [];
  assert.equal(workflow[0]?.toolName, 'read_file');
  assert.equal(workflow[0]?.tool, 'read_file');
  assert.equal(workflow[0]?.toolFunctionName, 'read_file');
});

test('unnamed tool lifecycle rows stay out of the workflow projection', () => {
  const state = emptyChatThreadState('unnamed-tool-lifecycle');
  const turn = { turn_id: 'turn-unnamed-tool', user_round: 1, status: 'running', content: 'Fixture request' };
  const lifecycle = toolItemData(turn.turn_id, 'call-without-name', {
    event_type: 'tool_call', status: 'running'
  });
  applyFrames(state, [turnUpsert(1, turn), itemUpsert(2, lifecycle)]);
  const assistant = buildChatThreadRenderableMessages(state).find((message) => message.role === 'assistant');
  assert.deepEqual(assistant?.workflowItems, []);
  assert.deepEqual(assistant?.timeline, []);
});

test('manual compaction marker summary stays inside the workflow card', () => {
  const state = emptyChatThreadState('compaction-summary-projection');
  const turn = { turn_id: 'compact-turn', user_round: 1, status: 'completed', content: '/compact' };
  const marker = textItemData(turn.turn_id, 1, {
    content: '[context summary] should be expandable',
    meta: { type: 'manual_compaction_marker', manual_compaction: true },
    manual_compaction_marker: true
  });
  const compaction = {
    item_id: `${turn.turn_id}:compaction-1`, turn_id: turn.turn_id, kind: 'compaction',
    status: 'completed', revision: 1, model_round: 1,
    summary_text: 'Durable context summary', content: 'history', event_type: 'compaction'
  };
  applyFrames(state, [turnUpsert(1, turn), itemUpsert(2, marker), itemUpsert(3, compaction)]);
  const assistant = buildChatThreadRenderableMessages(state).find(message => message.role === 'assistant')!;
  assert.equal(assistant.content, '');
  assert.equal(assistant.workflowItems?.[0]?.kind, 'compaction');
  assert.equal(assistant.workflowItems?.[0]?.summary_text, 'Durable context summary');
});

test('assistant timeline keeps each round body as its own block between activity batches', () => {
  const state = emptyChatThreadState('session-projection-timeline');
  const roundOne = textItemData('turn-1', 1, { content: 'step one', reasoning: 'plan one' });
  const callA = toolItemData('turn-1', 'call-a', { model_round: 1, event_type: 'tool_call', tool: 'lookup' });
  const callAOutput = toolItemData('turn-1', 'call-a', {
    item_id: 'turn-1:tool-a-output', model_round: 1, event_type: 'tool_output', tool: 'lookup'
  });
  const roundTwo = textItemData('turn-1', 2, { content: 'step two', reasoning: 'plan two' });
  const callB = toolItemData('turn-1', 'call-b', {
    model_round: 2, event_type: 'tool_result', status: 'completed', tool: 'lookup'
  });
  const roundThree = textItemData('turn-1', 3, { content: '', status: 'running' });
  const turn = { turn_id: 'turn-1', user_round: 1, status: 'running', content: 'q' };

  const timeline = () => buildChatThreadRenderableMessages(state)
    .find(message => message.role === 'assistant')!.timeline ?? [];
  const shape = () => timeline().map((block) => block.kind === 'body'
    ? `body[${block.text}]`
    : `activity[${block.rows.map((row) => row.type === 'reasoning'
        ? `r:${row.text}`
        : `t:${row.itemId}`).join(',')}]`);

  applyFrames(state, [
    turnUpsert(1, turn),
    itemUpsert(2, roundOne),
    itemUpsert(3, callA),
    itemUpsert(4, callAOutput),
    itemUpsert(5, roundTwo),
    itemUpsert(6, callB),
    itemUpsert(7, roundThree)
  ]);

  // 每段正式输出独立成块；思考与工具按到达顺序折成它前面的那一批，
  // 同一次调用的 call/output 两条记录只占一个条目位。第三轮还没有输出，
  // 所以时间线以批次结尾，不会提前冒出一个空段。
  assert.deepEqual(shape(), [
    'activity[r:plan one]',
    'body[step one]',
    'activity[t:turn-1:tool-call-a,r:plan two]',
    'body[step two]',
    'activity[t:turn-1:tool-call-b]'
  ]);

  // 流式尾块只新增/改写它自己那一段，前面的段保持稳定。
  applyFrames(state, [tailFrame('turn-1:text-3', 'content', 0, 'step three (live)')]);
  const lastBlock = timeline()[timeline().length - 1];
  assert.equal(lastBlock.kind === 'body' ? lastBlock.text : '', 'step three (live)');
  assert.equal(shape()[1], 'body[step one]');

  // 快照重放与实时帧序列得到同一条时间线。
  applyChatThreadSnapshot(state, {
    cursor: 8,
    turns: [{ ...turn, status: 'completed' }],
    items: [
      { item_id: 'turn-1:user', turn_id: 'turn-1', kind: 'user_message', role: 'user',
        content: 'q', visibility: 'user', status: 'completed', revision: 1, user_round: 1 },
      roundOne, callA, callAOutput, roundTwo, callB,
      { ...roundThree, status: 'completed', content: 'step three (live)' }
    ]
  });
  assert.deepEqual(shape(), [
    'activity[r:plan one]',
    'body[step one]',
    'activity[t:turn-1:tool-call-a,r:plan two]',
    'body[step two]',
    'activity[t:turn-1:tool-call-b]',
    'body[step three (live)]'
  ]);
});

test('chat timeline collapses a durable and history-copy reasoning row for one model round', () => {
  const state = emptyChatThreadState('session-projection-reasoning-dedupe');
  const turn = { turn_id: 'turn-reasoning-dedupe', user_round: 1, status: 'running', content: 'q' };
  const stable = textItemData(turn.turn_id, 1, {
    status: 'running', reasoning: 'The live reasoning prefix'
  });
  const historyCopy = {
    ...stable,
    item_id: 'history-copy-assistant-1',
    status: 'completed',
    revision: 2,
    reasoning: 'The live reasoning prefix followed by the durable tail'
  };
  applyFrames(state, [turnUpsert(1, turn), itemUpsert(2, stable), itemUpsert(3, historyCopy)]);
  const assistant = buildChatThreadRenderableMessages(state).find(message => message.role === 'assistant')!;
  const reasoningRows = (assistant.timeline ?? []).flatMap(block =>
    block.kind === 'activity' ? block.rows.filter(row => row.type === 'reasoning') : []
  );
  assert.equal(reasoningRows.length, 1);
  assert.equal(reasoningRows[0]?.text, historyCopy.reasoning);
});

test('assistant stays active between model and tool rounds and retains its render key on ack', () => {
  const state = emptyChatThreadState('identity-session');
  state.turns.set('pending:client-1', { turnId: 'pending:client-1', clientMessageId: 'client-1',
    userRound: 1, userContent: 'Fixture request', status: 'running' });
  const assistant = () => materializeChatRuntimeMessage(buildChatThreadRenderableMessages(state)
    .find(message => message.role === 'assistant'))!;
  const initialKey = assistant().__runtime_render_key;
  bindStreamStarted(state, { event: 'stream_started', turn_id: 'turn-1', client_message_id: 'client-1' });
  assert.equal(assistant().__runtime_render_key, initialKey);
  applyFrames(state, [itemUpsert(1, textItemData('turn-1', 1, { content: 'Preparing tool.' })),
    itemUpsert(2, toolItemData('turn-1', 'skill', { status: 'completed', tool: 'skill_call' }))]);
  assert.equal(assistant().state, 'running');
  assert.notEqual(assistant().status, 'final');
  applyFrames(state, [turnStatus(3, 'turn-1', 'completed')]);
  assert.equal(assistant().state, 'done');
  assert.equal(assistant().__runtime_render_key, initialKey);
});

test('automatic compaction system messages stay in the process across replay and reload', () => {
  const state = emptyChatThreadState('fixture-compaction-session');
  const turn = { turn_id: 'fixture-compaction-turn', user_round: 1, status: 'completed', content: 'Fixture input' };
  const item = { item_id: 'fixture-compaction', turn_id: turn.turn_id,
    kind: 'system_message', status: 'completed', visibility: 'user', revision: 1,
    content: 'Retained compacted history.', meta: { type: 'compaction_summary', compaction_id: 'fixture-cmp' } };
  const prompt = { ...item, item_id: 'fixture-prompt', content: 'internal prompt', meta: { type: 'system_prompt' } };
  const frames = [turnUpsert(1, turn), itemUpsert(2, prompt), itemUpsert(3, item)];
  applyFrames(state, frames);
  applyFrames(state, frames);
  const verify = () => {
    const messages = buildChatThreadRenderableMessages(state);
    const assistant = messages.find(message => message.role === 'assistant')!;
    assert.equal(assistant.content, '');
    assert.equal(assistant.workflowItems?.length, 1);
    assert.equal(assistant.workflowItems?.[0]?.toolName, 'context_compaction');
    assert.equal(assistant.workflowItems?.[0]?.eventType, 'compaction');
    assert.equal(assistant.workflowItems?.[0]?.summary_text, 'Retained compacted history.');
  };
  verify();
  applyChatThreadSnapshot(state, { cursor: 3, turns: [turn], items: [prompt, item] });
  verify();
});

test('manual compaction keeps its activity identity live and after snapshot reload', () => {
  const state = emptyChatThreadState('compaction-session');
  const turn = { turn_id: 'compact-turn', user_round: 1, status: 'running', content: '/compact' };
  const item = { item_id: 'compact-turn:compaction', turn_id: turn.turn_id,
    kind: 'compaction', event_type: 'compaction', trigger_mode: 'manual',
    status: 'running', visibility: 'user', revision: 1, title: 'tool_call' };
  applyFrames(state, [turnUpsert(1, turn), itemUpsert(2, item)]);
  const readActivity = () => buildChatThreadRenderableMessages(state)
    .find(message => message.role === 'assistant')?.workflowItems?.[0];
  assert.equal(readActivity()?.toolName, 'context_compaction');
  applyFrames(state, [itemUpsert(3, { ...item, status: 'completed', revision: 2 })]);
  assert.equal(readActivity()?.toolName, 'context_compaction');
  applyChatThreadSnapshot(state, { cursor: 3, turns: [{ ...turn, status: 'completed' }],
    items: [{ ...item, status: 'completed', revision: 2, payload: { trigger_mode: 'manual' } }] });
  assert.equal(readActivity()?.toolName, 'context_compaction');
  assert.equal(readActivity()?.eventType, 'compaction');
});

const itemUpsert = (seq: number, data: Record<string, unknown>): ThreadChangeFrame => {
  const frame: ThreadChangeFrame = { event: 'thread_change', seq, change_type: 'item_upsert', data };
  if (typeof data.item_id === 'string') frame.item_id = data.item_id;
  if (typeof data.turn_id === 'string') frame.turn_id = data.turn_id;
  return frame;
};

const turnUpsert = (seq: number, data: Record<string, unknown>): ThreadChangeFrame => {
  const frame: ThreadChangeFrame = { event: 'thread_change', seq, change_type: 'turn_upsert', data };
  if (typeof data.turn_id === 'string') frame.turn_id = data.turn_id;
  return frame;
};

const turnStatus = (seq: number, turnId: string, status: string): ThreadChangeFrame => ({
  event: 'thread_change',
  seq,
  change_type: 'turn_status',
  turn_id: turnId,
  data: { turn_id: turnId, status }
});

const tailFrame = (itemId: string, field: string, offset: number, text: string): ThreadItemTailFrame => ({
  event: 'thread_item_tail',
  item_id: itemId,
  field,
  offset,
  text
});

const applyFrames = (
  state: ChatThreadState,
  frames: TestFrame[]
): void => {
  frames.forEach((frame, index) => applyChatThreadFrame(state, frame, index));
};

const textItemData = (
  turnId: string,
  round: number,
  extra: Record<string, unknown> = {}
): Record<string, unknown> => ({
  item_id: `${turnId}:text-${round}`,
  turn_id: turnId,
  model_round: round,
  kind: 'assistant_message',
  role: 'assistant',
  visibility: 'user',
  status: 'completed',
  revision: 1,
  ...extra
});

const toolItemData = (
  turnId: string,
  callId: string,
  extra: Record<string, unknown> = {}
): Record<string, unknown> => ({
  item_id: `${turnId}:tool-${callId}`,
  turn_id: turnId,
  kind: 'tool_call',
  visibility: 'user',
  status: 'running',
  revision: 1,
  tool_call_id: callId,
  ...extra
});

const workflowIds = (message: { workflowItems?: unknown } | null | undefined): unknown[] => {
  const items = message?.workflowItems;
  return Array.isArray(items)
    ? items.map((item) => (item as Record<string, unknown>).id)
    : [];
};

test('durable queue item keeps one queued assistant bubble and preserves queue_ahead', () => {
  const state = emptyChatThreadState('queue-session');
  applyFrames(state, [
    turnUpsert(1, { turn_id: 'turn-queue', user_round: 1, status: 'queued', content: 'Queue this request.' }),
    itemUpsert(2, { item_id: 'turn-queue:user', turn_id: 'turn-queue', kind: 'user_message',
      role: 'user', content: 'Queue this request.', visibility: 'user', status: 'completed', revision: 1, user_round: 1 }),
    itemUpsert(3, { item_id: 'turn-queue:queue-task', turn_id: 'turn-queue', kind: 'queue',
      event_type: 'queue_update', queue_ahead: 3, wait_ahead: 5, visibility: 'user', status: 'queued', revision: 1 })
  ]);
  const messages = buildChatThreadRenderableMessages(state);
  const assistants = messages.filter(message => message.role === 'assistant');
  assert.equal(assistants.length, 1);
  assert.equal(assistants[0].status, 'queued');
  assert.equal((assistants[0].workflowItems?.[0] as Record<string, unknown>)?.queue_ahead, 3);
  assert.equal((assistants[0].workflowItems?.[0] as Record<string, unknown>)?.isTool, false);
});

/** Registration-order independent shape: identity, text, status, cards. */
const projectionShape = (messages: ReturnType<typeof buildChatThreadRenderableMessages>) =>
  messages.map((message) => ({
    id: message.id,
    role: message.role,
    content: message.content,
    reasoning: message.reasoning,
    status: message.status,
    final: message.final,
    failed: message.failed,
    cancelled: message.cancelled,
    userTurnId: message.userTurnId,
    modelTurnId: message.modelTurnId,
    workflowIds: workflowIds(message)
  }));

test('chat thread projection emits one assistant bubble per user turn', () => {
  const state = emptyChatThreadState('session-projection-rounds');
  applyFrames(state, [
    turnUpsert(1, { turn_id: 'turn-1', user_round: 0, status: 'running', content: 'question' }),
    itemUpsert(2, textItemData('turn-1', 0, { content: 'round zero' })),
    itemUpsert(3, textItemData('turn-1', 1, { status: 'running', content: '' })),
    tailFrame('turn-1:text-1', 'content', 0, 'round one')
  ]);

  const messages = buildChatThreadRenderableMessages(state);

  assert.deepEqual(messages.map((message) => message.id), [
    'tturn:turn-1:user',
    'tturn:turn-1:assistant'
  ]);
  assert.deepEqual(messages.map((message) => message.content), [
    'question',
    'round one'
  ]);
  // The latest model reply owns the body of the one durable turn bubble.
  assert.equal(messages[1].role, 'assistant');
  assert.equal(messages[1].userTurnId, 'turn-1');
  assert.equal(messages[1].modelTurnId, 'turn-1:assistant');
});

test('chat thread projection renders the user bubble from turn content', () => {
  const state = emptyChatThreadState('session-projection-user');
  applyFrames(state, [
    turnUpsert(1, { turn_id: 'turn-1', user_round: 3, status: 'running', content: 'please help' }),
    itemUpsert(2, textItemData('turn-1', 0, { content: 'sure' }))
  ]);

  const messages = buildChatThreadRenderableMessages(state);

  assert.equal(messages.length, 2);
  const user = messages[0];
  assert.equal(user.id, 'tturn:turn-1:user');
  assert.equal(user.role, 'user');
  assert.equal(user.content, 'please help');
  assert.equal(user.userTurnId, 'turn-1');
  assert.equal(user.modelTurnId, '');
  assert.equal(user.status, 'final');
  assert.equal(user.final, true);
  assert.equal(user.createdSeq, 0);
  assert.ok(messages[1].createdSeq >= user.createdSeq);
});

test('chat thread projection composes completed prefixes with live tails and propagates turn completion', () => {
  const state = emptyChatThreadState('session-projection-terminal');
  applyFrames(state, [
    turnUpsert(1, { turn_id:'turn-1',user_round:0,status:'running',content:'hi' }),
    itemUpsert(5, textItemData('turn-1',0,{status:'running',revision:1,content:'Hello',reasoning:'thinking'})),
    tailFrame('turn-1:text-0','content',5,' world'),
    tailFrame('turn-1:text-0','reasoning',8,' more')
  ]);

  const streaming = buildChatThreadRenderableMessages(state);
  const streamingBubble = streaming.find((message) => message.role === 'assistant');
  assert.ok(streamingBubble);
  assert.equal(streamingBubble.status, 'streaming');
  assert.equal(streamingBubble.final, false);
  assert.equal(streamingBubble.content, 'Hello world');
  assert.equal(streamingBubble.reasoning, 'thinking more');

  applyFrames(state, [
    itemUpsert(8, textItemData('turn-1', 0, { status: 'completed', revision: 2, content:'Hello world', reasoning:'thinking more' })),
    turnStatus(9, 'turn-1', 'completed')
  ]);

  const terminal = buildChatThreadRenderableMessages(state);
  const terminalBubble = terminal.find((message) => message.role === 'assistant');
  assert.ok(terminalBubble);
  assert.equal(terminalBubble.status, 'final');
  assert.equal(terminalBubble.final, true);
  assert.equal(terminalBubble.failed, false);
  assert.equal(terminalBubble.cancelled, false);
  // Composed text survives the terminal upsert (durable blocks stay authoritative).
  assert.equal(terminalBubble.content, 'Hello world');
});

test('chat thread projection merges legacy history stats into the stable output without a duplicate bubble', () => {
  const state = emptyChatThreadState('session-projection-history-stats');
  applyFrames(state, [
    turnUpsert(1, { turn_id: 'turn-1', user_round: 1, status: 'completed', content: 'q' }),
    itemUpsert(2, textItemData('turn-1', 1, {
      content: 'answer',
      reasoning_content: 'durable reasoning',
      decode_output_tokens: 12,
      decode_duration_s: 0.4
    })),
    // Older persisted sessions have a random history item carrying aggregate
    // stats. It supplements the canonical text item and remains invisible.
    itemUpsert(3, {
      item_id: 'history-snapshot-id', turn_id: 'turn-1', model_round: 1,
      kind: 'assistant_message', role: 'assistant', visibility: 'user',
      status: 'completed', revision: 1, content: 'answer',
      meta: { message_stats: {
        interaction_duration_s: 1.2,
        visible_decode_speed_tps: 30,
        contextTokens: 120,
        toolCalls: 0
      } }
    })
  ]);

  const messages = buildChatThreadRenderableMessages(state);
  const assistants = messages.filter((message) => message.role === 'assistant');
  assert.equal(assistants.length, 1);
  assert.equal(assistants[0].content, 'answer');
  assert.equal(assistants[0].reasoning, 'durable reasoning');
  assert.deepEqual(assistants[0].display?.stats, {
    decode_output_tokens: 12,
    decode_duration_s: 0.4,
    interaction_duration_s: 1.2,
    visible_decode_speed_tps: 30,
    contextTokens: 120,
    toolCalls: 0
  });
});

test('chat timeline collapses duplicate assistant records for one model round', () => {
  const state = emptyChatThreadState('session-projection-duplicate-reasoning');
  const turn = { turn_id: 'turn-duplicate', user_round: 1, status: 'completed', content: 'q' };
  const stable = textItemData(turn.turn_id, 1, {
    content: 'answer',
    reasoning: 'one complete thought'
  });
  // A replay can expose the append_chat history row beside the canonical
  // stream item. It has a different storage id but the same visible round.
  const history = {
    ...stable,
    item_id: 'history-duplicate-round',
    content: 'answer',
    reasoning: 'one complete thought'
  };
  applyFrames(state, [turnUpsert(1, turn), itemUpsert(2, stable), itemUpsert(3, history)]);

  const assistant = buildChatThreadRenderableMessages(state).find(row => row.role === 'assistant')!;
  const reasoningRows = (assistant.timeline ?? [])
    .flatMap(block => block.kind === 'activity' ? block.rows.filter(row => row.type === 'reasoning') : []);
  assert.equal(reasoningRows.length, 1);
  assert.equal(reasoningRows[0]?.text, 'one complete thought');
  assert.equal(assistant.reasoning, 'one complete thought');
});

test('chat timeline keeps equal text from separate model rounds', () => {
  const state = emptyChatThreadState('session-projection-distinct-rounds');
  const turn = { turn_id: 'turn-distinct-rounds', user_round: 1, status: 'completed', content: 'q' };
  applyFrames(state, [
    turnUpsert(1, turn),
    itemUpsert(2, textItemData(turn.turn_id, 1, { content: 'first', reasoning: 'same thought' })),
    itemUpsert(3, textItemData(turn.turn_id, 2, { content: 'second', reasoning: 'same thought' }))
  ]);

  const assistant = buildChatThreadRenderableMessages(state).find(row => row.role === 'assistant')!;
  const reasoningRows = (assistant.timeline ?? [])
    .flatMap(block => block.kind === 'activity' ? block.rows.filter(row => row.type === 'reasoning') : []);
  assert.equal(reasoningRows.length, 2);
  assert.equal(assistant.reasoning, 'same thought\n\nsame thought');
});

test('child-agent tool rounds retain terminal generation speed when history row omits model round', () => {
  const state = emptyChatThreadState('session-child-agent-speed');
  applyFrames(state, [
    turnUpsert(1, { turn_id: 'turn-1', user_round: 1, status: 'completed', content: 'delegate' }),
    itemUpsert(2, textItemData('turn-1', 1, {
      content: 'final child summary', tool_calls: [], status: 'completed'
    })),
    // The terminal append_chat row produced after the child run has no
    // model_round on older records, but message_stats owns the real speed.
    itemUpsert(3, {
      item_id: 'history-child-final', turn_id: 'turn-1', model_round: 0,
      kind: 'assistant_message', role: 'assistant', visibility: 'user',
      status: 'completed', revision: 1, content: 'final child summary',
      meta: { message_stats: { interaction_duration_s: 4.2, visible_decode_speed_tps: 37.5 } }
    })
  ]);
  const bubble = buildChatThreadRenderableMessages(state).find((message) => message.role === 'assistant');
  assert.equal(bubble?.display?.stats?.visible_decode_speed_tps, 37.5);
  assert.equal(bubble?.display?.stats?.interaction_duration_s, 4.2);
});

test('null speed history does not override a valid persisted speed during recovery', () => {
  const state = emptyChatThreadState('fixture-speed-recovery');
  const turn = { turn_id: 'fixture-turn', user_round: 1, status: 'completed', content: 'Fixture request' };
  const stable = textItemData('fixture-turn', 3, { content: 'Fixture reply', status: 'completed' });
  const history = (id: string, speed: number | null) => ({
    item_id: id, turn_id: turn.turn_id, model_round: 0, kind: 'assistant_message',
    role: 'assistant', visibility: 'user', status: 'completed', revision: 1,
    meta: { message_stats: { visible_decode_speed_tps: speed } }
  });
  const valid = history('fixture-valid-history', 24);
  const missing = history('fixture-null-history', null);
  applyFrames(state, [turnUpsert(1, turn), itemUpsert(2, stable), itemUpsert(3, valid), itemUpsert(4, missing)]);
  const read = () => buildChatThreadRenderableMessages(state).find(row => row.role === 'assistant')?.display?.stats;
  assert.equal(read()?.visible_decode_speed_tps, 24);
  applyChatThreadSnapshot(state, { cursor: 4, turns: [turn], items: [stable, valid, missing] });
  assert.equal(read()?.visible_decode_speed_tps, 24);
});

test('chat thread projection groups all workflow items into the turn bubble', () => {
  const state = emptyChatThreadState('session-projection-workflow');
  applyFrames(state, [
    turnUpsert(1, { turn_id: 'turn-1', user_round: 0, status: 'running', content: 'q' }),
    itemUpsert(2, textItemData('turn-1', 0, { content: 'part one' })),
    itemUpsert(3, textItemData('turn-1', 1, { content: 'part two' })),
    itemUpsert(4, toolItemData('turn-1', 'call-a', {
      model_round: 0,
      event_type: 'tool_call',
      tool: 'lookup'
    })),
    itemUpsert(5, toolItemData('turn-1', 'call-b', {
      model_round: 1,
      event_type: 'tool_result',
      status: 'completed',
      tool: 'lookup',
      content: 'ok result'
    })),
    itemUpsert(6, {
      item_id: 'turn-1:approval-x',
      turn_id: 'turn-1',
      model_round: 1,
      kind: 'approval',
      visibility: 'user',
      status: 'running',
      revision: 1,
      event_type: 'approval_request',
      approval_id: 'approval-x',
      tool: 'deploy'
    }),
    // No model_round in the payload: must land in the turn's last bubble.
    itemUpsert(7, toolItemData('turn-1', 'call-c', {
      event_type: 'tool_result',
      status: 'completed',
      tool: 'lookup'
    }))
  ]);

  const messages = buildChatThreadRenderableMessages(state);
  const assistants = messages.filter((message) => message.role === 'assistant');
  assert.equal(assistants.length, 1);

  const turnAssistant = assistants[0];
  // All model-round and model-round-less items retain durable registration order.
  assert.deepEqual(workflowIds(turnAssistant), [
    'turn-1:tool-call-a',
    'turn-1:approval-x',
    'turn-1:tool-call-b',
    'turn-1:tool-call-c'
  ]);

  const callRecord = (turnAssistant.workflowItems as Array<Record<string, unknown>>)[0];
  assert.equal(callRecord.eventType, 'tool_call');
  assert.equal(callRecord.status, 'loading');
  assert.equal(callRecord.toolName, 'lookup');
  assert.equal(callRecord.toolCallId, 'call-a');
  assert.equal(callRecord.title, 'Tool call: lookup');
  assert.equal(callRecord.isTool, true);
  assert.equal(callRecord.modelTurnId, turnAssistant.modelTurnId);

  const resultRecord = (turnAssistant.workflowItems as Array<Record<string, unknown>>)[2];
  assert.equal(resultRecord.eventType, 'tool_result');
  assert.equal(resultRecord.status, 'completed');
  assert.equal(resultRecord.detail, 'ok result');
  assert.equal(resultRecord.title, 'Tool result: lookup');

  const approvalRecord = (turnAssistant.workflowItems as Array<Record<string, unknown>>)[1];
  assert.equal(approvalRecord.eventType, 'approval_request');
  assert.equal(approvalRecord.status, 'loading');
  assert.equal(approvalRecord.title, 'Approval required: deploy');

  // A live turn with running tools keeps the legacy tooling semantics.
  assert.equal(turnAssistant.status, 'tooling');
});

test('execution-only records stay off the page until their user input is known', () => {
  const state = emptyChatThreadState('fixture-orphan');
  applyFrames(state, [turnUpsert(1, { turn_id: 'turn-1', status: 'running' }),
    itemUpsert(2, toolItemData('turn-1', 'call-a', { tool: 'lookup' }))]);
  assert.deepEqual(buildChatThreadRenderableMessages(state), []);
  assert.equal(state.items.size, 1); // retained, not silently discarded
  applyFrames(state, [turnUpsert(3, { turn_id: 'turn-1', status: 'running', content: 'Fixture request' })]);
  const messages = buildChatThreadRenderableMessages(state);
  assert.deepEqual(messages.map(row => row.role), ['user', 'assistant']);
  assert.deepEqual(workflowIds(messages[1]), ['turn-1:tool-call-a']);
});

test('chat thread projection excludes admin and internal items', () => {
  const state = emptyChatThreadState('session-projection-visibility');
  applyFrames(state, [
    turnUpsert(1, { turn_id: 'turn-1', user_round: 0, status: 'running', content: 'q' }),
    itemUpsert(2, textItemData('turn-1', 0, { content: 'answer' })),
    // model_call items are admin-only diagnostics; never a bubble.
    itemUpsert(3, {
      item_id: 'turn-1:model-1',
      turn_id: 'turn-1',
      model_round: 1,
      kind: 'model_call',
      visibility: 'admin',
      status: 'running',
      revision: 1
    }),
    // Internal tool records never join the visible workflow cards.
    itemUpsert(4, toolItemData('turn-1', 'call-hidden', {
      model_round: 0,
      event_type: 'tool_call',
      tool: 'secret',
      visibility: 'model_internal'
    })),
    itemUpsert(5, toolItemData('turn-1', 'call-visible', {
      model_round: 0,
      event_type: 'tool_call',
      tool: 'lookup'
    }))
  ]);

  const messages = buildChatThreadRenderableMessages(state);
  const assistants = messages.filter((message) => message.role === 'assistant');

  assert.equal(assistants.length, 1);
  assert.equal(assistants[0].id, 'tturn:turn-1:assistant');
  assert.deepEqual(workflowIds(assistants[0]), ['turn-1:tool-call-visible']);
});

test('chat thread projection is deterministic across item registration order', () => {
  const buildStateA = (): ChatThreadState => {
    const state = emptyChatThreadState('session-projection-determinism');
    applyFrames(state, [
      turnUpsert(1, { turn_id: 'turn-1', user_round: 0, status: 'running', content: 'q' }),
      itemUpsert(2, textItemData('turn-1', 0, { content: 'zero' })),
      itemUpsert(3, toolItemData('turn-1', 'call-a', { model_round: 0, event_type: 'tool_call', tool: 'lookup' })),
      itemUpsert(4, textItemData('turn-1', 1, { content: 'one' })),
      itemUpsert(5, toolItemData('turn-1', 'call-b', { model_round: 1, event_type: 'tool_result', status: 'completed', tool: 'lookup' })),
      itemUpsert(6, toolItemData('turn-1', 'call-c', { event_type: 'tool_result', status: 'completed', tool: 'lookup' })),
      turnUpsert(7, { turn_id: 'turn-2', user_round: null, status: 'completed' }),
      itemUpsert(8, textItemData('turn-2', 0, { content: 'later' }))
    ]);
    return state;
  };
  const buildStateB = (): ChatThreadState => {
    const state = emptyChatThreadState('session-projection-determinism');
    applyFrames(state, [
      itemUpsert(1, textItemData('turn-1', 1, { content: 'one' })),
      itemUpsert(2, toolItemData('turn-1', 'call-b', { model_round: 1, event_type: 'tool_result', status: 'completed', tool: 'lookup' })),
      itemUpsert(3, textItemData('turn-1', 0, { content: 'zero' })),
      itemUpsert(4, toolItemData('turn-1', 'call-a', { model_round: 0, event_type: 'tool_call', tool: 'lookup' })),
      turnUpsert(5, { turn_id: 'turn-1', user_round: 0, status: 'running', content: 'q' }),
      itemUpsert(6, toolItemData('turn-1', 'call-c', { event_type: 'tool_result', status: 'completed', tool: 'lookup' })),
      itemUpsert(7, textItemData('turn-2', 0, { content: 'later' })),
      turnUpsert(8, { turn_id: 'turn-2', user_round: null, status: 'completed' })
    ]);
    return state;
  };

  const first = buildChatThreadRenderableMessages(buildStateA());
  const second = buildChatThreadRenderableMessages(buildStateB());
  const replay = buildChatThreadRenderableMessages(buildStateA());

  // Turn ordering defines bubbles; registration order must not reshuffle them.
  // (createdSeq mirrors ThreadItemState.order and legitimately differs.)
  assert.deepEqual(projectionShape(second), projectionShape(first));
  assert.deepEqual(projectionShape(replay), projectionShape(first));
  assert.deepEqual(first.map((message) => message.id), [
    'tturn:turn-1:user',
    'tturn:turn-1:assistant'
  ]);
  // An execution without a user input cannot create an extra page row.
  assert.deepEqual(workflowIds(first[1]), [
    'turn-1:tool-call-a', 'turn-1:tool-call-b', 'turn-1:tool-call-c'
  ]);

  // Pure function: no cross-call caching, fresh arrays with equal content.
  const stateA = buildStateA();
  const callOne = buildChatThreadRenderableMessages(stateA);
  const callTwo = buildChatThreadRenderableMessages(stateA);
  assert.notEqual(callOne, callTwo);
  assert.deepEqual(callTwo, callOne);
});

test('chat thread projection handles empty states without throwing', () => {
  assert.deepEqual(buildChatThreadRenderableMessages(emptyChatThreadState('session-empty')), []);
  assert.deepEqual(buildChatThreadRenderableMessages(null), []);

  const turnOnly = emptyChatThreadState('session-turn-only');
  applyFrames(turnOnly, [
    turnUpsert(1, { turn_id: 'turn-1', user_round: 0, status: 'running', content: '' })
  ]);
  // An accepted empty input (e.g. attachments) still owns two fixed slots.
  assert.deepEqual(buildChatThreadRenderableMessages(turnOnly).map(row => row.role), ['user', 'assistant']);

  const userOnly = emptyChatThreadState('session-user-only');
  applyFrames(userOnly, [
    turnUpsert(1, { turn_id: 'turn-1', user_round: 0, status: 'running', content: 'plain question' })
  ]);
  const messages = buildChatThreadRenderableMessages(userOnly);
  assert.equal(messages.length, 2);
  assert.equal(messages[1].role, 'assistant');
  assert.equal(messages[1].status, 'streaming');
  assert.equal(messages[0].role, 'user');
  assert.equal(messages[0].content, 'plain question');
});

test('chat thread projection output materializes through the legacy render adapter', () => {
  const state = emptyChatThreadState('session-projection-materialize');
  applyFrames(state, [
    turnUpsert(1, { turn_id: 'turn-1', user_round: 0, status: 'running', content: 'q' }),
    itemUpsert(2, textItemData('turn-1', 0, { status: 'running', content: '' })),
    tailFrame('turn-1:text-0', 'content', 0, 'streaming answer'),
    itemUpsert(3, toolItemData('turn-1', 'call-a', {
      model_round: 0,
      event_type: 'tool_call',
      tool: 'lookup',
      tool_display_name: 'Lookup'
    }))
  ]);

  const messages = buildChatThreadRenderableMessages(state);
  for (const message of messages) {
    const materialized = materializeChatRuntimeMessage(message, { workflowActive: false });
    assert.ok(materialized, `message ${message.id} must materialize`);
    assert.equal(materialized.__runtime_projected, true);
    assert.equal(materialized.role, message.role);
    assert.equal(materialized.content, message.content);
  }

  const assistant = messages.find((message) => message.role === 'assistant');
  const materializedAssistant = materializeChatRuntimeMessage(assistant, { workflowActive: false });
  assert.ok(materializedAssistant);
  assert.equal(materializedAssistant.runtime_status, 'tooling');
  assert.equal(materializedAssistant.workflowStreaming, true);
  const workflowItems = materializedAssistant.workflowItems as Array<Record<string, unknown>>;
  assert.equal(workflowItems.length, 1);
  assert.equal(workflowItems[0].toolName, 'lookup');
  assert.equal(workflowItems[0].toolDisplayName, 'Lookup');
  assert.equal(workflowItems[0].status, 'loading');
});
