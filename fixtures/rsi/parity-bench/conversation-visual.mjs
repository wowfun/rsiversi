import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { readFile, writeFile } from 'node:fs/promises';
import { basename, join } from 'node:path';
import { cleanupAll } from '../web-product/cleanup.mjs';
import { startService, reviewedToolReply, waitUntil } from '../web-product/service.mjs';
import { chooseConversationAction, fixtureDefaultWorkspace } from '../web-product/workbench-browser.mjs';
import { configureReferenceWorkspace, launchShell } from './shell-process.mjs';
import { sendReferenceSeed, navigateShell } from './idle-workbench.mjs';
import { messagesProvider, presentFile } from './messages-provider.mjs';

const {seed, answer, file, contents} = JSON.parse(await readFile(new URL('../active-workspace.json', import.meta.url)));

const task = {subject:'Verify the release checklist', description:'Report the observed result.'};

const child = {task:'check-release-notes', prompt:'Inspect the release checklist.', answer:'The release checklist is ready.'};
const secondChild = {task:'verify-packaging', prompt:'Verify the release bundle.', answer:'The release bundle is verified.'};

async function showChild(page, native) {
  await showPanel(page, native);
  const panel = page.locator('[data-session-panel]');
  const action = native ? panel.locator('.rsi-open-subagent').first() :
    panel.getByRole('button', {name:/^Open .+ in sidebar$|^在侧边栏打开 /}).first();
  await action.click();
  await checkChild(page, native, child);
}

async function checkChild(page, native, {answer}) {
  const pane = page.locator(native ? '.rsi-child-chat' : '[data-sidebar-chat]').filter({hasText:answer});
  await pane.getByText(answer, {exact:true}).waitFor();
  const editor = pane.locator(native ? 'textarea' : '[data-composer-input][contenteditable=true]');
  await editor.waitFor();
  assert.equal(await editor.isEditable(), true);
}

async function showSplitChildren(page, native, compact) {
  await showPanel(page, native);
  const panel = page.locator('[data-session-panel]');
  const openBtn = taskName => native
    ? panel.locator('li').filter({hasText: taskName}).locator('.rsi-open-subagent').first()
    : panel.getByRole('button', {name: new RegExp(`^(Open|在侧边栏打开)\\s+${taskName}`)}).first();
  await openBtn(child.task).click();
  await checkChild(page, native, child);
  if (compact) {
    const closeInspector = native
      ? page.locator('#rsi-inspector [data-action="close-inspector"]').first()
      : page.getByRole('button', {name:/^(Collapse right sidebar|收起右侧边栏)$/}).first();
    await closeInspector.click();
    await showPanel(page, native);
    await openBtn(secondChild.task).click();
    await checkChild(page, native, secondChild);
    return;
  }
  if (native) {
    const splitBtn = page.locator('#rsi-inspector [data-dock-action="split"]').first();
    if (await splitBtn.getAttribute('aria-pressed') !== 'true') await splitBtn.click();
  } else {
    await page.locator('[data-dockkit-split-button]').first().click();
  }
  await showPanel(page, native);
  await openBtn(secondChild.task).click();
  await checkChild(page, native, child);
  await checkChild(page, native, secondChild);
  await page.getByText('Reviewed: auxiliary').first().waitFor();
  await waitForParent(page, native);
  if (native) {
    const earlier = page.locator('[data-action="earlier-history"]:visible');
    if (await earlier.isVisible()) {
      await earlier.click();
      await page.getByText(seed, {exact:true}).first().waitFor();
    }
  }
  await page.mouse.move(0, 0);
}

async function waitForParent(page, native) {
  const stop = native ? page.locator('[data-action="stop-turn"]')
    : page.getByRole('button', {name:/^(Stop generating|停止生成)$/});
  await stop.waitFor({state:'hidden'});
}

const todos = [
  {content:'Read the release notes', status:'completed'},
  {content:'Check the workspace', status:'in_progress'},
  {content:'Publish the summary', status:'pending'},
];

async function showChecklist(page, native, first) {
  if (first) {
    if (native) {
      await page.locator('[data-composer-input]').fill('/plan');
      await page.getByRole('option', {name:/\/plan\b/}).click();
      await page.locator('[data-command-pill="plan"]').waitFor();
      await page.locator('[data-action="send-prompt"]').click();
    } else {
      const editor = page.locator('[data-composer-input][contenteditable="true"]');
      await editor.click();
      await sendReferenceSeed(editor, page.getByRole('button', {name:'Send message', exact:true}), '/plan');
    }
  }
  const plan = native ? page.locator('.rsi-plan-chip')
    : page.getByRole('button', {name:/^(Plan mode on,|计划模式已开启)/});
  await plan.waitFor();
  const dock = page.locator(native ? '.rsi-todo-dock' : '[data-testid="todo-panel"]');
  await dock.locator(native ? 'summary' : 'button').click();
  for (const item of todos) {
    await dock.locator('li[data-status="' + item.status + '"]').filter({hasText:item.content}).waitFor();
  }
  assert.equal(await dock.locator('li').count(), todos.length);
}

export async function enableTeam(page, native, fresh = true) {
  if (native) {
    if (fresh) {
      await page.locator('[data-action="new-session"]').click();
      await page.locator('[data-session-id][aria-current="page"]').waitFor({state:'attached'});
    }
    await page.locator('[data-action="model-options"]').click();
    await page.locator('[data-model-menu-pane="agent-team"]:visible').click();
  } else {
    await page.getByRole('button', {name:/^Select model, current/}).click();
    await page.locator('[data-model-menu-pane="agent-team"]').click();
  }
  const toggle = page.getByRole('switch', {name:'Enable agent teamwork'});
  await waitUntil(() => toggle.isEnabled(), 'team collaboration available');
  await toggle.press('Space');
  await waitUntil(() => toggle.isChecked(), 'team collaboration enabled');
  await page.keyboard.press('Escape');
}

async function publish(page, native, workspace, tool, reply) {
  await writeFile(join(workspace, file), contents, {flag: 'wx'});
  if (native) {
    if (tool?.name === 'team_task_create') await enableTeam(page, true);
    await page.locator('[data-composer-input]').fill(seed);
    await page.locator('[data-action="send-prompt"]').click();
  } else {
    const selected = page.locator('[data-row-key^="session:"][aria-selected="true"]');
    await selected.getByText('New Session', {exact:true}).waitFor();
    if (tool?.name === 'team_task_create') await enableTeam(page, false);
    const send = page.getByRole('button', {name: 'Send message', exact: true});
    const editor = page.locator('[data-composer-input][contenteditable="true"]');
    await editor.click();
    await sendReferenceSeed(editor, send, seed);
  }
  await page.getByText(reply, {exact:true}).last().waitFor();
  await waitForParent(page, native);
  const attribute = native ? 'data-session-id' : 'data-row-key';
  const row = page.locator(native ? '[data-session-id][aria-current="page"]' : '[data-row-key^="session:"][aria-selected="true"]');
  const identity = await row.getAttribute(attribute);
  assert(identity);
  return '[' + attribute + '=' + JSON.stringify(identity) + ']';
}

export async function showPanel(page, native) {
  const panel = native ? page.locator('[data-session-panel] [data-panel-section="environment"]')
    : page.locator('[data-session-panel]').getByText(/^(Environment|环境)$/);
  if (!await panel.isVisible()) {
    const toggle = native ? page.locator('[data-action="toggle-session-panel"]')
      : page.locator('[data-session-panel-toggle]');
    await toggle.click();
  }
  await panel.waitFor();
}

async function verifyPreview(page, native) {
  if (native) {
    const preview = page.locator('.rsi-file-preview .rsi-inline-preview pre');
    await preview.waitFor();
    assert.equal(await preview.textContent(), contents);
  } else {
    await page.getByText(contents.trim(), {exact:true}).last().waitFor();
  }
}

async function showFile(page, native) {
  if (native) {
    await chooseConversationAction(page, '[data-dock-tab="files"]');
    await page.getByRole('button', {name:file, exact:true}).click();
  } else {
    await page.getByText(/^(Workspace files|工作区文件)$/).click();
    await page.getByText(file, {exact:true}).first().click();
  }
  await verifyPreview(page, native);
}

async function openTerminal(page, native) {
  const selector = native ? '.rsi-terminal-view .rsi-term-row' : '[data-sidebar-terminal] .xterm-rows > div';
  const ready = process.platform === 'win32' ? />\s*$/ : /\S/;
  const command = process.platform !== 'win32' ? "PS1='> '; printf '\\033[2J\\033[HWORKBENCH_READY\\n'"
    : native ? "function prompt { '> ' }; Clear-Host; echo WORKBENCH_READY"
    : 'prompt $G$S&cls&echo WORKBENCH_READY';
  if (native) {
    await chooseConversationAction(page, '[data-dock-tab="terminal"]');
    await page.locator('[data-action="close-terminal"]').waitFor();
  } else {
    await page.locator('[data-sidebar-right-guide-entry="terminal"] button').first().click();
    await page.locator('[data-sidebar-terminal] .xterm-rows').waitFor();
  }
  await page.locator(selector).filter({hasText:ready}).first().waitFor();
  const editor = page.locator(native ? '.rsi-terminal-view' : '[data-sidebar-terminal] textarea').first();
  await editor.focus();
  await editor.pressSequentially(command);
  await page.keyboard.press('Enter');
  await page.waitForFunction(rows => {
    const lines = [...document.querySelectorAll(rows)].map(row => row.textContent.trim()).filter(Boolean);
    return lines.length === 2 && lines[0] === 'WORKBENCH_READY' && lines[1] === '>';
  }, selector);
}

export async function showDiffReview(page, native) {
  if (native) {
    await chooseConversationAction(page, '[data-dock-tab="review"]');
    await page.locator('#rsi-inspector [data-diff-view="unified"] .rsi-diff-add').first().waitFor();
  } else {
    const changed = page.locator('[data-changed-files] button').first();
    await changed.waitFor();
    await changed.click();
    const split = page.locator('[data-changes-review] [data-review-tool="split"][aria-pressed="true"]');
    if (await split.isVisible().catch(() => false)) await split.click();
    await page.locator('[data-changes-review] [data-review-view="unified"] [data-diff-line="add"]').first().waitFor();
  }
}

async function openSidebarBrowser(page, native) {
  const targetUrl = process.env.RSI_PARITY_BROWSER_URL;
  assert(targetUrl, 'RSI_PARITY_BROWSER_URL required for sidebar-browser surface');
  if (native) {
    await chooseConversationAction(page, '[data-action="new-browser-tab"]');
    const address = page.locator('.rsi-browser-address').first();
    await address.waitFor();
    await address.fill(targetUrl);
    await address.press('Enter');
    const frame = page.locator('iframe.rsi-browser-frame').first().contentFrame();
    await frame.locator('h1').filter({ hasText: 'Browser Fixture' }).waitFor();
    return;
  }
  const openRight = page.getByRole('button', { name: /^(Open right sidebar|打开右侧边栏)$/ });
  if (await openRight.isVisible().catch(() => false)) await openRight.click();
  await page.locator('[data-sidebar-right-guide-entry="browser"]').first().click();
  const address = page.getByPlaceholder(/HTTP\(S\)/i).first();
  await address.waitFor();
  await address.fill(targetUrl);
  await address.press('Enter');
  const frame = page.locator('iframe[data-sidebar-browser-frame="iframe"]').first().contentFrame();
  await frame.locator('h1').filter({ hasText: 'Browser Fixture' }).waitFor();
}

async function openSessionHoverCard(page, native, compact, rowSelector) {
  if (compact) {
    const toggle = native ? page.locator('[data-action="toggle-navigation"]:visible')
      : page.getByRole('button', { name: /^(Open sidebar|打开侧边栏)$/ });
    if (await toggle.isVisible().catch(() => false)) await toggle.click();
    await page.locator(rowSelector).waitFor();
    return;
  }
  await page.mouse.move(720, 450);
  await page.locator(rowSelector).hover();
  if (native) {
    await page.locator('#rsi-session-preview').waitFor();
  } else {
    await page.locator('[role="button"][aria-label^="Copy:"], [role="button"][aria-label^="复制"]').first().waitFor();
  }
}

export async function openHistorySearch(page, native, compact, query = seed.slice(0, 12)) {
  if (compact) {
    const toggle = native ? page.locator('[data-action="toggle-navigation"]:visible')
      : page.getByRole('button', { name: /^(Open sidebar|打开侧边栏)$/ });
    if (await toggle.isVisible().catch(() => false)) await toggle.click();
  }
  if (native) {
    await page.locator('[data-action="search-history"]').click();
    const box = page.locator('search.rsi-history-search').getByRole('searchbox');
    await box.fill(query);
    await page.locator('search.rsi-history-search [data-history="messages"] > div').filter({hasText:query}).first().waitFor();
    await page.locator('search.rsi-history-search .rsi-history-title-skeleton').waitFor({ state: 'hidden' });
  } else {
    await page.getByRole('button', { name: /^(Search sessions|搜索会话)$/ }).click();
    const box = page.getByPlaceholder(/Search session|搜索会话/i).first();
    await box.fill(query);
    await page.getByRole('treeitem').filter({ hasText: query }).first().waitFor();
    await page.locator('[class*="skeletonRow"]').first().waitFor({ state: 'hidden' });
  }
}

export async function startConversation(options) {
  const {home, product, binary, assets, surface} = options;
  const native = product === 'native';
  const isDiff = surface === 'diff-review';
  const isQuestion = surface === 'approval-and-questions';
  const isShellCommand = surface === 'command-execution-block';
  const isBackgroundJob = surface === 'background-jobs-live';
  const isSplitSubagents = surface === 'subagent-split-tabs';
  const shellToolName = process.platform === 'win32' ? 'pwsh' : 'bash';
  const tool = surface === 'agent-team' ? {name:'team_task_create', input:task}
    : surface === 'subagent-sidechat' ? native
      ? {name:'subagent', input:{task_name:child.task, message:child.prompt}}
      : {name:'subagent', input:{description:child.task, name:child.task, prompt:child.prompt}}
    : isSplitSubagents ? native
      ? {
        calls: [
          {name:'subagent', input:{task_name:child.task, message:child.prompt}},
          {name:'subagent', input:{task_name:secondChild.task, message:secondChild.prompt}},
        ],
      }
      : {
        calls: [
          {name:'subagent', input:{description:child.task, name:child.task, prompt:child.prompt}},
          {name:'subagent', input:{description:secondChild.task, name:secondChild.task, prompt:secondChild.prompt}},
        ],
      }
    : surface === 'deliverables' ? presentFile(file)
    : surface === 'todo-and-plan' ? {name:'todo_write', input:{todos}}
    : isShellCommand ? {
      name: shellToolName,
      input: {
        command: process.platform === 'win32' ? "Write-Output 'check-1'; Write-Output 'check-2'" : "printf 'check-1\\ncheck-2\\n'",
      },
    }
    : isBackgroundJob ? {
      name: shellToolName,
      input: {
        command: process.platform === 'win32' ? "Write-Output 'job-ready'; Start-Sleep -Seconds 120" : "printf 'job-ready\\n'; sleep 120",
        run_in_background: true,
      },
    }
    : isQuestion ? native
      ? {name:'ask_user', input:{questions:[{id:'channel', prompt:'Choose release channel', options:['Stable','Canary']}]}}
      : {name:'ask_user_question', input:{questions:[{id:'channel', question:'Choose release channel', options:[{label:'Stable'},{label:'Canary'}]}]}}
    : isDiff ? native
      ? {name:'apply_patch', input:{patch:'*** Begin Patch\n*** Update File: card.txt\n@@\n-before\n+after · parity\n*** End Patch\n'}}
      : {name:'read', input:{file_path:'card.txt'}}
    : null;
  const parentSettled = isSplitSubagents ? Promise.withResolvers() : null;
  const children = isSplitSubagents ? [child, secondChild].map(({prompt, answer}) => ({
    prompt, answer:parentSettled.promise.then(() => answer),
  })) : surface === 'subagent-sidechat' ? [child] : undefined;
  const scriptedTurn = {
    seed, tool, children,
    // Reference diff is a synthetic rendering seed. The external edit is
    // never evidence of an Agent mutation, review or permission decision.
    onToolResult: isDiff && !native ? () => writeFileSync(join(workspace, 'card.txt'), 'after · parity\n') : undefined,
  };
  const reply = tool ? reviewedToolReply : answer;
  const delivery = native ? '.rsi-delivery-card' : '[data-presented-file]';
  const service = native ? await startService({binary, assets, report:home, localWeb: true, defaultWorkspace: true, scriptedTurn, foregroundHost:process.platform === 'win32'}) : null;
  const workspace = native ? service.workspace : await configureReferenceWorkspace(home, {
    disableTitleLlm: true,
    enableSidebarBrowser: surface === 'sidebar-browser',
  });
  if (isDiff) {
    await writeFile(join(workspace, 'card.txt'), 'before\n', 'utf8');
    if (!native) tool.input.file_path = join(workspace, 'card.txt');
    for (const args of [
      ['init'], ['config', 'user.email', 'bench@example.invalid'], ['config', 'user.name', 'Bench'],
      ['add', 'card.txt'], ['commit', '-m', 'seed diff'],
    ]) execFileSync('git', args, { cwd: workspace, stdio: 'ignore' });
  }
  const provider = native ? service.provider : await messagesProvider(undefined, scriptedTurn);
  let shell;
  let sessionRow;
  const close = native ? () => service.close() : () => cleanupAll(() => shell?.close(), () => provider.close());
  try {
    if (!native) shell = launchShell({...options, environment: {DEEPSEEK_API_KEY:'isolated-fixture-secret', DEEPSEEK_BASE_URL:provider.origin}});
    return {
      ticket: native ? service.launchUrl : shell.ticket,
      async enter(page, url) {
        await navigateShell(page, url);
        if (!native && !sessionRow) {
          // With a configured provider the welcome notice can mount after
          // the editor. Handle it when it actually intercepts an action.
          const consent = page.getByRole('button', {name:'Continue', exact:true});
          await page.addLocatorHandler(consent, button => button.click(), {times:1});
        }
        if ((isShellCommand || isBackgroundJob) && !sessionRow) {
          const approve = native
            ? page.locator('[data-action="approve-tool"]')
            : page.getByRole('button', {name:/^(Allow once|Allow|允许一次|允许)$/});
          await page.addLocatorHandler(approve, button => button.click(), {times:2});
        }
        const composer = page.locator(native ? '.rsi-composer-input' : '[data-composer-input][contenteditable="true"]');
        await composer.waitFor();
        return {composer, workspace:basename(workspace)};
      },
      async open(page, compact) {
        const first = !sessionRow;
        if (!sessionRow) {
          if (native) await fixtureDefaultWorkspace(page, service.home);
          if (isQuestion) {
            await writeFile(join(workspace, file), contents, { flag: 'wx' });
            if (native) {
              await page.locator('[data-composer-input]').fill(seed);
              await page.locator('[data-action="send-prompt"]').click();
              const approval = page.locator('.rsi-interaction-card[data-approval-id]');
              const question = page.locator('form.rsi-interaction-card[data-question-id]');
              await approval.or(question).first().waitFor();
              if (await approval.isVisible()) await approval.locator('[data-action="approve-tool"]').click();
              await question.waitFor();
              const hold = question.locator('[data-action="hold"]');
              if (await hold.isVisible().catch(() => false)) {
                await hold.click();
                await question.getByRole('timer').waitFor({ state: 'detached' });
              }
            } else {
              const selected = page.locator('[data-row-key^="session:"][aria-selected="true"]');
              await selected.getByText('New Session', { exact: true }).waitFor();
              const send = page.getByRole('button', { name: 'Send message', exact: true });
              const editor = page.locator('[data-composer-input][contenteditable="true"]');
              await editor.click();
              await sendReferenceSeed(editor, send, seed);
              await page.locator('[data-question-key]').waitFor();
            }
            const attribute = native ? 'data-session-id' : 'data-row-key';
            const row = page.locator(native ? '[data-session-id][aria-current="page"]' : '[data-row-key^="session:"][aria-selected="true"]');
            const identity = await row.getAttribute(attribute);
            assert(identity);
            sessionRow = '[' + attribute + '=' + JSON.stringify(identity) + ']';
            return;
          }
          try {
            sessionRow = await publish(page, native, workspace, tool, reply);
          } finally {
            parentSettled?.resolve();
          }
        } else {
          if (compact) {
            const toggle = native ? page.locator('[data-action="toggle-navigation"]:visible')
              : page.getByRole('button', {name:/^(Open sidebar|打开侧边栏)$/});
            await toggle.click();
          }
          await page.locator(sessionRow).click();
        }
        if (isQuestion) {
          await page.locator(native ? 'form.rsi-interaction-card[data-question-id]' : '[data-question-key]').waitFor();
          return;
        }
        await page.getByText(reply, {exact:true}).last().waitFor();
        const permission = native ? page.locator('[data-action="permission-options"]')
          : page.getByRole('button', {name:/^(Access mode, current:|访问模式，当前：)/});
        const context = native ? page.locator('[data-context-meter]')
          : page.getByRole('button', {name:/of context used$|^上下文已用/});
        await permission.waitFor();
        await page.locator('[data-composer-stat="usage"]').waitFor();
        await context.waitFor();
        if (surface === 'todo-and-plan') await showChecklist(page, native, first);
        assert.equal(provider.requests.filter(request => (request.prompt ?? request) === seed && !request.completedTool).length, 1);
        if (tool) assert.equal(provider.requests.filter(request => request.completedTool || request === 'tool-result').length, 1);
        if (surface === 'conversation' || surface === 'todo-and-plan') return;
        if (isShellCommand) {
          if (native) {
            const turnFold = page.locator('[data-action="toggle-turn-fold"]').first();
            await turnFold.waitFor();
            if (await turnFold.getAttribute('aria-expanded') === 'false') await turnFold.click();
            const process = page.locator('button[data-process-activity]').first();
            if (await process.getAttribute('aria-expanded') === 'false') await process.click();
            const details = page.locator('details.rsi-tool-result').first();
            if (await details.count()) {
              if (!await details.evaluate(el => el.open)) await details.locator('summary').first().click();
            } else {
              const row = page.getByRole('button', {name:/check-1/}).first();
              if (await row.getAttribute('aria-expanded') === 'false') await row.click();
            }
            await page.locator('[data-terminal], .rsi-tool-output').filter({hasText:'check-1'}).first().waitFor();
          } else {
            const turnFold = page.locator('[data-turn-process]').first();
            await turnFold.waitFor();
            if (await turnFold.getAttribute('aria-expanded') === 'false') await turnFold.click();
            const next = page.locator('[data-variant="bash"] [data-disclosure-row]:visible, button[data-process-activity][aria-expanded="false"]:visible').first();
            await next.waitFor();
            if (await next.getAttribute('data-process-activity') !== null) await next.click();
            const row = page.locator('[data-variant="bash"] [data-disclosure-row]:visible').first();
            await row.waitFor();
            if (await row.getAttribute('aria-expanded') === 'false') await row.click();
            await page.locator('[data-terminal]').filter({hasText:'check-1'}).first().waitFor();
          }
          return;
        }
        if (isBackgroundJob) {
          await showPanel(page, native);
          const panel = page.locator('[data-session-panel]');
          const row = panel.locator('button.rsi-job-heading, button[aria-expanded]').filter({hasText:/job-ready/}).first();
          await row.waitFor();
          if (await row.getAttribute('aria-expanded') === 'false') await row.click();
          await panel.locator('[data-terminal], .rsi-job-output pre').filter({hasText:'job-ready'}).first().waitFor();
          return;
        }
        if (surface === 'session-hover-card') return openSessionHoverCard(page, native, compact, sessionRow);
        if (surface === 'history-search') return openHistorySearch(page, native, compact);
        if (surface === 'diff-review') return showDiffReview(page, native);
        if (surface === 'sidebar-browser') return openSidebarBrowser(page, native);
        if (children) {
          if (isSplitSubagents) await showSplitChildren(page, native, compact);
          else await showChild(page, native);
          for (const {prompt} of children) {
            assert.equal(provider.requests.filter(request => (request.prompt ?? request).includes(prompt)).length, 1, prompt);
          }
          return;
        }
        if (surface === 'trajectory') {
          const tab = page.getByRole('tab', {name:/^(Trajectory|轨迹)$/});
          await tab.click();
          const row = native ? '.rsi-transcript[aria-labelledby="rsi-tab-trajectory"] article[data-entry-id]'
            : '[data-trajectory-scroll] tr[data-trajectory-row-key]';
          await page.locator(row).filter({hasText:seed}).first().waitFor();
          assert.equal(await tab.getAttribute('aria-selected'), 'true');
          return;
        }
        if (surface === 'session-panel' || surface === 'agent-team') {
          await showPanel(page, native);
          if (tool) await page.locator('[data-session-panel]').getByText(task.subject, {exact:true}).waitFor();
          return;
        }
        if (surface === 'deliverables') {
          const card = page.locator(delivery);
          await card.filter({hasText:file}).waitFor();
          assert.equal(await card.count(), 1);
          return;
        }
        if (!native) await page.getByRole('button', {name:/^(Open right sidebar|打开右侧边栏)$/}).click();
        if (surface === 'sidebar-guide') {
          if (native) await page.locator('[data-action="open-inspector"]').click();
          for (const key of ['files','terminal']) {
            const selector = native ? '[data-guide="' + key + '"]' : '[data-sidebar-right-guide-entry="' + key + '"]';
            await page.locator(selector).first().waitFor();
          }
          return;
        }
        if (surface === 'file-preview') return showFile(page, native);
        return openTerminal(page, native);
      },
      async leave(page, surface) {
        if (surface === 'deliverables') {
          await page.locator(native ? delivery : delivery + ' > button:first-child').click();
          await verifyPreview(page, native);
        }
        if (surface === 'terminal') {
          const closeTab = page.locator(native ? '[data-action="close-terminal"]' : '[data-dockkit-tab-close]');
          await closeTab.click();
          await closeTab.waitFor({state:'detached'});
        }
      },
      close,
    };
  } catch (error) {
    await close();
    throw error;
  }
}
