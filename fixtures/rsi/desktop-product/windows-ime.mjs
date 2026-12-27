import assert from 'node:assert/strict';
import {readFile, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {chooseConversationAction} from '../web-product/workbench-browser.mjs';
import {waitUntil} from '../web-product/service.mjs';

async function compose(page, session, target, screenshot) {
  const recorder = await target.evaluateHandle(field => {
    const controller = new AbortController();
    const events = [];
    for (const type of ['compositionupdate', 'compositionend', 'input']) {
      field.addEventListener(type, e => events.push([type, e.data, e.isTrusted]), {signal:controller.signal});
    }
    return {controller, events};
  });
  try {
    for (const text of ['ni', '', 'nihao']) {
      await session.send('Input.imeSetComposition', {text, selectionStart:text.length, selectionEnd:text.length});
    }
    const caret = await target.evaluate(el => {
      const field = el.querySelector('.rsi-term-ime') ?? el;
      const cursor = el.querySelector('.rsi-term-cursor');
      const box = field.getBoundingClientRect();
      const at = cursor?.getBoundingClientRect();
      return {
        focused:field === document.activeElement, visible:field.checkVisibility({checkOpacity:true}),
        preedit:field.value.endsWith('nihao'), width:box.width,
        ...(at && {dx:box.x-at.x, dy:box.y-at.y}),
      };
    });
    await page.screenshot({path:screenshot});
    assert(caret.focused && caret.visible && caret.preedit && caret.width > 24);
    await session.send('Input.insertText', {text:'你好'});
    const events = await recorder.evaluate(({events}) => events);
    assert.deepEqual(events.filter(([type]) => type === 'compositionend').map(([,text]) => text), ['', '你好']);
    assert.equal(events.filter(([type,text,trusted]) => type === 'input' && text === '你好' && trusted).length, 1);
    return {caret, events};
  } finally {
    await recorder.evaluate(({controller}) => controller.abort());
    await recorder.dispose();
  }
}

export async function checkIme(page, workspace, report) {
  const session = await page.context().newCDPSession(page);
  try {
    const tabs = page.locator('[data-terminal-tab]');
    const terminal = page.locator('#rsi-inspector-content .rsi-terminal-view[data-read-only=false]');
    await chooseConversationAction(page,'button[data-dock-tab="terminal"]');
    await terminal.waitFor();
    assert.equal(await tabs.count(),1);
    await page.locator('[data-dock-action="add-tab"]').click();
    await page.locator('.rsi-guide-shells').click();
    await page.locator('[data-menu-action="shell-powershell"]').click();
    await tabs.nth(1).waitFor();
    await terminal.filter({hasText:'>'}).waitFor();
    await terminal.pressSequentially("[IO.File]::WriteAllText((Join-Path $PWD 'terminal-ime.txt'),'");
    await terminal.filter({hasText:'terminal-ime.txt'}).waitFor();
    await terminal.click();
    const shell = await compose(page, session, terminal, join(report, 'terminal-preedit.png'));
    assert(Math.abs(shell.caret.dx) < 1 && Math.abs(shell.caret.dy) < 1);
    await terminal.pressSequentially("')");
    await terminal.press('Enter');
    const file = join(workspace,'terminal-ime.txt');
    await waitUntil(async () => {
      try { return (await readFile(file)).length > 0; }
      catch (e) { if (e.code !== 'ENOENT') throw e; return false; }
    }, 'PowerShell IME result');
    assert.equal(await readFile(file,'utf8'), '你好');
    for (const left of [1,0]) {
      await page.locator('[data-action="close-terminal"]:visible').last().click();
      await page.waitForFunction(n => document.querySelectorAll('[data-terminal-tab]').length === n, left);
    }
    const dismiss = page.locator('[data-action="close-inspector"]');
    if (await dismiss.isVisible()) await dismiss.click();

    const draft = page.locator('[data-composer-input]');
    const before = Array.from({length:50}, (_,i) => '@file-' + i + '.txt' + ((i+1)%4 ? ' ' : '\n')).join('') + '\n编辑 ';
    await draft.focus();
    await session.send('Input.insertText', {text:before});
    const mentions = draft.locator('[data-reference-pill]');
    await mentions.nth(49).waitFor({state:'attached'});
    assert.equal(await draft.evaluate(el => el.value), before);
    const composer = await compose(page, session, draft, join(report, 'composer-preedit.png'));
    const after = before + '你好';
    assert.deepEqual(await draft.evaluate(el => [el.value, el.selection()]),
      [after, {start:after.length, end:after.length}]);
    assert.equal(await mentions.count(),50);
    assert.equal(await page.locator('.rsi-entry-user').count(),0);
    await page.screenshot({path:join(report, 'composer-commit.png')});
    await draft.fill('');
    await writeFile(join(report, 'ime.json'), JSON.stringify({shell, composer, mentions:50, lines:14},null,2));
  } catch (error) {
    await page.screenshot({path:join(report, 'ime-error.png')});
    throw error;
  } finally {
    await session.detach();
  }
}
