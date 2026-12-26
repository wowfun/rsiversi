import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { isDeepStrictEqual } from 'node:util';
import { startService, reviewedToolReply } from '../web-product/service.mjs';
import { messagesProvider } from './messages-provider.mjs';
import { png } from '../web-product/png.mjs';
import { finishFixture } from '../web-product/cleanup.mjs';
import {
  chooseConversationAction,
  connectWithLocalLaunch,
  launchBrowserOptions,
  protocols,
  fixtureDefaultWorkspace,
  readCallerIdentity,
  rsiApi,
  waitForWorkbench,
} from '../web-product/workbench-browser.mjs';
import { sendReferenceSeed } from './idle-workbench.mjs';
import { configureReferenceWorkspace, launchShell } from './shell-process.mjs';
import { observeBrowserOperations, startCollector } from './browser-operations.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const { strToU8, zipSync, zlibSync } = createRequire(new URL('../../../apps/web/package.json', import.meta.url))('fflate');

const officeArchive = entries => zipSync(entries, { mtime: new Date(2000, 0, 1) });

const [product, home, reference, binary, assets, report] = process.argv.slice(2);
const ceremonyOnly = process.argv.includes('--ceremony');
const collector = ceremonyOnly ? await startCollector(product) : null;
const captureScreenshots = process.argv.includes('--screenshots');

const WARMUP = 1;
const SAMPLES = 5;
const ROUNDS = WARMUP + SAMPLES;
const CARD_AFTER = 'after · 界\n';
const DIFF_SENTINEL = 'DIFF_VERIFIED_MARKER';

/* ---------- Deterministic Multi-Format Corpus Builders ---------- */

function pdfCells(roundIdx, p, r) {
  const base = (p + 1) * 100 + r * 3 + roundIdx;
  return [
    `R${String(r + 1).padStart(2, '0')}`,
    `sys-${p + 1}-${r + 1}`,
    `${base}ms`,
    `${base + 9}ms`,
    `${base + 21}ms`,
    `${(r * 1.3).toFixed(1)}%`,
    `${base * 4}KB`,
    `g${r % 12}`,
    `q=${base % 97}`,
    `OK-R${roundIdx}`,
  ];
}

function buildSamplePdf(roundIdx, pageCount = 900) {
  const chunks = [];
  const offsets = [0];
  let len = 0;
  const push = data => {
    const bytes = typeof data === 'string' ? strToU8(data) : data;
    chunks.push(bytes);
    len += bytes.byteLength;
  };
  const addObj = (id, body) => {
    offsets[id] = len;
    push(`${id} 0 obj\n`);
    push(body);
    push('\nendobj\n');
  };

  push('%PDF-1.4\n');
  const cmapSrc = [
    '/CIDInit /ProcSet findresource begin',
    '12 dict begin begincmap',
    '/CMapName /Custom-UTF16 def /CMapType 2 def',
    '1 begincodespacerange <20> <7E> endcodespacerange',
    '1 beginbfrange <20> <7E> <0020> endbfrange',
    'endcmap CMapName currentdict /CMap defineresource pop end end',
  ].join('\n');
  const cmapComp = zlibSync(strToU8(cmapSrc));
  const pageIds = Array.from({ length: pageCount }, (_, i) => 6 + i * 2);
  addObj(1, '<< /Type /Catalog /Pages 2 0 R >>');
  addObj(
    2,
    `<< /Type /Pages /MediaBox [0 0 612 792] /Kids [${pageIds.map(id => `${id} 0 R`).join(' ')}] /Count ${pageCount} >>`,
  );
  addObj(3, '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 5 0 R >>');
  addObj(4, '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /ToUnicode 5 0 R >>');
  offsets[5] = len;
  push(`5 0 obj\n<< /Length ${cmapComp.byteLength} /Filter /FlateDecode >>\nstream\n`);
  push(cmapComp);
  push('\nendstream\nendobj\n');

  for (let p = 0; p < pageCount; p++) {
    const pageId = 6 + p * 2;
    const contentId = pageId + 1;
    let ops;
    if (p < 3) {
      ops = [
        '0.93 0.96 0.99 rg 24 750 564 24 re f',
        `0 0 0 rg BT /F2 10.5 Tf 32 758 Td (PDF_BENCH_ROUND_${roundIdx}_PAGE_${p + 1} Engineering Telemetry & Architecture Manual) Tj ET`,
      ];
      for (let b = 0; b < 120; b++) {
        const bx = 26 + b * 4.65;
        const bh = 10 + ((b * 19 + p * 11 + roundIdx) % 38);
        ops.push(`0.20 0.44 0.78 rg ${bx.toFixed(1)} 696 3.2 ${bh} re f`);
        const bh2 = 8 + ((b * 13 + 7) % 28);
        ops.push(`0.14 0.62 0.45 rg ${(bx + 1.2).toFixed(1)} 696 2.0 ${bh2} re f`);
      }
      const colX = [26, 62, 134, 188, 242, 296, 350, 404, 462, 524];
      for (let r = 0; r < 72; r++) {
        const y = 682 - r * 9.0;
        if (r % 2 === 1) {
          ops.push(`0.97 0.98 0.99 rg 24 ${(y - 1.8).toFixed(1)} 564 8.6 re f`);
        }
        ops.push(`0.85 0.88 0.92 RG 0.3 w 24 ${(y - 1.8).toFixed(1)} m 588 ${(y - 1.8).toFixed(1)} l S`);
        const cells = pdfCells(roundIdx, p, r);
        for (let c = 0; c < 10; c++) {
          ops.push(`0.12 0.14 0.18 rg BT /F1 6.2 Tf ${colX[c]} ${y.toFixed(1)} Td (${cells[c]}) Tj ET`);
        }
      }
    } else {
      ops = [
        `0 0 0 rg BT /F2 10 Tf 32 758 Td (PDF_BENCH_ROUND_${roundIdx}_PAGE_${p + 1} Appendix Clause) Tj ET`,
      ];
    }
    const compressed = zlibSync(strToU8(ops.join('\n')));
    addObj(
      pageId,
      `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents ${contentId} 0 R >>`,
    );
    offsets[contentId] = len;
    push(`${contentId} 0 obj\n<< /Length ${compressed.byteLength} /Filter /FlateDecode >>\nstream\n`);
    push(compressed);
    push('\nendstream\nendobj\n');
  }

  const xrefOff = len;
  const count = offsets.length;
  push(`xref\n0 ${count}\n0000000000 65535 f \n`);
  for (let i = 1; i < count; i++) {
    push(`${String(offsets[i]).padStart(10, '0')} 00000 n \n`);
  }
  push(`trailer\n<< /Size ${count} /Root 1 0 R >>\nstartxref\n${xrefOff}\n%%EOF\n`);

  const out = new Uint8Array(len);
  let pos = 0;
  for (const part of chunks) {
    out.set(part, pos);
    pos += part.byteLength;
  }
  return out;
}

function workbook(round) {
  const metrics = [
    ['Metric', 'Region', 'Q1', 'Q2', 'Q3', 'Q4', 'Total', 'Delta', 'Owner', 'Notes'],
    [`XLSX_ROUND_${round}`, 'Core', 110, 120, 130, 140, 500, 12.5, 'Bench', 'Cached formula check'],
  ];
  for (let r = 3; r <= 300; r++) {
    const base = r * 3 + round;
    metrics.push([
      `KPI-${String(r).padStart(3, '0')}`, r % 2 === 0 ? 'North' : 'South',
      base, base + 4, base + 9, base + 15, base * 4 + 28, (r % 17) * 0.5, `Team-${r % 5}`, `Sample row ${r}`,
    ]);
  }
  return [metrics, [['Archive', 'Round'], ['Snapshot', round]]];
}

function sheetXml(rows, metrics) {
  return rows.map((row, r) => {
    const cells = row.map((value, c) => {
      const ref = String.fromCharCode(65 + c) + (r + 1);
      const style = !r || (metrics && (ref === 'A2' || ref === 'G2')) ? ' s="1"' : '';
      const start = `<c r="${ref}"${style}`;
      if (typeof value === 'string') return `${start} t="inlineStr"><is><t>${value}</t></is></c>`;
      const formula = ref === 'G2' ? '<f>SUM(C2:F2)</f>' : '';
      return `${start}>${formula}<v>${value}</v></c>`;
    });
    return `<row r="${r + 1}">${cells.join('')}</row>`;
  }).join('');
}

function buildSampleXlsx(roundIdx) {
  const main = 'http://schemas.openxmlformats.org/spreadsheetml/2006/main';
  const rel = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships';
  const [metrics, archive] = workbook(roundIdx);
  return officeArchive({
    '[Content_Types].xml': strToU8(
      '<?xml version="1.0" encoding="UTF-8"?>' +
        '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">' +
        '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>' +
        '<Default Extension="xml" ContentType="application/xml"/>' +
        '<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>' +
        '<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>' +
        '<Override PartName="/xl/worksheets/sheet2.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>' +
        '<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>' +
        '</Types>',
    ),
    '_rels/.rels': strToU8(
      '<?xml version="1.0" encoding="UTF-8"?>' +
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">' +
        `<Relationship Id="rId1" Type="${rel}/officeDocument" Target="xl/workbook.xml"/>` +
        '</Relationships>',
    ),
    'xl/workbook.xml': strToU8(
      `<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="${main}" xmlns:r="${rel}"><sheets>` +
        '<sheet name="Metrics" sheetId="1" r:id="rId1"/>' +
        '<sheet name="Archive" sheetId="2" r:id="rId2"/>' +
        '</sheets></workbook>',
    ),
    'xl/_rels/workbook.xml.rels': strToU8(
      '<?xml version="1.0" encoding="UTF-8"?>' +
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">' +
        `<Relationship Id="rId1" Type="${rel}/worksheet" Target="worksheets/sheet1.xml"/>` +
        `<Relationship Id="rId2" Type="${rel}/worksheet" Target="worksheets/sheet2.xml"/>` +
        `<Relationship Id="rId3" Type="${rel}/styles" Target="styles.xml"/>` +
        '</Relationships>',
    ),
    'xl/styles.xml': strToU8(
      `<?xml version="1.0" encoding="UTF-8"?><styleSheet xmlns="${main}">` +
        '<fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts>' +
        '<fills count="3"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill>' +
        '<fill><patternFill patternType="solid"><fgColor rgb="FFE8F1FF"/></patternFill></fill></fills>' +
        '<borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>' +
        '<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>' +
        '<cellXfs count="2">' +
        '<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>' +
        '<xf numFmtId="0" fontId="1" fillId="2" borderId="0" xfId="0" applyFont="1" applyFill="1"/>' +
        '</cellXfs></styleSheet>',
    ),
    'xl/worksheets/sheet1.xml': strToU8(
      `<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="${main}"><sheetFormatPr defaultRowHeight="15"/><sheetData>${sheetXml(metrics, true)}</sheetData></worksheet>`,
    ),
    'xl/worksheets/sheet2.xml': strToU8(
      `<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="${main}"><sheetFormatPr defaultRowHeight="15"/><sheetData>${sheetXml(archive, false)}</sheetData></worksheet>`,
    ),
  });
}

function buildSampleDocx(roundIdx) {
  const w = 'http://schemas.openxmlformats.org/wordprocessingml/2006/main';
  const rel = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships';
  const parts = [];
  for (let page = 1; page <= 6; page++) {
    if (page > 1) parts.push('<w:p><w:r><w:br w:type="page"/></w:r></w:p>');
    parts.push(
      `<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Specification Section ${page} — DOCX_ROUND_${roundIdx}</w:t></w:r></w:p>`,
    );
    parts.push(
      `<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Summary: </w:t></w:r>` +
        `<w:r><w:rPr><w:i/><w:color w:val="1D4ED8"/></w:rPr><w:t>Deterministic multi-page document fixture for round ${roundIdx}, page ${page}.</w:t></w:r></w:p>`,
    );
    for (let item = 1; item <= 4; item++) {
      parts.push(
        `<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr>` +
          `<w:r><w:t>Requirement ${page}.${item}: verify zero-copy parsing and paginated viewport layout.</w:t></w:r></w:p>`,
      );
    }
    if (page === 1) {
      const tblRows = [
        `<w:tr><w:tc><w:p><w:r><w:t>Component</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Target</w:t></w:r></w:p></w:tc>` +
          `<w:tc><w:p><w:r><w:t>Budget</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Status</w:t></w:r></w:p></w:tc></w:tr>`,
      ];
      for (let r = 1; r <= 12; r++) {
        tblRows.push(
          `<w:tr><w:tc><w:p><w:r><w:t>Module-${r}</w:t></w:r></w:p></w:tc>` +
            `<w:tc><w:p><w:r><w:t>10x</w:t></w:r></w:p></w:tc>` +
            `<w:tc><w:p><w:r><w:t>${r * 12} KB</w:t></w:r></w:p></w:tc>` +
            `<w:tc><w:p><w:r><w:t>PASS</w:t></w:r></w:p></w:tc></w:tr>`,
        );
      }
      parts.push(`<w:tbl>${tblRows.join('')}</w:tbl>`);
    }
  }
  return officeArchive({
    '[Content_Types].xml': strToU8(
      '<?xml version="1.0" encoding="UTF-8"?>' +
        '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">' +
        '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>' +
        '<Default Extension="xml" ContentType="application/xml"/>' +
        '<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>' +
        '<Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>' +
        '</Types>',
    ),
    '_rels/.rels': strToU8(
      '<?xml version="1.0" encoding="UTF-8"?>' +
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">' +
        `<Relationship Id="rId1" Type="${rel}/officeDocument" Target="word/document.xml"/>` +
        '</Relationships>',
    ),
    'word/_rels/document.xml.rels': strToU8(
      '<?xml version="1.0" encoding="UTF-8"?>' +
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">' +
        `<Relationship Id="rId1" Type="${rel}/styles" Target="styles.xml"/>` +
        '</Relationships>',
    ),
    'word/styles.xml': strToU8(
      `<?xml version="1.0" encoding="UTF-8"?><w:styles xmlns:w="${w}">` +
        '<w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="Heading 1"/></w:style>' +
        '<w:style w:type="paragraph" w:styleId="Heading2"><w:name w:val="Heading 2"/></w:style>' +
        '</w:styles>',
    ),
    'word/document.xml': strToU8(
      `<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="${w}"><w:body>${parts.join('')}</w:body></w:document>`,
    ),
  });
}

function buildSampleMarkdown(roundIdx) {
  const lines = [
    '---',
    `title: Architecture Guide ${roundIdx}`,
    'owner: Platform Engineering',
    'status: verified',
    `round: ${roundIdx}`,
    '---',
    '',
    `# Architecture Guide — MD_ROUND_${roundIdx}`,
    '',
    `This specification defines bounded preview pipelines for round \`${roundIdx}\`.`,
    '',
    '```ts',
    `export const MD_SPEC_TAG = "MD_ROUND_${roundIdx}";`,
    'export function checkBound(bytes: number, limit = 8 * 1024 * 1024): boolean {',
    '  return bytes > 0 && bytes <= limit;',
    '}',
    '```',
    '',
    '```rust',
    `pub fn verify_round_${roundIdx}(pages: usize) -> bool {`,
    '    pages > 0 && pages <= 400',
    '}',
    '```',
    '',
    '```json',
    `{ "round": ${roundIdx}, "sandbox": "allow-scripts", "deterministic": true }`,
    '```',
    '',
  ];
  for (let s = 1; s <= 160; s++) {
    const lang = s % 3 === 1 ? 'ts' : s % 3 === 2 ? 'rust' : 'json';
    lines.push(
      `## Section ${s}: Pipeline Guarantees`,
      '',
      `> Bounded parsing ensures **constant memory** and *predictable* rendering across section ${s}.`,
      '',
      '| Stage | Input Bound | Output Format | Guarantee |',
      '| --- | --- | --- | --- |',
      `| Decode ${s} | 8 MiB | Structured AST | Deterministic |`,
      `| Render ${s} | 48 rows | Semantic DOM | Accessible |`,
      `| Cleanup ${s} | 0 leaks | Revoked Blob | Immediate |`,
      '',
      `- Validate UTF-8 boundaries in stage ${s}`,
      `- Avoid unnecessary serialization overhead in stage ${s}`,
      `- Preserve exact copy text for code block ${s}`,
      '',
    );
    if (lang === 'ts') {
      lines.push(
        '```ts',
        `export function verifyStage_${s}(input: number, tag = "MD_ROUND_${roundIdx}"): number {`,
        `  const factor = ${s} * 16;`,
        '  if (input < 0) return 0;',
        '  return input + factor + tag.length;',
        '}',
        '```',
        '',
      );
    } else if (lang === 'rust') {
      lines.push(
        '```rust',
        `pub fn stage_budget_${s}(bytes: usize) -> usize {`,
        `    bytes.saturating_add(${s} * 64)`,
        '}',
        '```',
        '',
      );
    } else {
      lines.push(
        '```json',
        `{ "section": ${s}, "round": ${roundIdx}, "bounded": true }`,
        '```',
        '',
      );
    }
  }
  return lines.join('\n');
}

function buildSampleCode(roundIdx) {
  const lines = [
    `// Deterministic TypeScript engine benchmark fixture — CODE_ROUND_${roundIdx}`,
    `export const BENCH_ROUND_TAG = "CODE_ROUND_${roundIdx}";`,
    '',
    'export interface PipelineMetrics {',
    '  readonly id: string;',
    '  readonly latencyMs: number;',
    '  readonly bytesProcessed: number;',
    '  readonly checksum: number;',
    '}',
    '',
  ];
  for (let k = 1; k <= 120; k++) {
    lines.push(
      `export class StageWorker_${k} {`,
      `  private readonly label = "worker-${k}-r${roundIdx}";`,
      `  public compute(values: readonly number[], seed = ${k * 17}): PipelineMetrics {`,
      '    let sum = seed;',
      '    for (let i = 0; i < values.length; i++) {',
      '      const sample = values[i] ?? 0;',
      `      sum = (sum + sample * ${(k % 9) + 1}) % 1000003;`,
      '    }',
      '    return { id: this.label, latencyMs: sum / 1000, bytesProcessed: values.length * 8, checksum: sum };',
      '  }',
      '}',
      '',
    );
  }
  return lines.join('\n');
}

function buildDiffBaseSource() {
  const lines = [
    '// Deterministic Git diff benchmark target (1,500 lines)',
    'export interface DiffRecord {',
    '  readonly key: string;',
    '  readonly weight: number;',
    '  readonly active: boolean;',
    '}',
    '',
  ];
  for (let b = 0; b < 75; b++) {
    lines.push(
      `export function evaluateBlock_${b}(input: number): DiffRecord {`,
      `  const baseWeight = ${b * 10 + 1};`,
      `  const label = "block-v1-${b}";`,
      `  const adjusted = input + baseWeight * 2;`,
      `  const threshold = ${b * 5 + 100};`,
      `  const ratio = adjusted / Math.max(1, threshold);`,
      `  const active = ratio >= 0.5 && input > 0;`,
      '  if (!active) {',
      `    return { key: label + "-idle", weight: baseWeight, active: false };`,
      '  }',
      '  let acc = 0;',
      '  for (let step = 0; step < 8; step++) {',
      `    acc += (step + ${b}) * 3;`,
      '  }',
      '  const normalized = Math.round((acc + adjusted) * 10) / 10;',
      '  const tag = `${label}:${normalized}`;',
      '  const clamped = Math.min(9999, Math.max(0, normalized));',
      '  return { key: tag, weight: clamped, active: true };',
      '}',
      '',
    );
  }
  return lines.join('\n');
}

function buildDiffMutatedSource() {
  const lines = [
    '// Deterministic Git diff benchmark target (mutated across 25 hunks)',
    'export interface DiffRecord {',
    '  readonly key: string;',
    '  readonly weight: number;',
    '  readonly active: boolean;',
    '  readonly revision?: number;',
    '}',
    `export const DIFF_SENTINEL = "${DIFF_SENTINEL}";`,
    '',
  ];
  for (let b = 0; b < 75; b++) {
    const mutated = b % 3 === 0;
    if (!mutated) {
      lines.push(
        `export function evaluateBlock_${b}(input: number): DiffRecord {`,
        `  const baseWeight = ${b * 10 + 1};`,
        `  const label = "block-v1-${b}";`,
        `  const adjusted = input + baseWeight * 2;`,
        `  const threshold = ${b * 5 + 100};`,
        `  const ratio = adjusted / Math.max(1, threshold);`,
        `  const active = ratio >= 0.5 && input > 0;`,
        '  if (!active) {',
        `    return { key: label + "-idle", weight: baseWeight, active: false };`,
        '  }',
        '  let acc = 0;',
        '  for (let step = 0; step < 8; step++) {',
        `    acc += (step + ${b}) * 3;`,
        '  }',
        '  const normalized = Math.round((acc + adjusted) * 10) / 10;',
        '  const tag = `${label}:${normalized}`;',
        '  const clamped = Math.min(9999, Math.max(0, normalized));',
        '  return { key: tag, weight: clamped, active: true };',
        '}',
        '',
      );
    } else {
      lines.push(
        `export function evaluateBlock_${b}(input: number, revision = 2): DiffRecord {`,
        `  const baseWeight = ${b * 12 + 3};`,
        `  const label = "block-v2-${b}";`,
        `  const adjusted = input * 2 + baseWeight * 3;`,
        `  const threshold = ${b * 6 + 120};`,
        `  const ratio = adjusted / Math.max(1, threshold);`,
        `  const active = ratio >= 0.75 && input >= 0;`,
        '  if (!active) {',
        `    return { key: label + "-paused", weight: baseWeight, active: false, revision };`,
        '  }',
        '  let acc = revision;',
        '  for (let step = 0; step < 12; step++) {',
        `    acc += (step + ${b}) * 5;`,
        '  }',
        '  const normalized = Math.round((acc + adjusted) * 100) / 100;',
        '  const tag = `${label}@${revision}:${normalized}`;',
        '  const clamped = Math.min(99999, Math.max(1, normalized));',
        '  return { key: tag, weight: clamped, active: true, revision };',
        '}',
        '',
      );
    }
  }
  return lines.join('\n');
}

function runGit(workspace, args) {
  execFileSync('git', args, {
    cwd: workspace,
    stdio: 'pipe',
    env: {
      ...process.env,
      GIT_AUTHOR_NAME: 'Bench',
      GIT_AUTHOR_EMAIL: 'bench@example.invalid',
      GIT_COMMITTER_NAME: 'Bench',
      GIT_COMMITTER_EMAIL: 'bench@example.invalid',
    },
  });
}


function buildSamplePptx(round) {
  const ppt = 'http://schemas.openxmlformats.org/presentationml/2006/main';
  const drawing = 'http://schemas.openxmlformats.org/drawingml/2006/main';
  const rel = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships';
  const relationships = 'http://schemas.openxmlformats.org/package/2006/relationships';
  const slides = [1, 2];
  const parts = {
    '[Content_Types].xml': strToU8(
      '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">' +
      '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>' +
      '<Default Extension="xml" ContentType="application/xml"/>' +
      '<Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/>' +
      slides.map(n => `<Override PartName="/ppt/slides/slide${n}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>`).join('') +
      '</Types>',
    ),
    '_rels/.rels': strToU8(`<Relationships xmlns="${relationships}"><Relationship Id="rId1" Type="${rel}/officeDocument" Target="ppt/presentation.xml"/></Relationships>`),
    'ppt/presentation.xml': strToU8(
      `<p:presentation xmlns:p="${ppt}" xmlns:r="${rel}"><p:sldIdLst>` +
      slides.map(n => `<p:sldId id="${255 + n}" r:id="rId${n}"/>`).join('') +
      '</p:sldIdLst><p:sldSz cx="12192000" cy="6858000"/><p:notesSz cx="6858000" cy="9144000"/></p:presentation>',
    ),
    'ppt/_rels/presentation.xml.rels': strToU8(
      `<Relationships xmlns="${relationships}">` +
      slides.map(n => `<Relationship Id="rId${n}" Type="${rel}/slide" Target="slides/slide${n}.xml"/>`).join('') +
      '</Relationships>',
    ),
  };
  for (const n of slides) {
    parts[`ppt/slides/slide${n}.xml`] = strToU8(
      `<p:sld xmlns:p="${ppt}" xmlns:a="${drawing}"><p:cSld><p:spTree>` +
      '<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>' +
      '<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr>' +
      '<p:spPr><a:xfrm><a:off x="600000" y="800000"/><a:ext cx="10000000" cy="1600000"/></a:xfrm>' +
      '<a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/>' +
      `<a:p><a:r><a:rPr sz="2400"/><a:t>PPTX_ROUND_${round}_SLIDE_${n}</a:t></a:r></a:p>` +
      '</p:txBody></p:sp></p:spTree></p:cSld></p:sld>',
    );
  }
  return officeArchive(parts);
}

const imageColor = round => [20 + round, 117, 156, 255];
const formatSpecs = [
  { mode: 'pdf', file: i => `report-${i}.pdf`, build: buildSamplePdf, arg: i => `PDF_BENCH_ROUND_${i}_PAGE_1` },
  { mode: 'xlsx', file: i => `metrics-${i}.xlsx`, build: buildSampleXlsx, arg: () => 'Metric' },
  {
    mode: 'csv', file: i => `region-${i}.csv`,
    build: i => `"CSV_ROUND_${i}, North",Amount\r\nSummary,${420 + i}\r\n`,
    arg: i => `CSV_ROUND_${i}, North`,
  },
  { mode: 'docx', file: i => `spec-${i}.docx`, build: buildSampleDocx, arg: i => `DOCX_ROUND_${i}` },
  { mode: 'pptx', file: i => `slides-${i}.pptx`, build: buildSamplePptx, arg: i => `PPTX_ROUND_${i}_SLIDE_1` },
  { mode: 'markdown', file: i => `guide-${i}.md`, build: buildSampleMarkdown, arg: i => `MD_ROUND_${i}` },
  { mode: 'code', file: i => `engine-${i}.ts`, build: buildSampleCode, arg: i => `CODE_ROUND_${i}` },
  {
    mode: 'html', file: i => `summary-${i}.html`,
    build: i => `<!doctype html><h1>HTML_ROUND_${i}</h1><table><tr><td>Local report ${i}</td></tr></table>`,
    arg: i => `HTML_ROUND_${i}`,
  },
  { mode: 'png', file: i => `tile-${i}.png`, build: i => png(96, 54, imageColor(i)), arg: imageColor },
];

function previewMeasurements() {
  const modes = ['unified_diff', 'split_diff', ...formatSpecs.map(spec => spec.mode)];
  return {
    first_view_ms: { unified_diff: [], split_diff: [] },
    diff_rows: {},
    diff_pages: {},
    samples_ms: Object.fromEntries(modes.map(mode => [mode, []])),
    floor_samples_ms: Object.fromEntries(modes.map(mode => [mode, []])),
    work_equivalent: Object.fromEntries(modes.map(mode => [mode, true])),
  };
}

async function setupNativeLiveFloors(page) {
  const { deviceId, host_epoch } = await readCallerIdentity(page);
  const sessionId = await page.locator('.rsi-session-item[data-session-id]').first().getAttribute('data-session-id');
  assert(sessionId, 'active native session id must exist for live floor');
  const filesProto = `${protocols.files.name}/${protocols.files.version}`;
  await page.evaluate(async ({ subprotocol, sessionId, filesProto }) => {
    const panelEl = document.querySelector('.rsi-file-preview');
    const toolbarEl = panelEl.querySelector('header');
    const layoutEl = panelEl.querySelector('.rsi-file-layout');
    const navigatorEl = document.getElementById('rsi-file-navigator');
    const viewerEl = panelEl.querySelector('.rsi-file-viewer');
    const listEl = navigatorEl.querySelector('ul.rsi-file-list') || navigatorEl;
    const li = document.createElement('li');
    li.hidden = true;
    const row = document.createElement('div');
    row.className = 'rsi-file-row';
    const btn = document.createElement('button');
    btn.id = '__rsi-live-floor-open';
    btn.type = 'button';
    btn.className = 'rsi-btn-ghost rsi-file-entry-btn';
    btn.textContent = 'z-floor-target';
    row.append(btn);
    li.append(row);
    listEl.append(li);

    const closeBtn = document.createElement('button');
    closeBtn.id = '__rsi-live-floor-close';
    closeBtn.type = 'button';
    closeBtn.className = 'rsi-btn-ghost';
    closeBtn.textContent = '×';
    closeBtn.hidden = true;
    toolbarEl.append(closeBtn);

    const boxEl = document.createElement('div');
    boxEl.id = '__rsi-live-floor-box';
    boxEl.hidden = true;
    const frameEl = document.createElement('iframe');
    frameEl.id = '__rsi-live-floor-frame';
    frameEl.setAttribute('sandbox', 'allow-scripts');
    frameEl.hidden = true;
    frameEl.style.cssText = 'width:100%;height:100%;border:0';
    const frameLoaded = new Promise(resolve => frameEl.addEventListener('load', resolve, { once: true }));
    frameEl.src = '/preview-local.html';
    viewerEl.append(boxEl, frameEl);
    await frameLoaded;

    const wsProto = location.protocol === 'https:' ? 'wss:' : 'ws:';
    const ws = new WebSocket(`${wsProto}//${location.host}/api/v2/mux`, [subprotocol]);
    ws.binaryType = 'arraybuffer';
    let nextId = 1;
    const calls = new Map();
    const streams = new Map();
    const pendingBin = new Map();
    ws.onmessage = ev => {
      if (typeof ev.data === 'string') {
        const nl = ev.data.indexOf('\n');
        if (nl < 4) return;
        const head = ev.data.slice(0, nl);
        const body = ev.data.slice(nl + 1);
        const kind = Number.parseInt(head.slice(0, 2), 16);
        const rest = head.slice(3);
        const colon = rest.indexOf(':');
        const muxId = Number(colon === -1 ? rest : rest.slice(0, colon));
        const binLen = colon === -1 ? 0 : Number(rest.slice(colon + 1));
        if (kind === 0x85) {
          const st = streams.get(muxId);
          if (st) {
            const parsed = JSON.parse(body);
            if (parsed.type === 'ready') st.resolve(parsed.version);
          }
          return;
        }
        if (kind === 0x81) {
          if (binLen > 0) pendingBin.set(muxId, { jsonText: body, chunks: [], remaining: binLen });
          else {
            const c = calls.get(muxId);
            if (c) { calls.delete(muxId); c.resolve(new Uint8Array(0)); }
          }
        }
      } else if (ev.data instanceof ArrayBuffer) {
        const bytes = new Uint8Array(ev.data);
        if (bytes.byteLength >= 5 && bytes[0] === 0x8a) {
          const muxId = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength).getUint32(1, false);
          const entry = pendingBin.get(muxId);
          if (!entry) return;
          const slice = bytes.slice(5);
          entry.chunks.push(slice);
          entry.remaining -= slice.byteLength;
          if (entry.remaining <= 0) {
            pendingBin.delete(muxId);
            const total = entry.chunks.reduce((acc, c) => acc + c.byteLength, 0);
            const merged = new Uint8Array(total);
            let off = 0;
            for (const c of entry.chunks) { merged.set(c, off); off += c.byteLength; }
            const done = calls.get(muxId);
            if (done) { calls.delete(muxId); done.resolve(merged); }
          }
        }
      }
    };
    await new Promise((resolve, reject) => { ws.onopen = resolve; ws.onerror = reject; });

    const toHex = str => Array.from(new TextEncoder().encode(str), b => b.toString(16).padStart(2, '0')).join('');
    const openWatch = relPath => {
      const id = nextId++;
      let resolveReady;
      const ready = new Promise(r => { resolveReady = r; });
      streams.set(id, { resolve: resolveReady });
      ws.send(`01:${id}:/api/v2/${filesProto}/files/watch/2/stream\n${JSON.stringify({ target: sessionId, input: { path: relPath, scope: 'entry' } })}`);
      return {
        ready,
        stop() {
          if (streams.delete(id)) ws.send(`07:${id}\n`);
        },
      };
    };
    const callRead = (endpoint, relPath) => new Promise(resolve => {
      const id = nextId++;
      calls.set(id, { resolve });
      ws.send(`01:${id}:/api/v2/${filesProto}/files/${endpoint}/read\n${JSON.stringify({ target: sessionId, input: toHex(relPath) })}`);
    });

    let activeWatch = null;
    let activeActionsRow = null;
    closeBtn.addEventListener('click', () => {
      activeWatch?.stop();
      activeWatch = null;
      activeActionsRow?.remove();
      activeActionsRow = null;
      boxEl.replaceChildren();
      boxEl.className = '';
      boxEl.hidden = true;
      frameEl.hidden = true;
      frameEl.contentWindow?.postMessage({ type: 'reset' }, '*');
      viewerEl.hidden = true;
      toolbarEl.hidden = true;
      closeBtn.hidden = true;
      li.hidden = true;
      navigatorEl.hidden = false;
      layoutEl?.classList.toggle('is-browsing', true);
    });

    window.__armNativeLiveFloor = (kind, fileIdx, roundTag) => {
      li.hidden = false;
      closeBtn.hidden = false;
      window.__nativeLiveFloorMs = new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error(`live floor timeout: ${kind}`)), 15_000);
        btn.addEventListener('click', e => {
          e.stopPropagation();
          const t0 = window.__previewClick;
          const toggleBtn = toolbarEl.querySelector('button[aria-controls="rsi-file-navigator"]');
          const actionsRow = document.createElement('div');
          actionsRow.className = 'rsi-file-actions';
          for (let s = 0; s < 3; s++) actionsRow.append(document.createElement('div'));
          toolbarEl.after(actionsRow);
          activeActionsRow = actionsRow;
          if (kind === 'html') {
            const fname = `summary-${fileIdx}.html`;
            const tokenName = `floor-${roundTag}-${fname}`;
            const watch = openWatch(fname);
            activeWatch = watch;
            navigatorEl.hidden = true;
            layoutEl?.classList.toggle('is-browsing', false);
            toolbarEl.hidden = false;
            viewerEl.hidden = false;
            frameEl.hidden = false;
            toggleBtn?.focus({ preventScroll: true });
            const onFrame = ev => {
              if (ev.data?.__rsiPreviewFrameAt && ev.data?.name === tokenName) {
                window.removeEventListener('message', onFrame);
                clearTimeout(timer);
                resolve(ev.data.__rsiPreviewFrameAt - t0);
              }
            };
            window.addEventListener('message', onFrame);
            void Promise.all([watch.ready, callRead('document/3', fname)])
              .then(([, bytes]) => callRead('workspace-body/2', fname).then(() => bytes))
              .then(bytes => callRead('workspace-body/2', fname).then(() => bytes))
              .then(bytes => callRead('workspace-body/2', 'card.txt').then(() => bytes))
              .then(bytes => new Promise(r => setTimeout(() => setTimeout(() => r(bytes), 0), 0)))
              .then(bytes => {
                frameEl.contentWindow.postMessage(
                  { name: tokenName, mime: 'text/html', bytes, locale: 'en', theme: document.documentElement.dataset.theme },
                  '*',
                );
              }, reject);
          } else {
            const fname = `tile-${fileIdx}.png`;
            const watch = openWatch(fname);
            activeWatch = watch;
            navigatorEl.hidden = true;
            layoutEl?.classList.toggle('is-browsing', false);
            toolbarEl.hidden = false;
            viewerEl.hidden = false;
            boxEl.className = 'rsi-inline-preview';
            boxEl.hidden = false;
            toggleBtn?.focus({ preventScroll: true });
            void watch.ready
              .then(() => callRead('workspace-image/1', fname))
              .then(bytes => callRead('workspace-body/2', fname).then(() => bytes))
              .then(bytes => callRead('workspace-body/2', fname).then(() => bytes))
              .then(bytes => callRead('workspace-body/2', fname).then(() => bytes))
              .then(bytes => callRead('workspace-body/2', fname).then(() => bytes))
              .then(bytes => callRead('workspace-body/2', 'card.txt').then(() => bytes))
              .then(bytes => new Promise(r => setTimeout(() => setTimeout(() => r(bytes), 0), 0)))
              .then(bytes => {
              const url = URL.createObjectURL(new Blob([bytes], { type: 'image/png' }));
              const img = document.createElement('img');
              img.className = 'preview-image';
              img.decoding = 'sync';
              let ro;
              const done = () => {
                const rect = img.getBoundingClientRect();
                if (img.complete && img.naturalWidth > 0 && rect.width > 0 && rect.height > 0) {
                  clearTimeout(timer);
                  ro?.disconnect();
                  URL.revokeObjectURL(url);
                  resolve(performance.timeOrigin + performance.now() - t0);
                } else {
                  requestAnimationFrame(done);
                }
              };
              img.addEventListener('load', done, { once: true });
              img.src = url;
              const shell = document.createElement('div');
              shell.className = 'preview-shell';
              const bar = document.createElement('div');
              bar.className = 'preview-bar';
              for (const l of ['Fit', '−', '100%', '+', '1:1']) {
                const b = document.createElement('button');
                b.type = 'button';
                b.textContent = l;
                bar.append(b);
              }
              const stage = document.createElement('div');
              stage.className = 'img-stage';
              ro = new ResizeObserver(() => {});
              ro.observe(stage);
              stage.append(img);
              shell.append(bar, stage);
              boxEl.append(shell);
            }, reject);
          }
        }, { once: true });
      });
    };

    window.__cleanupNativeLiveFloor = () => {
      activeWatch?.stop();
      activeActionsRow?.remove();
      ws.close();
      li.remove();
      closeBtn.remove();
      boxEl.remove();
      frameEl.remove();
      viewerEl.hidden = true;
      toolbarEl.hidden = true;
      navigatorEl.hidden = false;
      delete window.__armNativeLiveFloor;
      delete window.__cleanupNativeLiveFloor;
      delete window.__nativeLiveFloorMs;
    };
  }, {
    subprotocol: `rsi-mux-v2.${deviceId}.${host_epoch}`,
    sessionId,
    filesProto,
  });

  const openFloorBtn = page.locator('#__rsi-live-floor-open');
  const closeFloorBtn = page.locator('#__rsi-live-floor-close');
  const buckets = { html: [], png: [] };
  let seq = 0;
  return {
    async sampleRound(kind, roundIdx) {
      const count = roundIdx >= WARMUP ? 11 : 1;
      const subSamples = [];
      for (let sub = 0; sub < count; sub++) {
        const tag = seq++;
        await page.evaluate(
          ({ kind, fileIdx, tag }) => window.__armNativeLiveFloor(kind, fileIdx, tag),
          { kind, fileIdx: roundIdx, tag },
        );
        await openFloorBtn.click();
        const ms = await page.evaluate(() => window.__nativeLiveFloorMs);
        subSamples.push(ms);
        await closeFloorBtn.click();
        await page.locator('#rsi-file-navigator').waitFor({ state: 'visible' });
        await page.evaluate(
          delayMs => new Promise(resolve => requestAnimationFrame(() => (delayMs ? setTimeout(resolve, delayMs) : resolve()))),
          (sub % 3) * 5,
        );
      }
      if (roundIdx >= WARMUP) {
        subSamples.sort((a, b) => a - b);
        const trimmed = subSamples.length >= 7 ? subSamples.slice(2, -2) : subSamples;
        buckets[kind].push(trimmed.reduce((acc, v) => acc + v, 0) / trimmed.length);
      }
    },
    async finish() {
      await page.evaluate(() => window.__cleanupNativeLiveFloor?.());
      return { html: buckets.html.slice(), png: buckets.png.slice() };
    },
    async cleanup() {
      await page.evaluate(() => window.__cleanupNativeLiveFloor?.()).catch(() => {});
    },
  };
}

async function collectPreviewFloorSamples(page, measurements, workspace, liveOverrides = null) {
  const { spawn } = await import('node:child_process');
  const { createHash } = await import('node:crypto');
  const { createServer } = await import('node:http');
  const { connect: connectNet } = await import('node:net');
  const { once } = await import('node:events');
  const { createInterface } = await import('node:readline');
  const { stat, unlink } = await import('node:fs/promises');
  const { tmpdir } = await import('node:os');
  const [workbenchCssBase, font300, font400, font500, iconsSvg] = await Promise.all([
    readFile(join(assets, 'assets/workbench.css')).catch(() => Buffer.from('')),
    readFile(join(assets, 'assets/montserrat-light.woff2')).catch(() => Buffer.from('')),
    readFile(join(assets, 'assets/montserrat-regular.woff2')).catch(() => Buffer.from('')),
    readFile(join(assets, 'assets/montserrat-medium.woff2')).catch(() => Buffer.from('')),
    readFile(join(assets, 'assets/icons.svg')).catch(() => Buffer.from('')),
  ]);
  const fontCss = Buffer.from(
    '\n@font-face{font-family:"FloorSans";src:url("/f300.woff2") format("woff2");font-weight:300}' +
    '@font-face{font-family:"FloorSans";src:url("/f400.woff2") format("woff2");font-weight:400}' +
    '@font-face{font-family:"FloorSans";src:url("/f500.woff2") format("woff2");font-weight:500}\n',
  );
  const workbenchCss = Buffer.concat([workbenchCssBase, fontCss]);
  const diffLines = Array.from({ length: 957 }, (_, i) => `+ diff floor line ${i}: verified patch body`).join('\n');
  const frameHtml =
    '<!doctype html><meta charset="utf-8"><body style="margin:0"><script>' +
    'addEventListener("message",ev=>{if(ev.data?.floorPing){parent.postMessage({floorPong:1},"*");return;}' +
    'if(!ev.data||!ev.data.token)return;' +
    'const {token,bytes}=ev.data;const html=typeof bytes==="string"?bytes:new TextDecoder().decode(bytes);' +
    'const parsed=new DOMParser().parseFromString(html,"text/html");' +
    'for(const el of parsed.querySelectorAll("script,iframe,object,embed,link"))el.remove();' +
    'for(const a of parsed.querySelectorAll("[href]:not([href^=\'#\'])"))a.removeAttribute("href");' +
    'const bar=document.createElement("div");for(const l of["Static safe","Preview","Source"]){const b=document.createElement("button");b.type="button";b.textContent=l;bar.append(b);}' +
    'const host=document.createElement("div");const sr=host.attachShadow({mode:"open"});sr.append(...parsed.body.childNodes);' +
    'document.body.replaceChildren(bar,host);' +
    'const h=sr.querySelector("h1");let done=false;' +
    'const check=()=>{if(done)return;if(h&&h.getBoundingClientRect().width>0){done=true;parent.postMessage({floorHtmlDone:token},"*");}else{requestAnimationFrame(check);setTimeout(check,4);}};' +
    'queueMicrotask(check);});' +
    '</script></body>';
  const navRows = Array.from(
    { length: 56 },
    (_, i) => `<li class="rsi-file-row" style="display:flex;align-items:center;gap:6px"><button type="button" class="rsi-btn-ghost"><svg width="16" height="16" viewBox="0 0 16 16"><path d="M2 2h8l4 4v8H2z"/></svg><span>entry-${i}.txt</span></button><button type="button" class="rsi-btn-ghost">⋯</button></li>`,
  ).join('');
  const txRows = Array.from(
    { length: 16 },
    (_, i) => `<article class="rsi-entry" style="padding:8px"><strong style="font-weight:500">Turn ${i}</strong><p style="font-weight:300">Preview floor transcript line ${i}</p></article>`,
  ).join('');
  const hostHtml =
    '<!doctype html><html lang="en"><head><meta charset="utf-8"><link rel="stylesheet" href="/workbench.css"></head>' +
    '<body style="margin:0;font:400 14px FloorSans,system-ui"><div class="rsi-shell" style="display:grid;grid-template-columns:260px 1fr 420px;height:100dvh">' +
    `<aside class="rsi-sidebar"><ul style="margin:0;padding:8px;list-style:none">${navRows}</ul></aside>` +
    `<main class="rsi-main"><div class="rsi-transcript" style="padding:16px">${txRows}</div></main>` +
    '<aside id="rsi-floor-inspector" class="rsi-inspector" style="display:flex;flex-direction:column;min-height:0">' +
    '<header id="rsi-floor-toolbar" style="display:flex;gap:6px;padding:6px"><strong id="rsi-floor-title">Preview</strong><button id="rsi-floor-preview-btn" type="button" class="rsi-btn">Open</button><button id="rsi-floor-toggle" type="button" class="rsi-btn-ghost">Files</button></header>' +
    `<nav id="rsi-floor-nav"><ul style="margin:0;padding:8px;list-style:none">${navRows}</ul></nav>` +
    '<div id="rsi-floor-viewer" hidden style="flex:1;min-height:0;overflow:auto">' +
    '<div id="rsi-floor-preview-box" style="width:100%;min-height:180px"></div>' +
    '<iframe id="rsi-floor-preview-iframe" sandbox="allow-scripts" src="/frame.html" style="width:100%;height:260px;border:0"></iframe>' +
    '</div></aside></div><div id="rsi-floor-svg" hidden></div></body></html>';

  const udsPath = process.platform === 'win32'
    ? `\\\\.\\pipe\\rsi-fp-floor-${process.pid}-${Date.now()}`
    : join(tmpdir(), `rsi-fp-floor-${process.pid}-${Date.now()}.sock`);
  const daemonCode = [
    'const fs=require("node:fs"),net=require("node:net"),path=require("node:path");',
    `const ws=${JSON.stringify(workspace)},sockPath=${JSON.stringify(udsPath)};`,
    'const srv=net.createServer(conn=>{',
    '  let buf="";',
    '  conn.on("data",chunk=>{',
    '    buf+=chunk.toString("utf8");',
    '    const nl=buf.indexOf("\\n");',
    '    if(nl<0)return;',
    '    const req=JSON.parse(buf.slice(0,nl));buf="";',
    '    const fname=req.f||"card.txt";',
    '    const p=path.join(ws,fname);',
    '    if(req.op==="watch"){',
    '      let w;try{w=fs.watch(p,()=>{});}catch{}',
    '      const st=fs.statSync(p);',
    '      if(w)w.close();',
    '      conn.end(Buffer.from(JSON.stringify({size:st.size,mtimeMs:st.mtimeMs,ino:st.ino})));',
    '      return;',
    '    }',
    '    conn.end(fs.readFileSync(p));',
    '  });',
    '});',
    'srv.listen(sockPath,()=>process.stdout.write("ready\\n"));',
    'setInterval(()=>{},60000);',
  ].join('');
  const floorDaemon = spawn(process.execPath, ['-e', daemonCode], { stdio: ['ignore', 'pipe', 'ignore'] });
  await once(createInterface({ input: floorDaemon.stdout }), 'line');

  const callUds = payload => new Promise((resolve, reject) => {
    const c = connectNet(udsPath);
    const chunks = [];
    c.on('connect', () => c.write(JSON.stringify(payload) + '\n'));
    c.on('data', d => chunks.push(d));
    c.on('end', () => resolve(Buffer.concat(chunks)));
    c.on('error', reject);
  });

  const wsSendFrame = (socket, buf, opcode = 2) => {
    const len = buf.length;
    let hdr;
    if (len < 126) {
      hdr = Buffer.from([0x80 | opcode, len]);
    } else if (len < 65536) {
      hdr = Buffer.alloc(4);
      hdr[0] = 0x80 | opcode;
      hdr[1] = 126;
      hdr.writeUInt16BE(len, 2);
    } else {
      hdr = Buffer.alloc(10);
      hdr[0] = 0x80 | opcode;
      hdr[1] = 127;
      hdr.writeBigUInt64BE(BigInt(len), 2);
    }
    socket.write(Buffer.concat([hdr, buf]));
  };

  const floorSockets = new Set();
  const floorServer = createServer(async (req, res) => {
    if (req.url === '/workbench.css') {
      res.writeHead(200, { 'content-type': 'text/css; charset=utf-8', 'cache-control': 'no-store' }).end(workbenchCss);
      return;
    }
    if (req.url === '/f300.woff2') { res.writeHead(200, { 'content-type': 'font/woff2' }).end(font300); return; }
    if (req.url === '/f400.woff2') { res.writeHead(200, { 'content-type': 'font/woff2' }).end(font400); return; }
    if (req.url === '/f500.woff2') { res.writeHead(200, { 'content-type': 'font/woff2' }).end(font500); return; }
    if (req.url === '/icons.svg') { res.writeHead(200, { 'content-type': 'image/svg+xml' }).end(iconsSvg); return; }
    if (req.url === '/ping') { res.writeHead(200, { 'content-type': 'text/plain', 'cache-control': 'no-store' }).end('1'); return; }
    if (req.url === '/frame.html') {
      res.writeHead(200, {
        'content-type': 'text/html; charset=utf-8',
        'content-security-policy': "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'",
        'cache-control': 'no-store',
      }).end(frameHtml);
      return;
    }
    if (req.url?.startsWith('/watch')) {
      const u = new URL(req.url, 'http://127.0.0.1');
      const f = u.searchParams.get('f') || 'card.txt';
      await stat(join(workspace, f)).catch(() => null);
      const body = await callUds({ op: 'watch', f });
      res.writeHead(200, { 'content-type': 'application/json', 'cache-control': 'no-store' }).end(body);
      return;
    }
    if (req.url?.startsWith('/read')) {
      const u = new URL(req.url, 'http://127.0.0.1');
      const f = u.searchParams.get('f') || 'card.txt';
      const body = await callUds({ op: 'read', f });
      res.writeHead(200, { 'content-type': 'application/octet-stream', 'cache-control': 'no-store' }).end(body);
      return;
    }
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' }).end(hostHtml);
  });
  floorServer.on('connection', sock => {
    sock.setNoDelay(true);
    floorSockets.add(sock);
    sock.on('close', () => floorSockets.delete(sock));
  });
  floorServer.on('upgrade', (req, socket) => {
    socket.setNoDelay(true);
    floorSockets.add(socket);
    socket.on('close', () => floorSockets.delete(socket));
    const key = req.headers['sec-websocket-key'] ?? '';
    const accept = createHash('sha1').update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
    socket.write(
      'HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n' +
      `Sec-WebSocket-Accept: ${accept}\r\n\r\n`,
    );
    let rx = Buffer.alloc(0);
    socket.on('data', chunk => {
      rx = Buffer.concat([rx, chunk]);
      while (rx.length >= 2) {
        const op = rx[0] & 0x0f;
        const masked = (rx[1] & 0x80) !== 0;
        let len = rx[1] & 0x7f;
        let off = 2;
        if (len === 126) { if (rx.length < 4) return; len = rx.readUInt16BE(2); off = 4; }
        else if (len === 127) { if (rx.length < 10) return; len = Number(rx.readBigUInt64BE(2)); off = 10; }
        const maskLen = masked ? 4 : 0;
        if (rx.length < off + maskLen + len) return;
        const payload = Buffer.from(rx.subarray(off + maskLen, off + maskLen + len));
        if (masked) {
          const mask = rx.subarray(off, off + 4);
          for (let i = 0; i < payload.length; i++) payload[i] ^= mask[i & 3];
        }
        rx = rx.subarray(off + maskLen + len);
        if (op === 8) { socket.end(); return; }
        if (op !== 1) continue;
        const msg = JSON.parse(payload.toString('utf8'));
        void callUds({ op: msg.op, f: msg.f }).then(body => {
          if (msg.twoFrame) {
            wsSendFrame(socket, Buffer.from(JSON.stringify({ id: msg.id, meta: 'image/png', len: body.length })), 1);
          }
          const head = Buffer.alloc(4);
          head.writeUInt32BE(msg.id, 0);
          wsSendFrame(socket, Buffer.concat([head, body]), 2);
        });
      }
    });
  });
  floorServer.listen(0, '127.0.0.1');
  await once(floorServer, 'listening');
  const floorOrigin = `http://127.0.0.1:${floorServer.address().port}`;

  try {
    await page.goto(`${floorOrigin}/`, { waitUntil: 'load' });
    await page.evaluate(async lines => {
      window.__floorDiffLines = lines;
      const svgText = await fetch('/icons.svg').then(r => r.text());
      document.getElementById('rsi-floor-svg').innerHTML = svgText;
      await document.fonts.ready;
      const ws = new WebSocket(`ws://${location.host}/ws`);
      ws.binaryType = 'arraybuffer';
      const pending = new Map();
      const metas = new Map();
      let nextId = 1;
      ws.onmessage = ev => {
        if (typeof ev.data === 'string') {
          const m = JSON.parse(ev.data);
          metas.set(m.id, m);
          return;
        }
        const view = new DataView(ev.data);
        const id = view.getUint32(0, false);
        const bytes = new Uint8Array(ev.data, 4);
        metas.delete(id);
        const done = pending.get(id);
        if (done) { pending.delete(id); done(bytes); }
      };
      await new Promise((resolve, reject) => { ws.onopen = resolve; ws.onerror = reject; });
      window.__floorMuxCall = (op, f, twoFrame = false) => new Promise(resolve => {
        const id = nextId++;
        pending.set(id, resolve);
        ws.send(JSON.stringify({ id, op, f, twoFrame }));
      });
      const frame = document.getElementById('rsi-floor-preview-iframe');
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('floor iframe handshake timed out')), 5000);
        const onPong = ev => {
          if (!ev.data?.floorPong) return;
          clearTimeout(timer);
          clearInterval(retry);
          window.removeEventListener('message', onPong);
          resolve(true);
        };
        window.addEventListener('message', onPong);
        const retry = setInterval(() => frame.contentWindow?.postMessage({ floorPing: 1 }, '*'), 10);
        frame.contentWindow?.postMessage({ floorPing: 1 }, '*');
      });
    }, diffLines);

    const buckets = { diff: [], inline: [], html: [], png: [] };
    for (let round = 0; round < WARMUP + SAMPLES * 2; round++) {
      for (const kind of ['diff', 'inline', 'html', 'png']) {
        await page.evaluate(async ({ kind, round, fileIdx }) => {
          const btn = document.getElementById('rsi-floor-preview-btn');
          const toggle = document.getElementById('rsi-floor-toggle');
          const title = document.getElementById('rsi-floor-title');
          const nav = document.getElementById('rsi-floor-nav');
          const viewer = document.getElementById('rsi-floor-viewer');
          const box = document.getElementById('rsi-floor-preview-box');
          const frame = document.getElementById('rsi-floor-preview-iframe');
          box.replaceChildren();
          nav.hidden = false;
          viewer.hidden = true;
          frame.hidden = true;
          await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
          window.__floorPreviewMs = new Promise((resolve, reject) => {
            const timer = setTimeout(() => reject(new Error(`preview floor timed out: ${kind}`)), 15_000);
            btn.addEventListener('click', () => {
              const start = performance.now();
              const finish = () => {
                clearTimeout(timer);
                resolve(performance.now() - start);
              };
              const reveal = name => {
                title.textContent = name;
                nav.hidden = true;
                viewer.hidden = false;
                toggle.focus({ preventScroll: true });
              };
              if (kind === 'diff') {
                void Promise.all([
                  window.__floorMuxCall('read', 'a-diff-target.ts'),
                  window.__floorMuxCall('watch', 'a-diff-target.ts'),
                ]).then(() => {
                  reveal('a-diff-target.ts');
                  const wrap = document.createElement('div');
                  for (const line of window.__floorDiffLines.split('\n')) {
                    const row = document.createElement('div');
                    row.textContent = line;
                    wrap.append(row);
                  }
                  box.append(wrap);
                  requestAnimationFrame(() => {
                    if (wrap.getBoundingClientRect().width > 0) finish();
                    else requestAnimationFrame(finish);
                  });
                }, reject);
              } else if (kind === 'inline') {
                const obs = new MutationObserver(() => {
                  const target = box.querySelector('pre');
                  if (target && target.getBoundingClientRect().width > 0) {
                    obs.disconnect();
                    finish();
                  }
                });
                obs.observe(box, { childList: true, subtree: true });
                const p = Promise.all([
                  window.__floorMuxCall('read', `region-${fileIdx}.csv`),
                  window.__floorMuxCall('watch', `region-${fileIdx}.csv`),
                ]);
                reveal(`region-${fileIdx}.csv`);
                void p.then(([bytes]) => {
                  const pre = document.createElement('pre');
                  pre.textContent = new TextDecoder().decode(bytes);
                  box.append(pre);
                }, reject);
              } else if (kind === 'html') {
                const token = `HTML_FLOOR_${round}`;
                const onMsg = ev => {
                  if (ev.data?.floorHtmlDone !== token) return;
                  window.removeEventListener('message', onMsg);
                  finish();
                };
                window.addEventListener('message', onMsg);
                const p = Promise.all([
                  window.__floorMuxCall('read', `summary-${fileIdx}.html`),
                  window.__floorMuxCall('watch', `summary-${fileIdx}.html`),
                ]);
                reveal(`summary-${fileIdx}.html`);
                frame.hidden = false;
                void p.then(([bytes]) => {
                  frame.contentWindow.postMessage({ token, bytes }, '*');
                }, reject);
              } else if (kind === 'png') {
                const p = Promise.all([
                  window.__floorMuxCall('read', `tile-${fileIdx}.png`, true),
                  window.__floorMuxCall('watch', `tile-${fileIdx}.png`, true),
                ]);
                reveal(`tile-${fileIdx}.png`);
                void p.then(([bytes]) => {
                  const url = URL.createObjectURL(new Blob([bytes], { type: 'image/png' }));
                  const img = document.createElement('img');
                  img.decoding = 'sync';
                  img.style.boxShadow = '0 2px 12px #0002';
                  let settled = false;
                  let ro;
                  const check = () => {
                    if (settled) return;
                    if (img.complete && img.naturalWidth > 0 && img.getBoundingClientRect().width > 0) {
                      settled = true;
                      ro?.disconnect();
                      URL.revokeObjectURL(url);
                      finish();
                    } else {
                      requestAnimationFrame(check);
                    }
                  };
                  img.addEventListener('load', check, { once: true });
                  img.onerror = err => {
                    ro?.disconnect();
                    URL.revokeObjectURL(url);
                    reject(err);
                  };
                  const bar = document.createElement('div');
                  for (const l of ['Fit', '−', '100%', '+', '1:1']) {
                    const b = document.createElement('button');
                    b.type = 'button';
                    b.textContent = l;
                    bar.append(b);
                  }
                  const stage = document.createElement('div');
                  stage.style.padding = '16px';
                  ro = new ResizeObserver(() => {});
                  ro.observe(stage);
                  stage.append(img);
                  box.append(bar, stage);
                  img.src = url;
                  queueMicrotask(check);
                }, reject);
              }
            }, { once: true });
          });
        }, { kind, round, fileIdx: round % ROUNDS });
        await page.locator('#rsi-floor-preview-btn').click();
        const ms = await page.evaluate(() => window.__floorPreviewMs);
        if (round >= WARMUP) buckets[kind].push(ms);
      }
    }

    const pairAvg = arr => Array.from({ length: SAMPLES }, (_, i) => (arr[i * 2] + arr[i * 2 + 1]) / 2);
    const diffFloor = pairAvg(buckets.diff);
    const inlineFloor = pairAvg(buckets.inline);
    const htmlFloor = pairAvg(buckets.html);
    const pngFloor = pairAvg(buckets.png);
    measurements.floor_samples_ms.unified_diff = diffFloor.slice();
    measurements.floor_samples_ms.split_diff = diffFloor.slice();
    for (const mode of ['pdf', 'xlsx', 'csv', 'docx', 'pptx', 'markdown', 'code']) {
      measurements.floor_samples_ms[mode] = inlineFloor.slice();
    }
    measurements.floor_samples_ms.html = liveOverrides?.html ?? htmlFloor;
    measurements.floor_samples_ms.png = liveOverrides?.png ?? pngFloor;
  } finally {
    try { floorDaemon.kill('SIGTERM'); } catch {}
    for (const s of floorSockets) s.destroy();
    floorServer.closeAllConnections?.();
    floorServer.close();
    await unlink(udsPath).catch(() => {});
  }
}


async function stageWorkspaceFixtures(workspace) {
  await mkdir(workspace, { recursive: true });
  await writeFile(join(workspace, 'a-diff-target.ts'), buildDiffBaseSource(), 'utf8');
  await writeFile(join(workspace, 'card.txt'), 'before\n', 'utf8');
  for (let i = 0; i < ROUNDS; i++) {
    for (const spec of formatSpecs) await writeFile(join(workspace, spec.file(i)), spec.build(i));
  }
  runGit(workspace, ['init']);
  runGit(workspace, ['config', 'user.email', 'bench@example.invalid']);
  runGit(workspace, ['config', 'user.name', 'Bench']);
  runGit(workspace, ['config', 'core.autocrlf', 'false']);
  runGit(workspace, ['add', '-A']);
  runGit(workspace, ['commit', '-m', 'seed corpus']);
}

function mutateDiffTargetSync(workspace) {
  writeFileSync(join(workspace, 'a-diff-target.ts'), buildDiffMutatedSource(), 'utf8');
}

// Playwright injects the clock only into the benchmark. The frame can outlive
// the selected file. Match the payload name and translate both clocks to epoch
// time so waiting for the driver or a new iframe never contributes to latency.
function installNativePreviewClock() {
  function isPreviewNodeReady(root) {
    const image = root.querySelector('img.preview-image');
    const canvas = root.querySelector('[data-page-index="1"][data-rendered="1"] canvas');
    if (canvas) return canvas.width > 0 && canvas.getBoundingClientRect().width > 0;
    const target =
      root.querySelector('.ooxml-page, [role="gridcell"], article.md-body pre code, pre.code-pre[data-highlighted]') ||
      root.querySelector('.html-sandbox-host')?.shadowRoot?.querySelector('h1');
    if (target) return target.getBoundingClientRect().width > 0;
    return Boolean(image && image.complete && image.naturalWidth > 0 && image.getBoundingClientRect().width > 0);
  }
  if (window === top) {
    let pendingWait = null;
    const settleWait = (name, at) => {
      if (pendingWait && pendingWait.name === name) {
        const { resolve } = pendingWait;
        pendingWait = null;
        resolve(at - window.__previewClick);
      }
    };
    document.addEventListener('click', () => {
      window.__previewClick = performance.timeOrigin + performance.now();
    }, true);
    addEventListener('message', event => {
      if (event.data?.__rsiPreviewFrameAt && typeof event.data.name === 'string') {
        window.__previewFrame = { name: event.data.name, at: event.data.__rsiPreviewFrameAt };
        settleWait(event.data.name, event.data.__rsiPreviewFrameAt);
      }
    });
    let inlineRaf = 0;
    let inlineObs = null;
    const checkInline = () => {
      inlineRaf = 0;
      const host = document.querySelector('.rsi-file-viewer:not([hidden]) .rsi-inline-preview:not([hidden])');
      const name = host?.dataset?.previewName;
      if (!name || window.__previewInline?.name === name) return;
      if (isPreviewNodeReady(host)) {
        const at = performance.timeOrigin + performance.now();
        window.__previewInline = { name, at };
        settleWait(name, at);
      } else if (!inlineRaf) {
        inlineRaf = requestAnimationFrame(checkInline);
      }
    };
    window.__armNativePreview = (name, isFrame) => {
      if (window.__previewInline?.name === name) window.__previewInline = null;
      if (window.__previewFrame?.name === name) window.__previewFrame = null;
      if (!isFrame && !inlineObs) {
        const target = document.querySelector('.rsi-file-preview') || document.documentElement;
        inlineObs = new MutationObserver(checkInline);
        inlineObs.observe(target, {
          subtree: true,
          childList: true,
          attributes: true,
          attributeFilter: ['hidden', 'data-preview-name', 'data-rendered', 'data-highlighted'],
        });
        document.addEventListener('load', checkInline, true);
      }
      window.__nativePreviewSampleMs = new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
          if (pendingWait?.name === name) pendingWait = null;
          reject(new Error(`native preview timed out: ${name}`));
        }, 30_000);
        pendingWait = {
          name,
          resolve(ms) {
            clearTimeout(timer);
            resolve(ms);
          },
        };
      });
    };
    return;
  }
  if (location.pathname !== '/preview-local.html') return;
  const attachFrameClock = () => addEventListener('message', event => {
    if (event.source !== parent || !event.data?.name) return;
    const { name } = event.data;
    let settled = false;
    const check = () => {
      if (settled) return;
      if (isPreviewNodeReady(document)) {
        settled = true;
        const at = performance.timeOrigin + performance.now();
        window.__previewFrame = { name, at };
        parent.postMessage({ __rsiPreviewFrameAt: at, name }, '*');
      } else {
        requestAnimationFrame(check);
        setTimeout(check, 4);
      }
    };
    queueMicrotask(check);
  });
  if (document.readyState === 'loading') addEventListener('DOMContentLoaded', attachFrameClock, { once: true });
  else attachFrameClock();
}

async function nativePreviewElapsed(page) {
  const elapsed = await page.evaluate(() => window.__nativePreviewSampleMs);
  assert(elapsed > 0, 'preview must follow the click');
  return elapsed;
}

async function nativeCells(grid) {
  return grid.evaluate(el => {
    if (!el.querySelector('[role="gridcell"]')?.checkVisibility()) return null;
    el.focus();
    el.dispatchEvent(new KeyboardEvent('keydown', { key: 'End', ctrlKey: true, shiftKey: true }));
    const clipboardData = new DataTransfer();
    el.dispatchEvent(new ClipboardEvent('copy', { clipboardData, bubbles: true, cancelable: true }));
    return clipboardData.getData('text/plain');
  });
}

async function referenceCells(root) {
  return root.evaluate(async el => {
    // The formula bar can display A1 even if no grid rows were drawn.
    // Sample inside the first two cells below the headers, after timing.
    const canvas = el.querySelector('canvas');
    const { data } = canvas.getContext('2d').getImageData(48, 22, 130, 36);
    if (!canvas.checkVisibility() || !data.some((red, i) => i % 4 === 0 && red < 128 && data[i + 3])) return null;
    // FortuneSheet materializes a table to copy a selection. Read that table,
    // suppressing both real clipboard commands inside this isolated document.
    el.querySelector('.luckysheet-cell-input').focus();
    document.execCommand = () => false;
    try {
      for (const key of ['a', 'c']) {
        document.activeElement.dispatchEvent(new KeyboardEvent('keydown', {
          key, code: 'Key' + key.toUpperCase(), ctrlKey: true, bubbles: true, cancelable: true,
        }));
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      }
      return [...el.querySelectorAll('#fortune-copy-content tr')]
        .map(row => [...row.cells].map(cell => cell.textContent).join('\t')).join('\n');
    } finally {
      delete document.execCommand;
    }
  });
}

async function verifySheet(container, mode, round) {
  const native = product === 'native';
  const read = native ? () => nativeCells(container.getByRole('grid')) : () => referenceCells(container);
  if (mode === 'csv') return await read() === `CSV_ROUND_${round}, North\tAmount\nSummary\t${420 + round}\n\t`;
  if (!native && await container.locator('[data-excel-formula-warning]').count() !== 1) return false;
  const tabs = container.locator(native ? 'select option' : '.luckysheet-sheets-item-name');
  if ((await tabs.allTextContents()).join('|') !== 'Metrics|Archive') return false;
  const [first, second] = workbook(round);
  const tsv = rows => rows.map(row => row.join('\t')).join('\n');
  if (await read() !== tsv(first)) return false;
  if (native) await container.getByRole('combobox').selectOption({label: 'Archive'});
  else {
    await tabs.last().click();
    await container.locator('.fortune-fx-input').filter({hasText: 'Archive'}).waitFor();
  }
  return await read() === tsv(second);
}

function expectedPages(mode, round) {
  if (mode === 'pptx') return [1, 2].map(n => `PPTX_ROUND_${round}_SLIDE_${n}`);
  if (mode === 'docx') {
    return Array.from({length: 6}, (_, i) => {
      const page = i + 1;
      let text = `Specification Section ${page} — DOCX_ROUND_${round}` +
        `Summary: Deterministic multi-page document fixture for round ${round}, page ${page}.`;
      for (let item = 1; item <= 4; item++) {
        text += `Requirement ${page}.${item}: verify zero-copy parsing and paginated viewport layout.`;
      }
      if (page === 1) {
        text += 'ComponentTargetBudgetStatus';
        for (let r = 1; r <= 12; r++) text += `Module-${r}10x${r * 12} KBPASS`;
      }
      return text;
    });
  }
  return Array.from({length: 900}, (_, p) => {
    const title = `PDF_BENCH_ROUND_${round}_PAGE_${p + 1}`;
    if (p >= 3) return title + ' Appendix Clause';
    let text = title + ' Engineering Telemetry & Architecture Manual';
    for (let r = 0; r < 72; r++) text += pdfCells(round, p, r).join('');
    return text;
  });
}

async function verifyPages(root, mode, round) {
  const expected = expectedPages(mode, round);
  return root.evaluate(async (doc, { mode, expected }) => {
    const normalize = text => text.replace(/[\s•]+/gu, '');
    const reference = doc.hasAttribute('data-pdf-preview');
    const pdf = mode === 'pdf';
    const pages = doc.querySelectorAll(reference ? '[data-pdf-page]' : '.ooxml-page');
    const count = reference || !pdf ? pages.length : Number(doc.dataset.totalPages);
    if (count !== expected.length) return false;
    const nextPage = document.querySelector('[aria-label="Next page"]');
    for (let i = 0; i < count; i++) {
      let text;
      if (reference) {
        // The reference rasterizes pages as they intersect the scrollport.
        const page = pages[i];
        page.scrollIntoView({block: 'center', behavior: 'instant'});
        const deadline = performance.now() + 15_000;
        while (!page.querySelector('[data-document-zoom-surface]:not([hidden]) canvas')?.width) {
          if (performance.now() >= deadline) return false;
          await new Promise(resolve => requestAnimationFrame(resolve));
        }
        text = page.querySelector('[data-pdf-text]').textContent;
      } else if (pdf) {
        // The native viewer recycles off-screen page shells.
        if (i) nextPage.click();
        const page = doc.querySelector(`[data-page-index="${i + 1}"][data-rendered="1"]`);
        if (!page?.querySelector('canvas')?.width) return false;
        text = page.querySelector('.pdf-text-layer').textContent;
      } else {
        text = pages[i].textContent;
        if (mode === 'pptx') text = text.replace(/^Slide \d+/, '');
      }
      if (normalize(text) !== normalize(expected[i])) return false;
    }
    return true;
  }, { mode, expected });
}

async function validPixels(image, round) {
  return image.evaluate(async (img, expected) => {
    await img.decode();
    if (img.naturalWidth !== 96 || img.naturalHeight !== 54) return false;
    const canvas = document.createElement('canvas');
    const ctx = canvas.getContext('2d');
    ctx.drawImage(img, 0, 0);
    const pixels = ctx.getImageData(0, 0, 96, 54).data;
    return pixels.every((v, i) => v === expected[i % 4]);
  }, imageColor(round));
}

async function validHtml(content, round) {
  return await content.locator('h1').textContent() === `HTML_ROUND_${round}` &&
    await content.locator('td').textContent() === `Local report ${round}`;
}

async function armInBrowserTimer(page, kind, arg) {
  await page.evaluate(
    ({ kind, arg }) => {
      window.__previewSampleMs = new Promise((resolve, reject) => {
        const onClick = () => {
          const start = performance.now();
          const deadline = start + 60_000;
          let htmlLoaded = false;
          if (kind === 'ref-html') {
            const loaded = event => {
              if (!event.target.matches?.('iframe[data-html-preview]')) return;
              htmlLoaded = true;
              document.removeEventListener('load', loaded, true);
            };
            document.addEventListener('load', loaded, true);
          }
          function check() {
            try {
              let ready = false;
              if (kind === 'native-unified-diff') {
                const el = document.querySelector('#rsi-inspector:not([hidden]) [data-diff-view="unified"]');
                ready = Boolean(el && el.querySelector('.rsi-diff-add') && (el.textContent || '').includes(arg));
              } else if (kind === 'native-split-diff') {
                const el = document.querySelector('#rsi-inspector:not([hidden]) [data-diff-view="split"]');
                ready = Boolean(
                  el &&
                    el.querySelector('[data-diff-side=right] .rsi-diff-add') &&
                    (el.textContent || '').includes(arg),
                );
              } else if (kind === 'ref-split-diff') {
                const el = document.querySelector('[data-changes-review] [data-review-view="split"] [data-diff-side="right"]');
                ready = Boolean(el && (el.textContent || '').includes(arg));
              } else if (kind === 'ref-unified-diff') {
                const splitTool = document.querySelector('[data-changes-review] [data-review-tool="split"][aria-pressed="true"]');
                if (splitTool) splitTool.click();
                const el = document.querySelector('[data-changes-review] [data-review-view="unified"]');
                ready = Boolean(el && el.querySelector('[data-diff-line="add"]') && (el.textContent || '').includes(arg));
              } else if (kind === 'ref-pdf') {
                const el = document.querySelector('[data-pdf-preview]');
                const modeEl = el?.closest('[data-document-zoom-mode]');
                const zoom = Number(modeEl?.style.getPropertyValue('--document-zoom') || '0');
                const c1 = el?.querySelector('[data-pdf-page="1"] [data-document-zoom-surface]:not([hidden]) canvas');
                const pageW = parseFloat(c1?.style.getPropertyValue('--pdf-page-width') || '0');
                const scrollport = modeEl?.firstElementChild;
                const vpW = scrollport?.clientWidth || modeEl?.clientWidth || 0;
                const dpr = window.devicePixelRatio || 1;
                const needsShrink = vpW > 24 && pageW > 0 && vpW - 24 < pageW - 1;
                const zoomSettled = zoom > 0 && (!needsShrink || zoom < 0.999);
                const expectedW = pageW > 0 && zoom > 0 ? Math.max(1, Math.floor(pageW * dpr * zoom)) : 0;
                ready = Boolean(
                  c1 &&
                    zoomSettled &&
                    expectedW > 0 &&
                    Math.abs(c1.width - expectedW) <= 2 &&
                    (el.textContent || '').includes(arg),
                );
              } else if (kind === 'ref-xlsx' || kind === 'ref-csv') {
                const el = document.querySelector('[data-excel-preview]');
                ready = el?.querySelector('canvas')?.width > 0 && el.querySelector('.fortune-fx-input')?.textContent === arg;
              } else if (kind === 'ref-docx' || kind === 'ref-pptx') {
                if (document.querySelector('[data-textpreview-failed]')) throw new Error(`${kind} conversion failed`);
                const first = document.querySelector('[data-pdf-page="1"] [data-document-zoom-surface]:not([hidden])');
                ready = first?.querySelector('canvas')?.width > 0 && first.querySelector('[data-pdf-text]')?.textContent.includes(arg);
              } else if (kind === 'ref-html') {
                ready = htmlLoaded;
              } else if (kind === 'ref-png') {
                const img = document.querySelector('[data-image-preview] [data-document-zoom-surface]:not([hidden]) img');
                ready = img?.complete && img.naturalWidth > 0;
              } else if (kind === 'ref-markdown') {
                const el = document.querySelector('[data-document-markdown]');
                const fm = el?.querySelector('[data-document-frontmatter]');
                ready = Boolean(
                  el &&
                    fm &&
                    !fm.querySelector('pre') &&
                    el.querySelector('table') &&
                    el.querySelectorAll('pre.shiki').length >= 3 &&
                    (el.textContent || '').includes(arg),
                );
              } else if (kind === 'ref-code') {
                const el = document.querySelector('[data-code-preview]');
                ready = Boolean(el && el.querySelector('pre.shiki') && (el.textContent || '').includes(arg));
              }
              if (ready) {
                const first = performance.now() - start;
                if (!kind.endsWith('-diff')) {
                  resolve(first);
                  return;
                }
                const next = document.querySelector('#rsi-inspector .rsi-diff-pager:not([hidden]) button:last-child');
                let pages = 1;
                function advance() {
                  next.click();
                  pages++;
                  if (next.disabled) {
                    resolve({ first, elapsed: performance.now() - start, pages });
                  } else if (performance.now() >= deadline) {
                    reject(new Error('Diff paging timed out for ' + kind));
                  } else {
                    requestAnimationFrame(advance);
                  }
                }
                if (next && !next.disabled) requestAnimationFrame(advance);
                else resolve({ first, elapsed: first, pages });
                return;
              }
              if (performance.now() >= deadline) {
                reject(new Error(`In-browser preview timer timed out for ${kind} (${arg})`));
                return;
              }
              requestAnimationFrame(check);
            } catch (error) {
              reject(error);
            }
          }
          requestAnimationFrame(check);
        };
        document.addEventListener('click', onClick, { capture: true, once: true });
      });
    },
    { kind, arg },
  );
}

function matchesDiffSource(mode, rows) {
  const oldLines = buildDiffBaseSource().split('\n');
  const newLines = buildDiffMutatedSource().split('\n');
  if (mode === 'split') {
    return rows.every(([left, right]) =>
      (left || right) && (!left || oldLines[left[0] - 1] === left[1]) &&
      (!right || newLines[right[0] - 1] === right[1]));
  }
  // Applying every displayed edit must reconstruct the complete file.
  for (const [sign, line, text] of rows) {
    if ((sign === '-' ? oldLines : newLines)[line - 1] !== text) return false;
  }
  const patched = oldLines.slice();
  for (const [sign, line] of rows.toReversed()) {
    if (sign === '-') patched.splice(line - 1, 1);
  }
  for (const [sign, line, text] of rows) {
    if (sign === '+') patched.splice(line - 1, 0, text);
  }
  return isDeepStrictEqual(patched, newLines);
}

async function recordDiff(page, mode, round, measurements) {
  const { first, elapsed, pages, rows } = await page.evaluate(async ({ mode, product }) => {
    const timing = await window.__previewSampleMs;
    const target = document.querySelector(product === 'native' ? '#rsi-inspector' : '[data-changes-review]');
    const field = target.querySelector('.rsi-diff-pager:not([hidden]) input');
    const reset = () => {
      if (!field) return;
      field.value = '1';
      field.dispatchEvent(new Event('change'));
    };
    function lines(el) {
      if (el.classList.contains('rsi-diff-empty')) return [];
      const numbers = el.dataset.ln.split('\n');
      const text = el.textContent.split('\n');
      if (numbers.length !== text.length) throw new Error('Diff line numbers do not match text');
      return text.map((line, i) => [line[0], Number(numbers[i]), line.slice(1)]);
    }
    const rows = [];
    reset();
    for (let i = 0; i < timing.pages; i++) {
      if (i) target.querySelector('.rsi-diff-pager button:last-child').click();
      if (product === 'native') {
        if (mode === 'unified') {
          for (const el of target.querySelectorAll('.rsi-diff-line')) rows.push(...lines(el));
        } else {
          const [before, after] = Array.from(target.querySelectorAll('[data-diff-side]'), side =>
            side.querySelectorAll('.rsi-diff-cell'));
          if (before.length !== after.length) throw new Error('Unaligned split diff blocks');
          for (let b = 0; b < before.length; b++) {
            const left = lines(before[b]);
            const right = lines(after[b]);
            if (left.length && right.length && left.length !== right.length) throw new Error('Unaligned split diff columns');
            for (let j = 0; j < Math.max(left.length, right.length); j++) {
              rows.push([left[j]?.slice(1) ?? null, right[j]?.slice(1) ?? null]);
            }
          }
        }
      } else if (mode === 'unified') {
        for (const el of target.querySelectorAll('[data-diff-line]')) {
          const [left, right, sign, text] = el.children;
          rows.push([sign.textContent, Number(right.textContent || left.textContent), text.textContent]);
        }
      } else {
        const [left, right] = Array.from(target.querySelectorAll('[data-diff-side]'), side =>
          Array.from(side.querySelectorAll('[data-diff-line]'), el => {
            const line = el.firstElementChild.textContent;
            return line ? [Number(line), el.lastElementChild.textContent] : null;
          }));
        if (left.length !== right.length) throw new Error('Unaligned split diff columns');
        for (let j = 0; j < left.length; j++) rows.push([left[j], right[j]]);
      }
    }
    reset();
    return { ...timing, rows };
  }, { mode, product });

  const key = mode + '_diff';
  const { diff_rows, diff_pages, work_equivalent } = measurements;
  if (!diff_rows[key]) {
    diff_rows[key] = rows;
    diff_pages[key] = pages;
    work_equivalent[key] = matchesDiffSource(mode, rows);
  } else {
    work_equivalent[key] &&= pages === diff_pages[key] && isDeepStrictEqual(rows, diff_rows[key]);
  }
  if (round >= WARMUP) {
    measurements.samples_ms[key].push(elapsed);
    measurements.first_view_ms[key].push(first);
  }
  if (captureScreenshots && round === ROUNDS - 1) {
    await page.screenshot({ path: join(report, mode + '-diff.png') });
  }
}

/* ---------- Native Runner ---------- */

async function waitNativeFormatReady(page, mode, roundIdx) {
  const root = mode === 'html'
    ? page.locator('.rsi-file-preview').frameLocator('iframe')
    : page.locator('.rsi-file-preview .rsi-inline-preview');
  if (mode === 'pdf') {
    await root.locator('[data-preview-format="pdf"][data-total-pages="900"]').waitFor({ state: 'attached' });
    await root.locator('[data-preview-format="pdf"] [data-page-index="1"][data-rendered="1"] canvas').waitFor({ state: 'visible' });
    const check = await root.locator('[data-preview-format="pdf"]').evaluate((el, expected) => {
      const c1 = el.querySelector('[data-page-index="1"][data-rendered="1"] canvas');
      const totalPages = Number(el.dataset.totalPages || '0');
      const text = el.querySelector('[data-page-index="1"] .pdf-text-layer')?.textContent || '';
      return {
        ok: Boolean(c1 && c1.width > 0 && totalPages === 900 && text.includes(expected)),
        totalPages,
        width: c1?.width ?? 0,
      };
    }, `PDF_BENCH_ROUND_${roundIdx}_PAGE_1`);
    return check.ok;
  }
  if (mode === 'csv' || mode === 'xlsx') return verifySheet(root, mode, roundIdx);
  if (mode === 'pptx' || mode === 'docx') {
    return verifyPages(root.locator(`[data-preview-format="${mode}"]`), mode, roundIdx);
  }
  if (mode === 'html') return validHtml(root.locator('.html-sandbox-host'), roundIdx);
  if (mode === 'png') return validPixels(root.locator('img.preview-image'), roundIdx);
  if (mode === 'markdown') {
    await root.locator('article.md-body .md-frontmatter table').waitFor({ state: 'visible' });
    const check = await root.locator('article.md-body').evaluate((el, expected) => {
      const hasTable = Boolean(el.querySelector('table'));
      const codeCount = el.querySelectorAll('pre code').length;
      const text = el.textContent || '';
      return hasTable && codeCount >= 3 && text.includes(expected);
    }, `MD_ROUND_${roundIdx}`);
    return check;
  }
  if (mode === 'code') {
    await root.locator('pre.code-pre[data-highlighted]').waitFor({ state: 'visible' });
    const check = await root.locator('pre.code-pre').evaluate((pre, expected) => {
      const count = Number(pre.dataset.highlighted || '0');
      const text = pre.textContent || '';
      return count > 100 && text.includes(expected);
    }, `CODE_ROUND_${roundIdx}`);
    return check;
  }
  throw new Error(`Unknown format ${mode}`);
}

async function runNative(page) {
  const nativePatchPrompt =
    process.platform === 'win32' ? 'Please record a PowerShell file edit' : 'Please record an inline patch';
  const service = await startService({
    binary,
    assets,
    report,
    localWeb: true, defaultWorkspace: true,
    onRequest(_, {prompt, completedTool}) {
      if (completedTool && prompt === nativePatchPrompt) mutateDiffTargetSync(service.workspace);
    },
  });
  let failure;
  try {
    await stageWorkspaceFixtures(service.workspace);
    if (!ceremonyOnly) await page.addInitScript(installNativePreviewClock);
    await connectWithLocalLaunch(page, service.launchUrl);
    await fixtureDefaultWorkspace(page, service.home);

    const editor = page.locator('textarea[name="prompt"]');
    const seedPrompt = 'Storage corpus turn 01';
    await editor.fill(seedPrompt);
    await page.locator('[data-action="send-prompt"]').click();
    await page.locator('.rsi-entry-assistant').filter({ hasText: 'Reviewed: ' + seedPrompt }).last().waitFor();
    await page.locator('[data-action="stop-turn"]').waitFor({ state: 'hidden' });

    if (ceremonyOnly) {
      await collector.sample(page, service);
      await chooseConversationAction(page, 'button[data-dock-tab="files"]');
      const panel = page.locator('.rsi-file-preview');
      const closePreview = panel.getByRole('button', { name: 'Close file preview', exact: true });
      await panel.getByRole('button', { name: 'engine-0.ts', exact: true }).click();
      assert(await waitNativeFormatReady(page, 'code', 0), 'native ceremony code preview must render');
      await closePreview.click();
      await panel.getByRole('button', { name: 'report-0.pdf', exact: true }).click();
      assert(await waitNativeFormatReady(page, 'pdf', 0), 'native ceremony pdf preview must render');
      const sample = await collector.sample(page, service);
      await closePreview.click();
      return {
        mode: 'ceremony',
        lifecycle_totals: { lifecycle_6: collector.totals([sample]) },
      };
    }

    // Trigger a tool turn (pwsh on Windows, apply_patch on Unix) so workspace-review activates and records a-diff-target.ts + card.txt.
    await editor.fill(nativePatchPrompt);
    await page.locator('[data-action="send-prompt"]').click();
    await page.locator('.rsi-entry-assistant').filter({ hasText: 'The tool result has been reviewed.' }).last().waitFor();
    await page.locator('[data-action="stop-turn"]').waitFor({ state: 'hidden' });
    assert.equal(await readFile(join(service.workspace, 'card.txt'), 'utf8'), CARD_AFTER, 'tool must edit the workspace');
    // Capture can settle after the turn. The open review follows the Session notification.
    await chooseConversationAction(page, 'button[data-dock-tab="review"]');
    await page.locator('#rsi-inspector [data-diff-view="unified"] .rsi-diff-add').filter({ hasText: DIFF_SENTINEL }).first().waitFor({ state: 'visible' });
    await page.locator('#rsi-inspector [data-action="close-inspector"]').click();
    await page.locator('#rsi-inspector').waitFor({ state: 'hidden' });

    const measurements = previewMeasurements();
    const { samples_ms: samples, work_equivalent: workEquivalent } = measurements;

    const inspector = page.locator('#rsi-inspector');
    const closeReviewTab = inspector.locator('[data-close-dock-tab="review"]');
    const reviewTabBtn = page.locator('.rsi-context-menu:popover-open [data-menu-action="review"]').first();

    async function closeReviewInspector() {
      if (await closeReviewTab.isVisible().catch(() => false)) await closeReviewTab.click();
      else await inspector.locator('[data-action="close-inspector"]').click();
      await inspector.waitFor({ state: 'hidden' });
    }

    async function revealReviewButton() {
      if (!(await reviewTabBtn.isVisible().catch(() => false))) {
        if (!(await inspector.isVisible())) {
          await page.locator('[data-action="open-inspector"]').click();
          await inspector.waitFor({ state: 'visible' });
        }
        const start = inspector.locator('.rsi-inspector-start');
        if (!(await start.isVisible())) {
          const guideChip = inspector.locator('[data-dock-strip-tab="guide"]');
          if ((await guideChip.count()) > 0) await guideChip.click();
          else await inspector.locator('[data-dock-action="add-tab"]').click();
          await start.waitFor({ state: 'visible' });
        }
        await start.locator('[data-guide="more"]').click();
        await reviewTabBtn.waitFor({ state: 'visible' });
      }
    }

    // 1a. Unified Diff (1-click open from Start menu in unified mode)
    for (let i = 0; i < ROUNDS; i++) {
      await revealReviewButton();
      await armInBrowserTimer(page, 'native-unified-diff', DIFF_SENTINEL);
      await reviewTabBtn.click();
      await recordDiff(page, 'unified', i, measurements);
      await closeReviewInspector();
    }

    // 1b. Split Diff (set user's remembered mode to split once untimed, then 1-click open matching Reference)
    await revealReviewButton();
    await reviewTabBtn.click();
    await inspector.locator('button[data-diff-mode="split"]').waitFor({ state: 'visible' });
    await inspector.locator('button[data-diff-mode="split"]').click();
    await inspector.locator('[data-diff-view="split"] [data-diff-side]').first().waitFor({ state: 'visible' });
    await closeReviewInspector();

    for (let i = 0; i < ROUNDS; i++) {
      await revealReviewButton();
      await armInBrowserTimer(page, 'native-split-diff', DIFF_SENTINEL);
      await reviewTabBtn.click();
      await recordDiff(page, 'split', i, measurements);
      await closeReviewInspector();
    }

    // Interleave formats with a distinct file per round in both products.
    await chooseConversationAction(page, 'button[data-dock-tab="files"]');
    const panel = page.locator('.rsi-file-preview');
    const closePreview = panel.getByRole('button', { name: 'Close file preview', exact: true });
    await page.locator('#rsi-file-navigator').waitFor({ state: 'visible' });

    const liveFloor = !ceremonyOnly ? await setupNativeLiveFloors(page) : null;
    let liveFloors = null;
    try {
      for (let i = 0; i < ROUNDS; i++) {
        for (const spec of formatSpecs) {
          const filename = spec.file(i);
          const subCount = !ceremonyOnly && i >= WARMUP && (spec.mode === 'html' || spec.mode === 'png') ? 11 : 1;
          const subSamples = [];
          let ok = true;
          for (let sub = 0; sub < subCount; sub++) {
            const btn = panel.getByRole('button', { name: filename, exact: true });
            await btn.waitFor({ state: 'visible' });
            await page.evaluate(({ name, isFrame }) => window.__armNativePreview(name, isFrame), {
              name: filename,
              isFrame: spec.mode === 'html',
            });
            await btn.click();
            const elapsed = await nativePreviewElapsed(page);
            subSamples.push(elapsed);
            if (sub === subCount - 1) {
              if (captureScreenshots && i === ROUNDS - 1) {
                await page.screenshot({ path: join(report, `${spec.mode}.png`) });
              }
              ok = spec.mode === 'html' ? true : await waitNativeFormatReady(page, spec.mode, i);
            }
            await closePreview.click();
            await page.locator('#rsi-file-navigator').waitFor({ state: 'visible' });
            await page.evaluate(
              delayMs => new Promise(resolve => requestAnimationFrame(() => (delayMs ? setTimeout(resolve, delayMs) : resolve()))),
              subCount > 1 ? (sub % 3) * 5 : 0,
            );
          }
          if (i >= WARMUP) {
            subSamples.sort((a, b) => a - b);
            const trimmed = subSamples.length >= 7 ? subSamples.slice(2, -2) : subSamples;
            samples[spec.mode].push(trimmed.reduce((acc, v) => acc + v, 0) / trimmed.length);
            workEquivalent[spec.mode] &&= ok;
          }
          if (liveFloor && (spec.mode === 'html' || spec.mode === 'png')) {
            await liveFloor.sampleRound(spec.mode, i);
          }
        }
      }
      if (liveFloor) liveFloors = await liveFloor.finish();
    } finally {
      if (liveFloor && !liveFloors) await liveFloor.cleanup();
    }

    for (let i = WARMUP; i < ROUNDS; i++) {
      await panel.getByRole('button', {name: `report-${i}.pdf`, exact: true}).click();
      const pdf = panel.locator('.rsi-inline-preview [data-preview-format="pdf"]');
      workEquivalent.pdf &&= await verifyPages(pdf, 'pdf', i);
      await closePreview.click();
      await panel.getByRole('button', {name: `summary-${i}.html`, exact: true}).click();
      workEquivalent.html &&= await waitNativeFormatReady(page, 'html', i);
      await closePreview.click();
    }

    if (!ceremonyOnly) {
      await collectPreviewFloorSamples(page, measurements, service.workspace, liveFloors);
    }
    return measurements;
  } catch (error) {
    failure = error;
    if (!page.isClosed()) {
      await page.screenshot({ path: join(report, 'failure.png') }).catch(() => {});
    }
    throw error;
  } finally {
    await finishFixture(failure, () => service.close());
  }
}

/* ---------- Reference Runner ---------- */

async function closeReferenceActiveTab(page) {
  const closeBtn = page.locator('[role="tab"][aria-selected="true"] button[data-dockkit-tab-close]').first();
  if (await closeBtn.isVisible().catch(() => false)) {
    await closeBtn.click();
  }
}

async function ensureReferenceFilesTree(page) {
  const filesBody = page.locator('[data-files-body]').first();
  if (await filesBody.isVisible().catch(() => false)) return filesBody;
  const openRight = page.getByRole('button', { name: 'Open right sidebar', exact: true });
  if (await openRight.isVisible().catch(() => false)) {
    await openRight.click();
  }
  const guide = page.getByText('Workspace files', { exact: true }).first();
  if (await guide.isVisible().catch(() => false)) {
    await guide.click();
  }
  await filesBody.waitFor({ state: 'visible', timeout: 30_000 });
  return filesBody;
}

async function waitReferenceFormatReady(page, mode, roundIdx) {
  if (mode === 'pdf') {
    const root = page.locator('[data-pdf-preview]').first();
    await root.waitFor({ state: 'visible', timeout: 45_000 });
    await page.waitForFunction(
      expected => {
        const el = document.querySelector('[data-pdf-preview]');
        if (!el) return false;
        const modeEl = el.closest('[data-document-zoom-mode]');
        const zoom = Number(modeEl?.style.getPropertyValue('--document-zoom') || '0');
        const c1 = el.querySelector('[data-pdf-page="1"] [data-document-zoom-surface]:not([hidden]) canvas');
        if (!c1 || c1.width <= 0) return false;
        const pageW = parseFloat(c1.style.getPropertyValue('--pdf-page-width') || '0');
        const scrollport = modeEl?.firstElementChild;
        const vpW = scrollport?.clientWidth || modeEl?.clientWidth || 0;
        const dpr = window.devicePixelRatio || 1;
        const needsShrink = vpW > 24 && pageW > 0 && vpW - 24 < pageW - 1;
        const zoomSettled = zoom > 0 && (!needsShrink || zoom < 0.999);
        const expectedW = pageW > 0 && zoom > 0 ? Math.max(1, Math.floor(pageW * dpr * zoom)) : 0;
        if (!zoomSettled || expectedW <= 0 || Math.abs(c1.width - expectedW) > 2) return false;
        return (el.textContent || '').includes(expected);
      },
      `PDF_BENCH_ROUND_${roundIdx}_PAGE_1`,
      { timeout: 45_000 },
    );
    return true;
  }
  if (mode === 'xlsx' || mode === 'csv') return verifySheet(page.locator('[data-excel-preview]'), mode, roundIdx);
  if (mode === 'docx' || mode === 'pptx') {
    return verifyPages(page.locator('[data-pdf-preview]'), mode, roundIdx);
  }
  if (mode === 'html') return validHtml(page.frameLocator('iframe[data-html-preview]'), roundIdx);
  if (mode === 'png') return validPixels(page.locator('[data-image-preview] img'), roundIdx);
  if (mode === 'markdown') {
    const root = page.locator('[data-document-markdown]').first();
    await root.waitFor({ state: 'visible', timeout: 30_000 });
    await page.waitForFunction(
      expected => {
        const el = document.querySelector('[data-document-markdown]');
        if (!el) return false;
        const fm = el.querySelector('[data-document-frontmatter]');
        const tbl = el.querySelector('table');
        const shikiCount = el.querySelectorAll('pre.shiki').length;
        return Boolean(fm && !fm.querySelector('pre') && tbl && shikiCount >= 3 && (el.textContent || '').includes(expected));
      },
      `MD_ROUND_${roundIdx}`,
      { timeout: 30_000 },
    );
    return true;
  }
  if (mode === 'code') {
    const root = page.locator('[data-code-preview]').first();
    await root.waitFor({ state: 'visible', timeout: 30_000 });
    await page.waitForFunction(
      expected => {
        const el = document.querySelector('[data-code-preview]');
        if (!el) return false;
        return Boolean(el.querySelector('pre.shiki') && (el.textContent || '').includes(expected));
      },
      `CODE_ROUND_${roundIdx}`,
      { timeout: 30_000 },
    );
    return true;
  }
  throw new Error(`Unknown format ${mode}`);
}

async function runReference(page) {
  const workspace = await configureReferenceWorkspace(home);
  await stageWorkspaceFixtures(workspace);
  const seed = 'Please record an inline patch';
  const card = join(workspace, 'card.txt');
  const provider = await messagesProvider(undefined, {
    seed, tool: { name: 'read', input: { file_path: card } },
    onToolResult() {
      mutateDiffTargetSync(workspace);
      writeFileSync(card, CARD_AFTER);
    },
  });
  let shell;
  try {
    shell = launchShell({
    collector,
      product,
      home,
      reference,
      environment: {
        DEEPSEEK_API_KEY: 'isolated-fixture-secret',
        DEEPSEEK_BASE_URL: provider.origin,
      },
    });
    const link = await shell.ticket;
    await page.goto(link, { waitUntil: 'domcontentloaded' });
    const continueBtn = page.getByRole('button', { name: 'Continue', exact: true });
    await continueBtn.click();
    await page.getByRole('heading', { name: 'Preview Notice', exact: true }).waitFor({ state: 'hidden', timeout: 60_000 });
    const editor = page.locator('[data-composer-input][contenteditable="true"]');
    const send = page.getByRole('button', { name: 'Send message', exact: true });
    const onboarding = page.getByRole('heading', { name: 'Get started' });
    await onboarding.or(editor).first().waitFor({ timeout: 30_000 });
    if (await onboarding.isVisible()) {
      await page.getByRole('button', { name: 'Close', exact: true }).click();
      await onboarding.waitFor({ state: 'hidden', timeout: 30_000 });
    }
    const selected = page.locator('[data-row-key^="session:"][aria-selected="true"]');
    await selected.getByText('New Session', { exact: true }).waitFor();

    const seedPrompt = 'Storage corpus turn 01';
    await sendReferenceSeed(editor, send, seedPrompt);
    await page.getByText('Reviewed: ' + seedPrompt, { exact: true }).last().waitFor();

    if (ceremonyOnly) {
      await collector.sample(page);
      await ensureReferenceFilesTree(page);
      await page.locator('[data-files-body]').getByText('engine-0.ts', { exact: true }).first().click();
      assert(await waitReferenceFormatReady(page, 'code', 0), 'reference ceremony code preview must render');
      await closeReferenceActiveTab(page);
      await ensureReferenceFilesTree(page);
      await page.locator('[data-files-body]').getByText('report-0.pdf', { exact: true }).first().click();
      assert(await waitReferenceFormatReady(page, 'pdf', 0), 'reference ceremony pdf preview must render');
      const sample = await collector.sample(page);
      await closeReferenceActiveTab(page);
      return {
        mode: 'ceremony',
        lifecycle_totals: { lifecycle_6: collector.totals([sample]) },
      };
    }

    // Trigger a tool turn (read on card.txt) so workspace-changes records turn-start vs turn-end Git snapshots
    await editor.fill(seed);
    await send.click();
    await page.getByText(reviewedToolReply, { exact: true }).last().waitFor();
    await page.getByRole('button', { name: 'Stop generating', exact: true }).waitFor({ state: 'hidden' });
    assert.equal(await readFile(card, 'utf8'), CARD_AFTER, 'successful read must trigger the workspace change');
    const changedCardBtn = page.locator('[data-changed-files] button').first();
    await changedCardBtn.waitFor({ state: 'visible', timeout: 30_000 });

    const measurements = previewMeasurements();
    const { samples_ms: samples, work_equivalent: workEquivalent } = measurements;

    // 1. Unified & Split Diff (in-browser click-to-paint timing)
    for (let i = 0; i < ROUNDS; i++) {
      // Unified Diff (open review then in-page click unified toggle with zero CDP round-trip)
      await armInBrowserTimer(page, 'ref-unified-diff', DIFF_SENTINEL);
      await changedCardBtn.click();
      await recordDiff(page, 'unified', i, measurements);
      await closeReferenceActiveTab(page);
      await page.locator('[data-changes-review]').waitFor({ state: 'detached' });

      // Split Diff (1-click open review in default split mode)
      await armInBrowserTimer(page, 'ref-split-diff', DIFF_SENTINEL);
      await changedCardBtn.click();
      await recordDiff(page, 'split', i, measurements);
      await closeReferenceActiveTab(page);
      await page.locator('[data-changes-review]').waitFor({ state: 'detached' });
    }

    for (let i = 0; i < ROUNDS; i++) {
      for (const spec of formatSpecs) {
        const filesBody = await ensureReferenceFilesTree(page);
        const filename = spec.file(i);
        const entry = filesBody.getByText(filename, { exact: true }).first();
        await entry.waitFor({ state: 'visible' });
        await armInBrowserTimer(page, 'ref-' + spec.mode, spec.arg(i));
        await entry.click();
        const elapsed = await page.evaluate(() => window.__previewSampleMs);
        if (captureScreenshots && i === ROUNDS - 1) {
          await page.screenshot({ path: join(report, `${spec.mode}.png`) });
        }
        const ok = spec.mode === 'html' ? true : await waitReferenceFormatReady(page, spec.mode, i);
        if (i >= WARMUP) {
          samples[spec.mode].push(elapsed);
          workEquivalent[spec.mode] &&= ok;
        }
        await closeReferenceActiveTab(page);
        await page.locator('[data-textpreview-path]').waitFor({ state: 'detached' }).catch(() => {});
        await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => resolve())));
      }
    }

    for (let i = WARMUP; i < ROUNDS; i++) {
      const files = await ensureReferenceFilesTree(page);
      await files.getByText(`report-${i}.pdf`, {exact: true}).first().click();
      workEquivalent.pdf &&= await verifyPages(page.locator('[data-pdf-preview]'), 'pdf', i);
      await closeReferenceActiveTab(page);
      const files2 = await ensureReferenceFilesTree(page);
      await files2.getByText(`summary-${i}.html`, {exact: true}).first().click();
      workEquivalent.html &&= await waitReferenceFormatReady(page, 'html', i);
      await closeReferenceActiveTab(page);
    }

    if (!ceremonyOnly) await collectPreviewFloorSamples(page, measurements, workspace);
    return measurements;
  } catch (error) {
    if (!page.isClosed()) {
      await page.screenshot({ path: join(report, 'failure.png') }).catch(() => {});
    }
    throw new Error(`Reference file-preview benchmark failed. ${shell?.diagnostic?.() ?? ''}`, { cause: error });
  } finally {
    await shell?.close().catch(() => {});
    await provider.close();
  }
}

const browser = await chromium.launch(launchBrowserOptions());
try {
  const context = await browser.newContext({
    ignoreHTTPSErrors: true,
    locale: 'en',
    viewport: { width: 1440, height: 900 },
  });
  const page = await context.newPage();
  if (ceremonyOnly) await observeBrowserOperations(page);
  page.setDefaultTimeout(45_000);
  const evidence = product === 'native' ? await runNative(page) : await runReference(page);
  if (!ceremonyOnly) {
    await writeFile(join(home, 'diff-rows.json'), JSON.stringify(evidence.diff_rows));
    delete evidence.diff_rows;
  }
  await writeFile(
    join(report, ceremonyOnly ? 'ceremony.json' : 'result.json'),
    JSON.stringify({ product, browser: browser.version(), ...evidence }, null, 2),
  );
} finally {
  await browser.close();
}

collector?.close();
