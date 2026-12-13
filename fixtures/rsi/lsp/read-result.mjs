export async function readLanguageResult({expect, previous = []}) {
  const dialog = document.querySelector('.rsi-service-extensions[open]');
  const deadline = performance.now() + 25_000;
  do {
    const form = dialog.querySelector('fieldset');
    if (form.hidden) throw new Error(dialog.querySelector('[role=status]').textContent);
    if (!form.disabled) {
      const buttons = [...form.querySelectorAll('button:enabled')];
      const repeat = buttons.find(b => b.textContent === 'Repeat query');
      const locations = buttons.map(b => b.textContent).filter(label => label.startsWith('Open '));
      const text = [...form.querySelectorAll('.rsi-surface-text')].map(p => p.textContent);
      const failure = text.find(t => t.startsWith('Language read failed:'));
      const source = form.querySelector('pre')?.textContent;
      if (expect === 'rejected') {
        if (failure === 'Language read failed: language query exceeds its limit') return {failureText:failure};
        throw new Error('Repeat query did not reject the oversized document');
      }
      if (failure && failure !== 'Language read failed: language server rejected request (code -32801)') {
        throw new Error(failure);
      }
      if (expect === 'definition' && locations.includes('Open src/main.rs:2 (UTF-16 column 12)')) return {locations};
      if (expect === 'source' && source?.startsWith('pub struct Bird;')) {
        return {location:form.querySelector('.rsi-surface-field-value').textContent, source};
      }
      if (expect === 'hover' && source?.includes('Bird')) return {hover:source};
      if (expect === 'references' && locations.length === 16 && new Set(locations).size === 16 &&
          !locations.some(label => previous.includes(label))) return {locations};
      if (!previous.length && repeat && (failure || text.some(t => t.startsWith('No locations reported.') ||
          t === 'No hover reported.'))) {
        repeat.click();
      } else {
        throw new Error('Unexpected ' + expect + ' result, ' + locations.length + ' locations');
      }
    }
    await new Promise(resolve => setTimeout(resolve, 80));
  } while (performance.now() < deadline);
  throw new Error('Timed out indexing for ' + expect);
}
