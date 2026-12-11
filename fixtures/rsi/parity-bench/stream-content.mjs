// This corpus uses headings, paragraphs, bullets, one TypeScript fence and a bold closing label.
export async function matchesStreamContent(reply, markdown) {
  const expectedCode = markdown.match(/^```ts\n([\s\S]+?)\n```$/m)?.[1];
  const expectedText = markdown.replace(/^```(?:ts)?$/gm, '').replace(/^(?:#{1,6}|-) /gm, '').replaceAll('**', '');
  const { text, code } = await reply.evaluate(root => {
    const selector = 'h1,h2,h3,h4,h5,h6,p,li,pre';
    const blocks = Array.from(root.querySelectorAll(selector)).filter(block => {
      const ancestor = block.parentElement.closest(selector);
      return block.checkVisibility({ visibilityProperty: true })
        && (!ancestor || ancestor === root || !root.contains(ancestor));
    });
    return {
      text: blocks.map(block => block.innerText).join('\n'),
      code: blocks.filter(block => block.tagName === 'PRE').map(block => block.innerText.replace(/\n$/, '')),
    };
  });
  const prose = value => value.trim().replace(/\s+/g, ' ');
  return code.length === 1 && code[0] === expectedCode && prose(text) === prose(expectedText);
}
