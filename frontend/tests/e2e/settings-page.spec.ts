// AI生成
import { test, expect } from '@playwright/test';

/**
 * 设置浮窗真实渲染自检。
 *
 * 与 `shell-layout.spec.ts` 同样的思路：不看 class 是否存在，而是走真实登录、
 * 真实后端，断言**几何与可见内容**，并留一张截图供人工走查。
 *
 * 覆盖点：
 * 1. 左栏底部「设置」打开浮窗（左导航 + 右内容卡片）
 * 2. 11 个分类导航项齐全，逐一点击后右侧内容区有可见内容且无 pageerror
 * 3. 关闭浮窗回到聊天区，背景输入区全程保持挂载且高度不变
 *
 * 每个分类都是独立异步 chunk，因此逐项断言同时验证了「按需挂载」不会 404。
 */
const CATEGORY_IDS = [
  'general',
  'account',
  'mcp',
  'skill',
  'agent',
  'companion',
  'cron',
  'memory',
  'channels',
  'devices',
  'archived'
] as const;

/** 这些管理面板内部自行滚动，外层设置卡片应填满可用内容区，即使列表为空。 */
const FILL_CATEGORY_IDS = new Set(['cron', 'memory', 'channels', 'devices', 'archived']);

/**
 * 语言固定为 zh-CN，保证分类文案和断言稳定。
 */
test.use({ locale: 'zh-CN' });

test('设置页：11 分类可进入并可返回', async ({ page, request }) => {
  const username = `e2e_settings_${Date.now().toString(36)}`;
  const password = 'Passw0rd!23';
  const registered = await request.post('/wunder/auth/register', {
    data: { username, password }
  });
  expect(registered.ok(), `register failed: ${registered.status()}`).toBeTruthy();

  const pageErrors: string[] = [];
  page.on('pageerror', (error) => pageErrors.push(String(error)));

  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/login');
  // 语言固定为中文后，占位符不再是英文：用登录表单的稳定结构选择器。
  const loginForm = page.locator('.auth-form').first();
  await loginForm.locator('input[type="text"]').first().fill(username);
  await loginForm.locator('input[type="password"]').first().fill(password);
  await loginForm.locator('button[type="submit"]').first().click();

  await expect(page.locator('.messenger-view').first()).toBeVisible({ timeout: 30_000 });

  // 系统公告（服务端可配）弹的是模态框，会挡住左栏「设置」的点击。
  // 公告内容随环境变化，只在确实弹出来时关掉，避免污染后续交互断言。
  const announcementDismiss = page.locator('.mz-dialog button', { hasText: /知道了|Got it/ }).first();
  if (await announcementDismiss.count()) {
    await announcementDismiss.click({ timeout: 5_000 }).catch(() => undefined);
  }

  const overlay = page.locator('[data-testid="messenger-settings"]').first();
  const settingsButton = page.locator('.messenger-sidebar-settings').first();

  /**
   * 打开设置页并等待覆盖层出现。
   *
   * 允许重试的原因（已知的产品侧竞态，非本用例引入）：登录后 app 会自动创建/打开
   * 默认智能体线程，若这次会话引导的 route/section 同步晚于「设置」点击落地，
   * 它会把 section 拉回 `messages`，刚打开的覆盖层随即关闭。用例重试点击以消除
   * 时序抖动；该竞态本身记在验收报告里交给 B6 处理。
   */
  const openSettings = async () => {
    await expect(async () => {
      if ((await overlay.count()) === 0) {
        await settingsButton.click();
      }
      await expect(overlay).toBeVisible({ timeout: 4000 });
      // 短窗口复检：确认没有被迟到的会话引导 route/section 同步关掉。
      await page.waitForTimeout(600);
      await expect(overlay).toBeVisible({ timeout: 1000 });
    }).toPass({ timeout: 30_000, intervals: [400, 800, 1600] });
  };

  // 入口：左栏底部「设置」
  await openSettings();

  // 点窗口外的遮罩即关闭，与桌面版一致；窗口内部点击不应关闭。
  const windowCard = page.locator('[data-testid="messenger-settings"]').first();
  await windowCard.click({ position: { x: 8, y: 8 } });
  await expect(windowCard, 'clicking inside the settings window must keep it open').toBeVisible();
  await page.locator('.messenger-settings-overlay').first().click({ position: { x: 8, y: 8 } });
  await expect(
    page.locator('[data-testid="messenger-settings"]'),
    'clicking the scrim outside the settings window must close it'
  ).toHaveCount(0);
  await openSettings();

  const nav = page.locator('[data-testid="settings-nav"]').first();
  await expect(nav).toBeVisible();

  // 左导航 260px（方案 §9.1）——宽度退化成 0 或整行说明壳体样式没生效。
  const navBox = await nav.boundingBox();
  expect(navBox, 'settings nav bounding box').not.toBeNull();
  expect(navBox!.width).toBeGreaterThanOrEqual(200);
  expect(navBox!.width).toBeLessThanOrEqual(300);

  // 11 个分类导航项齐全（顺序即方案 §9.2 的编号）
  const navItems = nav.locator('[data-settings-category]');
  await expect(navItems).toHaveCount(CATEGORY_IDS.length);
  for (const id of CATEGORY_IDS) {
    await expect(nav.locator(`[data-settings-category="${id}"]`)).toHaveCount(1);
  }

  // 选中态：浅色主色底 + 左侧主色指示（#C96443 → rgb(201, 100, 67)）
  const activeItem = nav.locator('[data-settings-category="general"]');
  const activeBg = await activeItem.evaluate((el) => getComputedStyle(el).backgroundColor);
  expect(activeBg).not.toBe('rgba(0, 0, 0, 0)');
  const indicatorVisible = await activeItem.evaluate((el) => {
    const style = getComputedStyle(el, '::before');
    return style.content !== 'none' && style.width !== 'auto' && style.width !== '0px';
  });
  expect(indicatorVisible, 'active nav item should show a left primary indicator').toBe(true);

  const content = page.locator('[data-testid="settings-content"]').first();
  await expect(content).toBeVisible();

  // 按需挂载：刚打开时只有一个分类实例，其余 10 个分类没有被初始化。
  await expect(page.locator('[data-testid^="settings-category-"]')).toHaveCount(1);
  // 默认分类（常规）留一张截图供人工走查
  await page.screenshot({ path: 'test-results/settings-page-general.png' });

  // 逐一点击 11 个分类：内容区必须有可见内容，且全程无 pageerror
  for (const id of CATEGORY_IDS) {
    await nav.locator(`[data-settings-category="${id}"]`).click();
    const panel = page.locator(`[data-testid="settings-category-${id}"]`).first();
    await expect(panel, `category ${id} should mount`).toBeVisible({ timeout: 20_000 });

    // 部分分类（如智能体）的内容依赖异步数据，挂载瞬间可能为空，轮询等待首帧内容。
    await expect
      .poll(async () => (await panel.innerText()).trim().length, { timeout: 20_000 })
      .toBeGreaterThan(0);

    const box = await panel.boundingBox();
    expect(box, `category ${id} bounding box`).not.toBeNull();
    expect(box!.height, `category ${id} should have real height`).toBeGreaterThan(20);

    if (FILL_CATEGORY_IDS.has(id)) {
      const cardBox = await panel.locator(':scope > .messenger-settings-card').boundingBox();
      expect(cardBox, `${id} settings card bounding box`).not.toBeNull();
      expect(
        Math.abs((cardBox!.y + cardBox!.height) - (box!.y + box!.height)),
        `${id} settings card should extend to the category bottom`
      ).toBeLessThanOrEqual(1);
    }

    expect(pageErrors, `page errors after switching to ${id}: ${pageErrors.join(' | ')}`).toEqual([]);
  }

  // P1：用户侧多智能体已下线（服务端 /wunder/agents/{id} 只剩 GET/PUT），
  // 设置页「智能体」分类下不得再出现可点的「删除」入口。
  await nav.locator('[data-settings-category="agent"]').click();
  const agentPanel = page.locator('[data-testid="settings-category-agent"]').first();
  await expect(agentPanel).toBeVisible({ timeout: 20_000 });
  await expect(
    agentPanel.locator('button', { hasText: /删除|Delete/ }),
    '智能体分类不应再有删除入口'
  ).toHaveCount(0);
  expect(await agentPanel.locator('.messenger-settings-action.danger').count()).toBe(0);

  // 访问过 11 个分类后，KeepAlive 只保留最近 3 个实例，不会堆成 11 份 DOM。
  const mountedCategories = await page.locator('[data-testid^="settings-category-"]').count();
  expect(mountedCategories, 'only the most recent categories should stay mounted').toBeLessThanOrEqual(3);

  // 回到最后一个分类并截图，便于人工走查内容区样式
  await nav.locator('[data-settings-category="archived"]').click();
  await expect(page.locator('[data-testid="settings-category-archived"]')).toBeVisible();
  await page.screenshot({ path: 'test-results/settings-page.png' });

  // 关闭设置窗口 → 覆盖层消失，聊天区与左栏重新可见
  await page.locator('[data-testid="settings-close"]').first().click();
  await expect(page.locator('[data-testid="messenger-settings"]')).toHaveCount(0);
  await expect(page.locator('.messenger-sidebar').first()).toBeVisible();
  await expect(page.locator('[data-testid="messenger-message-list"]').first()).toBeVisible();

  // 壳体不再有顶栏入口：帮助与资料都只在上面遍历过的 11 个分类里，左栏「设置」是唯一入口。
  await expect(page.locator('.messenger-site-header')).toHaveCount(0);
  await expect(page.locator('.messenger-sidebar-settings')).toHaveCount(1);

  expect(pageErrors, `page errors: ${pageErrors.join(' | ')}`).toEqual([]);
});

test('设置浮窗：背景聊天与输入区保持原位', async ({ page, request }) => {
  const username = `e2e_settings_composer_${Date.now().toString(36)}`;
  const password = 'Passw0rd!23';
  const registered = await request.post('/wunder/auth/register', {
    data: { username, password }
  });
  expect(registered.ok(), `register failed: ${registered.status()}`).toBeTruthy();

  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/login');
  const loginForm = page.locator('.auth-form').first();
  await loginForm.locator('input[type="text"]').first().fill(username);
  await loginForm.locator('input[type="password"]').first().fill(password);
  await loginForm.locator('button[type="submit"]').first().click();
  await expect(page.locator('.messenger-view').first()).toBeVisible({ timeout: 30_000 });

  const announcementDismiss = page.locator('.mz-dialog button', { hasText: /知道了|Got it/ }).first();
  if (await announcementDismiss.count()) {
    await announcementDismiss.click({ timeout: 5_000 }).catch(() => undefined);
  }

  const composerInput = page.locator('[data-testid="chat-composer-input"]').first();
  const composerFooter = page.locator('.messenger-chat-footer').first();
  const messageList = page.locator('[data-testid="messenger-message-list"]').first();
  const readBackgroundChatState = async () => messageList.evaluate((element) => {
    const rect = element.getBoundingClientRect();
    const panel = element.querySelector('.messenger-message-panel');
    const panelRect = panel?.getBoundingClientRect();
    return {
      className: element.className,
      rect: { x: rect.x, y: rect.y, width: rect.width, height: rect.height },
      panelRect: panelRect ? { x: panelRect.x, y: panelRect.y, width: panelRect.width, height: panelRect.height } : null,
      scrollTop: element.scrollTop,
      scrollHeight: element.scrollHeight,
      clientHeight: element.clientHeight
    };
  });
  await expect(composerInput).toBeVisible({ timeout: 30_000 });
  const composerFooterBox = await composerFooter.boundingBox();
  expect(composerFooterBox).not.toBeNull();
  const backgroundChatBefore = await readBackgroundChatState();

  const overlay = page.locator('[data-testid="messenger-settings"]').first();
  const settingsButton = page.locator('.messenger-sidebar-settings').first();
  await expect(async () => {
    if ((await overlay.count()) === 0) {
      await settingsButton.click();
    }
    await expect(overlay).toBeVisible({ timeout: 4000 });
    await page.waitForTimeout(600);
    await expect(overlay).toBeVisible({ timeout: 1000 });
  }).toPass({ timeout: 30_000, intervals: [400, 800, 1600] });

  await expect(composerInput).toBeVisible();
  const settingsComposerFooterBox = await composerFooter.boundingBox();
  expect(settingsComposerFooterBox).not.toBeNull();
  expect(settingsComposerFooterBox!.height).toBe(composerFooterBox!.height);
  expect(settingsComposerFooterBox!.y).toBe(composerFooterBox!.y);
  expect(await readBackgroundChatState()).toEqual(backgroundChatBefore);

  await page.locator('[data-testid="settings-close"]').first().click();
  await expect(overlay).toHaveCount(0);
  await expect(composerInput).toBeVisible();
  expect(await readBackgroundChatState()).toEqual(backgroundChatBefore);
});
