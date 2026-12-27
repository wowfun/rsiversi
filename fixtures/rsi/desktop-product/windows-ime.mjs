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

async function result(file) {
  let text;
  await waitUntil(async () => {
    try { text = await readFile(file, 'utf8'); }
    catch (e) { if (e.code !== 'ENOENT') throw e; }
    return !!text;
  }, 'PowerShell result ' + file);
  return text;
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
    await session.send('Input.insertText', {text:"'); $initial = [Console]::WindowWidth"});
    await terminal.press('Enter');
    assert.equal(await result(join(workspace,'terminal-ime.txt')), '你好');

    await tabs.first().press('Shift+F10');
    await page.locator('[data-menu-action=split]').click();
    await page.locator('#rsi-inspector-secondary .rsi-terminal-view[data-read-only=false]').waitFor();
    const divider = page.locator('.rsi-dock-split-divider');
    await divider.press('End');
    await page.locator('.rsi-dock-split-divider[aria-valuenow="80"]').waitFor();
    const close = page.locator('#rsi-inspector-secondary-selected [data-action="close-terminal"]');
    assert(await close.evaluate(button => {
      const r = button.getBoundingClientRect();
      return button.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
    }));
    await terminal.click();
    await page.keyboard.press('Control+f');
    await page.locator('#rsi-inspector-content .rsi-terminal-search input').press('Escape');
    assert(await terminal.locator('.rsi-term-ime').evaluate(field => document.activeElement === field));
    await session.send('Input.insertText', {
      text:'[IO.File]::WriteAllText((Join-Path $PWD "terminal-size.txt"), "$initial $([Console]::WindowWidth)")',
    });
    await page.keyboard.press('Enter');
    const columns = (await result(join(workspace,'terminal-size.txt'))).split(' ').map(Number);
    assert(columns[0] > columns[1] && columns[1] > 0, JSON.stringify(columns));
    await page.screenshot({path:join(report,'terminal-split.png')});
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
    await writeFile(join(report, 'ime.json'), JSON.stringify({shell, columns, composer, mentions:50, lines:14},null,2));
  } catch (error) {
    await page.screenshot({path:join(report, 'ime-error.png')});
    throw error;
  } finally {
    await session.detach();
  }
}
