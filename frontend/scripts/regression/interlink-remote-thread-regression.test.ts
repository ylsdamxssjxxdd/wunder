import './mocks/browserStorage';
import test from 'node:test';
import assert from 'node:assert/strict';
import { remoteThreadModel, remoteHistoryItems, remotePresets } from '../../src/views/messenger/interlink/remoteThreadModel';
import { buildChatThreadTurnSlots } from '../../src/realtime/chat/chatThreadProjection';

// 远端历史只做数据规整（角色 / 身份 / 截断），标记由渲染层当纯文本插值，
// 所以 '<sample>' 必须原样留在 content 里，不能在这里被当 HTML 处理。
test('remote history normalizes rows and keeps markup inert', () => {
  assert.deepEqual(remoteHistoryItems([{ role: 'user', content: '<sample>' }, { role: 'assistant', content: 'reply' }]), [
    { id: 'user:0', role: 'user', content: '<sample>' },
    { id: 'assistant:1', role: 'assistant', content: 'reply' }
  ]);
  // 空内容行不产生可见气泡，与渲染层「不画空行」一致。
  assert.deepEqual(remoteHistoryItems([{ role: 'user', content: '   ' }, { role: 'assistant', content: '' }]), []);
  assert.deepEqual(remoteHistoryItems([
    { role: 'system', content: 'internal' },
    { role: 'assistant', visibility: 'model_internal', content: 'internal' },
    { role: 'user', visibility: 'admin', content: 'internal' }
  ]), []);
});
test('remote subscription fences another thread and requests overflow recovery', () => {
  const model = remoteThreadModel('thread_fixture');
  assert.equal(model.apply({type:'delta',thread_id:'other',payload:{overflow:true}}), false);
  assert.equal(model.needsSnapshot(), false);
  assert.equal(model.apply({type:'delta',thread_id:'thread_fixture',payload:{overflow:true}}), true);
  assert.equal(model.needsSnapshot(), true);
  assert.equal(model.replace({ cursor: 2, turns: [], items: [], blocks: [] }), true);
  assert.equal(model.needsSnapshot(), false);
});

test('returning to a running device thread restores Stop until the durable turn settles', () => {
  const model = remoteThreadModel('a');
  const turns = [{turn_id: 'run', client_message_id: 'remote:request', status: 'running'}];
  assert.equal(model.running(), false);
  model.replace({cursor: 7, turns, items: []});
  assert.equal(model.running(), true);
  assert.equal(model.hasSubmission('request'), true);
  assert.equal(remoteThreadModel('b').running(), false);
  const status = (thread_id: string, cursor: number, status: string) =>
    model.apply({thread_id, type: 'delta', payload: {event: 'thread_change', data: {
      cursor, change_type: 'turn_status', turn_id: 'run', payload: {status}
    }}});
  status('b', 8, 'completed');
  assert.equal(model.running(), true);
  status('a', 9, 'cancelled');
  assert.equal(model.running(), false);
  assert.equal(model.hasSubmission('request'), true);
  assert.equal(model.replace({cursor: 7, turns, items: []}), false);
  assert.equal(model.running(), false);
});

test('one completed message or turn must not hide other active work', () => {
  const model = remoteThreadModel('a');
  for (const status of ['queued', 'accepted', 'waiting_approval', 'running']) {
    model.replace({cursor: 1, turns: [{turn_id:'first',status},{turn_id:'next',status:'rejected'}],
      items:[{turn_id:'first',item_id:'first:text-1',kind:'assistant_message',status:'completed'}]});
    assert.equal(model.running(), true);
  }
  for (const status of ['completed','failed','cancelled','aborted','interrupted','rejected','stopped']) {
    model.replace({cursor: 2, turns: [{turn_id:'first',status}],
      items:[{turn_id:'first',item_id:'first:text-1',kind:'assistant_message',status:'running',visibility:'user'}]});
    assert.equal(model.running(), false);
  }
});

test('device presets distinguish missing projection from an empty list', () => {
  assert.equal(remotePresets({}), null);
  assert.deepEqual(remotePresets({preset_questions: []}), []);
  assert.deepEqual(remotePresets({preset_questions: [' one ', '', 'one', {}, 'two']}), ['one', 'two']);
});
test('snapshot replay keeps text stable and excludes internal content', () => {
  const model = remoteThreadModel('thread_fixture');
  const frame = {type:'snapshot',thread_id:'thread_fixture',payload:{cursor:1,turns:[],blocks:[],items:[
    {item_id:'item_fixture',turn_id:'turn_fixture',kind:'assistant_message',status:'completed',revision:1,payload:{content:'reply',role:'assistant'}},
    {item_id:'internal_fixture',turn_id:'turn_fixture',kind:'assistant_message',visibility:'admin',status:'completed',revision:1,payload:{content:'hidden',visibility:'admin'}}
  ]}};
  model.apply(frame); model.apply(frame);
  assert.equal(model.text(), '◆ reply');
});

test('remote deltas project committed item payloads without a history refresh', () => {
  const model = remoteThreadModel('thread_fixture');
  model.replace({ cursor: 4, turns: [], items: [], blocks: [] });
  const frame = {
    type: 'delta', thread_id: 'thread_fixture', seq: 7,
    payload: {
      event: 'thread_change',
      data: {
        cursor: 7, change_type: 'item_upsert', turn_id: 'turn_fixture', item_id: 'turn_fixture:text-1', revision: 1,
        payload: {
          item_id: 'turn_fixture:text-1', turn_id: 'turn_fixture', kind: 'assistant_message', status: 'completed',
          revision: 1, visibility: 'user', payload: { role: 'assistant', model_round: 1, content: 'reply' }
        }
      }
    }
  };
  assert.equal(model.apply(frame), true);
  assert.equal(model.apply(frame), false);
  assert.equal(model.text(), '◆ reply');
  assert.equal(model.state().lastSeq, 7);
});

test('live tail is rendered before the assistant item and is replaced without duplicates', () => {
  const model = remoteThreadModel('thread_fixture');
  const send = (event: string, data: Record<string, unknown>) =>
    model.apply({ type: 'delta', thread_id: 'thread_fixture', payload: { event, data } });
  send('thread_change', {
    cursor: 1, change_type: 'turn_upsert', turn_id: 'turn_fixture',
    payload: { turn_id: 'turn_fixture', status: 'running', content: 'sample' }
  });
  const itemId = 'turn_fixture:text-1';
  const assistantText = () => buildChatThreadTurnSlots(model.state())[0]?.assistant.content;
  assert.equal(send('thread_item_tail', { data: { item_id: itemId, field: 'content', offset: 0, text: 'part ' } }), true);
  assert.equal(assistantText(), 'part ');
  assert.equal(send('thread_item_tail', { item_id: itemId, field: 'content', offset: 0, text: 'part ' }), false);
  assert.equal(send('thread_item_tail', { item_id: itemId, field: 'content', offset: 5, text: 'two' }), true);
  assert.equal(assistantText(), 'part two');
  send('thread_change', {
    cursor: 2, change_type: 'item_upsert', item_id: itemId, turn_id: 'turn_fixture',
    payload: { kind: 'assistant_message', status: 'completed', model_round: 1, content: 'part two' }
  });
  assert.equal(assistantText(), 'part two');
  assert.equal(send('thread_item_tail', { item_id: itemId, field: 'content', offset: 8, text: ' stale' }), false);
});
