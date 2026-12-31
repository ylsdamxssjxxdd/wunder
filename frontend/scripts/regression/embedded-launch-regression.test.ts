import test from 'node:test';
import assert from 'node:assert/strict';

import {
  readEmbeddedLaunch,
  receiveEmbeddedLaunchMessage,
  runEmbeddedLaunch,
  withoutEmbeddedLaunchQuery
} from '../../src/views/messenger/embeddedLaunch';

test('embedded launch accepts a new session and an initial message', () => {
  assert.deepEqual(readEmbeddedLaunch({ new_session: '1' }), { launchId: '', initialMessage: '', externalMessage: false, attachOnly: false });
  assert.deepEqual(readEmbeddedLaunch({ initial_message: '  context  ' }), { launchId: '', initialMessage: 'context', externalMessage: false, attachOnly: false });
  assert.deepEqual(readEmbeddedLaunch({ initial_message: ['first', 'second'] }), { launchId: '', initialMessage: 'first', externalMessage: false, attachOnly: false });
  assert.deepEqual(readEmbeddedLaunch({ new_session: '1', launch_id: 'launch-1', external_context: '1' }), { launchId: 'launch-1', initialMessage: '', externalMessage: true, attachOnly: false });
  assert.equal(readEmbeddedLaunch({ section: 'messages' }), null);
  assert.deepEqual(readEmbeddedLaunch({ new_session: '1', launch_id: 'launch-2', attach_only: '1' }), { launchId: 'launch-2', initialMessage: '', externalMessage: true, attachOnly: true });
});

test('embedded launch query is consumed without removing chat route state', () => {
  assert.deepEqual(withoutEmbeddedLaunchQuery({
    section: 'messages',
    session_id: 'session-1',
    new_session: '1',
    initial_message: 'context',
    launch_id: 'launch-1',
    external_context: '1',
    attach_only: '1'
  }), {
    section: 'messages',
    session_id: 'session-1'
  });
});

test('embedded launch always creates a fresh session before sending', async () => {
  const calls: unknown[] = [];
  const ctx = {
    activeAgentId: { value: 'agent-1' },
    selectedAgentId: { value: '' },
    normalizeAgentId: (value: unknown) => String(value || 'default'),
    openOrReuseFreshAgentSession: async (agentId: string, options: { reuseScope: 'none' }) => {
      calls.push(['create', agentId, options]);
      return 'session-new';
    },
    openAgentSession: async (sessionId: string, agentId: string, options: { skipHydration: true }) => {
      calls.push(['open', sessionId, agentId, options]);
    },
    sendAgentMessage: async (payload: { content: string }) => {
      calls.push(['send', payload]);
    }
  };

  await runEmbeddedLaunch(ctx, { launchId: '', initialMessage: 'latest context', externalMessage: false, attachOnly: false });
  assert.deepEqual(calls, [
    ['create', 'agent-1', { reuseScope: 'none' }],
    ['open', 'session-new', 'agent-1', { skipHydration: true }],
    ['send', { content: 'latest context' }]
  ]);
});

test('embedded launch can open an empty fresh session', async () => {
  let sent = false;
  const ctx = {
    activeAgentId: { value: '' },
    selectedAgentId: { value: '' },
    normalizeAgentId: () => 'default',
    openOrReuseFreshAgentSession: async () => 'session-new',
    openAgentSession: async () => undefined,
    sendAgentMessage: async () => { sent = true; }
  };

  await runEmbeddedLaunch(ctx, { launchId: '', initialMessage: '', externalMessage: false, attachOnly: false });
  assert.equal(sent, false);
});

test('embedded launch receives long context through the one-shot message channel', async () => {
  const launchId = 'external-launch-1';
  assert.equal(receiveEmbeddedLaunchMessage({
    type: 'wunder:embedded-launch',
    launchId,
    message: 'weather context'
  }), true);
  assert.equal(receiveEmbeddedLaunchMessage({
    type: 'wunder:embedded-launch',
    launchId,
    message: 'duplicate context'
  }), false);

  let content = '';
  const ctx = {
    activeAgentId: { value: '' },
    selectedAgentId: { value: '' },
    normalizeAgentId: () => 'default',
    openOrReuseFreshAgentSession: async () => 'session-external',
    openAgentSession: async () => undefined,
    sendAgentMessage: async (payload: { content: string }) => { content = payload.content; }
  };
  await runEmbeddedLaunch(ctx, { launchId, initialMessage: '', externalMessage: true, attachOnly: false });
  assert.equal(content, 'weather context');
});

test('attach-only launch fills the new session composer without sending', async () => {
  const calls: unknown[] = [];
  const ctx = {
    activeAgentId: { value: '' },
    selectedAgentId: { value: '' },
    normalizeAgentId: () => 'default',
    openOrReuseFreshAgentSession: async () => {
      calls.push(['create']);
      return 'session-attach';
    },
    openAgentSession: async () => {
      calls.push(['open']);
    },
    sendAgentMessage: async () => {
      calls.push(['send']);
    },
    applyLaunchAttachments: async (attachments: unknown[]) => {
      calls.push(['attach', attachments]);
    }
  };
  const launchId = 'external-launch-attach';
  assert.equal(receiveEmbeddedLaunchMessage({
    type: 'wunder:embedded-launch',
    launchId,
    message: 'context body',
    attachments: [
      { type: 'file', name: '值守研判上下文.md', content: '# context', mime_type: 'text/markdown' },
      { type: 'image', name: 'radar.png', content: 'data:image/png;base64,AAA', mime_type: 'image/png', preview_url: 'data:image/png;base64,AAA' }
    ]
  }), true);
  await runEmbeddedLaunch(ctx, { launchId, initialMessage: '', externalMessage: true, attachOnly: true });
  assert.deepEqual(calls, [
    ['create'],
    ['open'],
    ['attach', [
      { type: 'file', name: '值守研判上下文.md', content: '# context', mime_type: 'text/markdown' },
      { type: 'image', name: 'radar.png', content: 'data:image/png;base64,AAA', mime_type: 'image/png', preview_url: 'data:image/png;base64,AAA' }
    ]]
  ]);
});
