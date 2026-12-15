import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { writeFileSync } from 'node:fs';
import { mkdir, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { isDeepStrictEqual } from 'node:util';
import { startService, fixtureReply } from '../web-product/service.mjs';
import { png } from '../web-product/png.mjs';
import { finishFixture } from '../web-product/cleanup.mjs';
import {
  chooseConversationAction,
  connectWithLocalLaunch,
  launchBrowserOptions,
  protocols,
  fixtureDefaultWorkspace,
  rsiApi,
  waitForWorkbench,
} from '../web-product/workbench-browser.mjs';
import { fillReferenceSeed } from './idle-workbench.mjs';
import { configureReferenceWorkspace, launchShell } from './shell-process.mjs';
import { observeBrowserOperations, readBrowserCalls } from './browser-operations.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const { strToU8, zipSync, zlibSync } = createRequire(new URL('../../../apps/web/package.json', import.meta.url))('fflate');

const officeArchive = entries => zipSync(entries, { mtime: new Date(2000, 0, 1) });

const [product, home, reference, binary, assets, report] = process.argv.slice(2);
const ceremonyOnly = process.argv.includes('--ceremony');
const captureScreenshots = process.argv.includes('--screenshots');

const WARMUP = 1;
const SAMPLES = 5;
const ROUNDS = WARMUP + SAMPLES;
const HOLD_PROMPT = 'UI Goal hold for diff capture';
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
    work_equivalent: Object.fromEntries(modes.map(mode => [mode, true])),
  };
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
  if (window === top) {
    document.addEventListener('click', () => {
      window.__previewClick = performance.timeOrigin + performance.now();
    }, true);
    return;
  }
  if (location.pathname !== '/preview-local.html') return;
  addEventListener('message', event => {
    if (event.source !== parent || !event.data?.name) return;
    const { name } = event.data;
    const check = () => {
      const image = document.querySelector('img.preview-image');
      const ready = document.querySelector(
        '[data-page-index="1"][data-rendered="1"] canvas, .ooxml-page, [role="gridcell"], ' +
        'article.md-body pre code, pre.code-pre[data-highlighted]',
      ) || document.querySelector('.html-sandbox-host')?.shadowRoot.querySelector('h1') ||
        (image?.complete && image.naturalWidth > 0);
      if (ready) {
        window.__previewFrame = { name, at: performance.timeOrigin + performance.now() };
      } else {
        requestAnimationFrame(check);
      }
    };
    requestAnimationFrame(check);
  });
}

async function nativePreviewElapsed(page, filename) {
  const started = await page.evaluate(() => window.__previewClick);
  const host = await page.locator('.rsi-file-viewer iframe:visible').elementHandle();
  const frame = await host.contentFrame();
  const end = await frame.waitForFunction(
    name => window.__previewFrame?.name === name && window.__previewFrame.at,
    filename,
  );
  const elapsed = await end.jsonValue() - started;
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
  const frame = page.locator('.rsi-file-preview').frameLocator('iframe');
  if (mode === 'pdf') {
    await frame.locator('[data-preview-format="pdf"][data-total-pages="900"]').waitFor({ state: 'attached' });
    await frame.locator('[data-preview-format="pdf"] [data-page-index="1"][data-rendered="1"] canvas').waitFor({ state: 'visible' });
    const check = await frame.locator('[data-preview-format="pdf"]').evaluate((root, expected) => {
      const c1 = root.querySelector('[data-page-index="1"][data-rendered="1"] canvas');
      const totalPages = Number(root.dataset.totalPages || '0');
      const text = root.querySelector('[data-page-index="1"] .pdf-text-layer')?.textContent || '';
      return {
        ok: Boolean(c1 && c1.width > 0 && totalPages === 900 && text.includes(expected)),
        totalPages,
        width: c1?.width ?? 0,
      };
    }, `PDF_BENCH_ROUND_${roundIdx}_PAGE_1`);
    return check.ok;
  }
  if (mode === 'csv' || mode === 'xlsx') return verifySheet(frame, mode, roundIdx);
  if (mode === 'pptx' || mode === 'docx') {
    return verifyPages(frame.locator(`[data-preview-format="${mode}"]`), mode, roundIdx);
  }
  if (mode === 'html') return validHtml(frame.locator('.html-sandbox-host'), roundIdx);
  if (mode === 'png') return validPixels(frame.locator('img.preview-image'), roundIdx);
  if (mode === 'markdown') {
    await frame.locator('article.md-body .md-frontmatter table').waitFor({ state: 'visible' });
    const check = await frame.locator('article.md-body').evaluate((root, expected) => {
      const hasTable = Boolean(root.querySelector('table'));
      const codeCount = root.querySelectorAll('pre code').length;
      const text = root.textContent || '';
      return hasTable && codeCount >= 3 && text.includes(expected);
    }, `MD_ROUND_${roundIdx}`);
    return check;
  }
  if (mode === 'code') {
    await frame.locator('pre.code-pre[data-highlighted]').waitFor({ state: 'visible' });
    const check = await frame.locator('pre.code-pre').evaluate((pre, expected) => {
      const count = Number(pre.dataset.highlighted || '0');
      const text = pre.textContent || '';
      return count > 100 && text.includes(expected);
    }, `CODE_ROUND_${roundIdx}`);
    return check;
  }
  throw new Error(`Unknown format ${mode}`);
}

async function runNative(page) {
  let nativeWorkspace = '';
  let diffMutated = false;
  const nativePatchPrompt =
    process.platform === 'win32' ? 'Please record a PowerShell file edit' : 'Please record an inline patch';
  const service = await startService({
    binary,
    assets,
    report,
    localWeb: true, defaultWorkspace: true,
    onRequest(body) {
      if (ceremonyOnly || diffMutated || !nativeWorkspace) return;
      const messages = body?.messages ?? [];
      const hasPatchPrompt = messages.some(
        m => m.role === 'user' && JSON.stringify(m.content ?? '').includes(nativePatchPrompt),
      );
      const hasToolResult = messages.some(m => m.role === 'tool');
      if (hasPatchPrompt && hasToolResult) {
        diffMutated = true;
        mutateDiffTargetSync(nativeWorkspace);
      }
    },
  });
  nativeWorkspace = service.workspace;
  let failure;
  try {
    await stageWorkspaceFixtures(service.workspace);
    if (!ceremonyOnly) await page.addInitScript(installNativePreviewClock);
    await connectWithLocalLaunch(page, service.launchUrl);
    const workspace = await fixtureDefaultWorkspace(page, service.home);
    const sessionId = 'sess_preview_bench';
    const opened = await rsiApi(page, protocols.session, 'session', 'workspace-conversation', 1, 'mutation', {
      workspace_id: workspace.id,
      fresh: sessionId,
      agent_preset_id: null,
    });
    assert.equal(opened.status, 200);
    await page.reload();
    await waitForWorkbench(page);
    await page.locator(`[data-session-id="${sessionId}"]`).click();

    const editor = page.locator('textarea[name="prompt"]');
    const seedPrompt = 'Storage corpus turn 01';
    await editor.fill(seedPrompt);
    await page.locator('[data-action="send-prompt"]').click();
    await page.locator('.rsi-entry-assistant').filter({ hasText: 'Reviewed: ' + seedPrompt }).last().waitFor();
    await page.locator('[data-action="stop-turn"]').waitFor({ state: 'hidden' });

    if (ceremonyOnly) {
      await readBrowserCalls(page);
      await chooseConversationAction(page, 'button[data-dock-tab="files"]');
      const panel = page.locator('.rsi-file-preview');
      const closePreview = panel.getByRole('button', { name: 'Close file preview', exact: true });
      await panel.getByRole('button', { name: 'engine-0.ts', exact: true }).click();
      assert(await waitNativeFormatReady(page, 'code', 0), 'native ceremony code preview must render');
      await closePreview.click();
      await panel.getByRole('button', { name: 'report-0.pdf', exact: true }).click();
      assert(await waitNativeFormatReady(page, 'pdf', 0), 'native ceremony pdf preview must render');
      await closePreview.click();
      return {
        mode: 'ceremony',
        browser_calls: await readBrowserCalls(page),
      };
    }

    // Trigger a tool turn (pwsh on Windows, apply_patch on Unix) so workspace-review activates and records a-diff-target.ts + card.txt.
    await editor.fill(nativePatchPrompt);
    await page.locator('[data-action="send-prompt"]').click();
    await page.locator('.rsi-entry-assistant').filter({ hasText: 'The tool result has been reviewed.' }).last().waitFor();
    await page.locator('[data-action="stop-turn"]').waitFor({ state: 'hidden' });
    assert(diffMutated, 'native post-tool hook must mutate a-diff-target.ts before turn settlement');
    // Capture can settle after the turn. The open review follows the Session notification.
    await chooseConversationAction(page, 'button[data-dock-tab="review"]');
    await page.locator('#rsi-inspector [data-diff-view="unified"] .rsi-diff-add').filter({ hasText: DIFF_SENTINEL }).first().waitFor({ state: 'visible' });
    await page.locator('#rsi-inspector [data-action="close-inspector"]').click();
    await page.locator('#rsi-inspector').waitFor({ state: 'hidden' });

    const measurements = previewMeasurements();
    const { samples_ms: samples, work_equivalent: workEquivalent } = measurements;

    const inspector = page.locator('#rsi-inspector');
    const closeInspector = inspector.locator('[data-action="close-inspector"]');
    const actionsMenuBtn = page.locator('[data-action="conversation-actions"]');
    const reviewTabBtn = page.locator('button[data-dock-tab="review"]').first();

    async function revealReviewButton() {
      if (!(await reviewTabBtn.isVisible().catch(() => false))) {
        await actionsMenuBtn.click();
        await reviewTabBtn.waitFor({ state: 'visible' });
      }
    }

    // 1a. Unified Diff (1-click open from closed inspector in unified mode)
    for (let i = 0; i < ROUNDS; i++) {
      await revealReviewButton();
      await armInBrowserTimer(page, 'native-unified-diff', DIFF_SENTINEL);
      await reviewTabBtn.click();
      await recordDiff(page, 'unified', i, measurements);
      await closeInspector.click();
      await inspector.waitFor({ state: 'hidden' });
    }

    // 1b. Split Diff (set user's remembered mode to split once untimed, then 1-click open matching Reference)
    await revealReviewButton();
    await reviewTabBtn.click();
    await inspector.locator('button[data-diff-mode="split"]').waitFor({ state: 'visible' });
    await inspector.locator('button[data-diff-mode="split"]').click();
    await inspector.locator('[data-diff-view="split"] [data-diff-side]').first().waitFor({ state: 'visible' });
    await closeInspector.click();
    await inspector.waitFor({ state: 'hidden' });

    for (let i = 0; i < ROUNDS; i++) {
      await revealReviewButton();
      await armInBrowserTimer(page, 'native-split-diff', DIFF_SENTINEL);
      await reviewTabBtn.click();
      await recordDiff(page, 'split', i, measurements);
      await closeInspector.click();
      await inspector.waitFor({ state: 'hidden' });
    }

    // Interleave formats with a distinct file per round in both products.
    await chooseConversationAction(page, 'button[data-dock-tab="files"]');
    const panel = page.locator('.rsi-file-preview');
    const closePreview = panel.getByRole('button', { name: 'Close file preview', exact: true });
    await page.locator('#rsi-file-navigator').waitFor({ state: 'visible' });

    for (let i = 0; i < ROUNDS; i++) {
      for (const spec of formatSpecs) {
        const filename = spec.file(i);
        const btn = panel.getByRole('button', { name: filename, exact: true });
        await btn.waitFor({ state: 'visible' });
        await btn.click();
        const elapsed = await nativePreviewElapsed(page, filename);
        if (captureScreenshots && i === ROUNDS - 1) {
          await page.screenshot({ path: join(report, `${spec.mode}.png`) });
        }
        const ok = await waitNativeFormatReady(page, spec.mode, i);
        if (i >= WARMUP) {
          samples[spec.mode].push(elapsed);
          workEquivalent[spec.mode] &&= ok;
        }
        await closePreview.click();
        await page.locator('#rsi-file-navigator').waitFor({ state: 'visible' });
        await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => resolve())));
      }
    }

    for (let i = WARMUP; i < ROUNDS; i++) {
      await panel.getByRole('button', {name: `report-${i}.pdf`, exact: true}).click();
      const pdf = panel.frameLocator('iframe').locator('[data-preview-format="pdf"]');
      workEquivalent.pdf &&= await verifyPages(pdf, 'pdf', i);
      await closePreview.click();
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

async function referenceToolProvider(workspace) {
  const requests = [];
  let diffMutated = false;
  const server = createServer(async (request, response) => {
    if (request.method !== 'POST' || !request.url.endsWith('/messages')) {
      response.writeHead(404).end();
      return;
    }
    try {
      const chunks = [];
      for await (const chunk of request) chunks.push(chunk);
      const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
      const messages = body.messages ?? [];
      const last = messages.at(-1);
      const input = JSON.stringify(last);
      const allText = JSON.stringify(messages);
      const titleRequest = Array.isArray(last?.content) && last.content.some(
        part => part.type === 'text' && part.text.startsWith('Generate the session title from this JSON array of human messages:'),
      );
      const isPatchTurn = !titleRequest && allText.includes('record an inline patch');
      const hasToolResult = Array.isArray(last?.content) && last.content.some(part => part.type === 'tool_result');
      const seedMatch = input.match(/Storage corpus turn [0-9]+/)?.[0];
      requests.push(titleRequest ? 'title' : isPatchTurn ? (hasToolResult ? 'patch-after-tool' : 'patch-tool') : seedMatch ?? 'auxiliary');

      response.writeHead(200, { 'content-type': 'text/event-stream' });
      const send = event => response.write('event: ' + event.type + '\ndata: ' + JSON.stringify(event) + '\n\n');
      send({
        type: 'message_start',
        message: {
          id: 'fixture-' + requests.length,
          type: 'message',
          role: 'assistant',
          model: body.model,
          content: [],
          usage: { input_tokens: 3, output_tokens: 0 },
        },
      });

      if (isPatchTurn && !hasToolResult) {
        const tools = Array.isArray(body.tools) ? body.tools : [];
        const readTool = tools.find(t => /^read/i.test(t.name)) || tools.find(t => /read/i.test(t.name));
        assert(readTool, `Reference tools list missing read tool: ${JSON.stringify(tools.map(t => t.name))}`);
        const props = Object.keys(readTool.input_schema?.properties || {});
        const pathKey = ['file_path', 'path', 'file', 'target'].find(k => props.includes(k)) || props[0] || 'path';
        const toolInput = { [pathKey]: join(workspace, 'card.txt') };
        send({ type: 'content_block_start', index: 0, content_block: { type: 'tool_use', id: 'toolu_bench_1', name: readTool.name, input: {} } });
        send({ type: 'content_block_delta', index: 0, delta: { type: 'input_json_delta', partial_json: JSON.stringify(toolInput) } });
        send({ type: 'content_block_stop', index: 0 });
        send({ type: 'message_delta', delta: { stop_reason: 'tool_use', stop_sequence: null }, usage: { output_tokens: 12 } });
        send({ type: 'message_stop' });
        response.end();
        return;
      }

      if (isPatchTurn && hasToolResult && !diffMutated) {
        diffMutated = true;
        mutateDiffTargetSync(workspace);
        writeFileSync(join(workspace, 'card.txt'), 'after · 界\n', 'utf8');
      }

      const replyText = isPatchTurn && hasToolResult
        ? 'The tool result has been reviewed.'
        : titleRequest && seedMatch
          ? seedMatch
          : fixtureReply(seedMatch ?? 'auxiliary');
      send({ type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } });
      send({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: replyText } });
      send({ type: 'content_block_stop', index: 0 });
      send({ type: 'message_delta', delta: { stop_reason: 'end_turn', stop_sequence: null }, usage: { output_tokens: 23 } });
      send({ type: 'message_stop' });
      response.end();
    } catch (error) {
      if (!response.headersSent) response.writeHead(400);
      response.end(String(error));
    }
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  return {
    requests,
    origin: 'http://127.0.0.1:' + server.address().port,
    get diffMutated() { return diffMutated; },
    async close() {
      const closed = new Promise(resolve => server.close(resolve));
      server.closeAllConnections();
      await closed;
    },
  };
}

async function runReference(page) {
  const workspace = await configureReferenceWorkspace(home);
  await stageWorkspaceFixtures(workspace);
  const provider = await referenceToolProvider(workspace);
  let shell;
  try {
    shell = launchShell({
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
    await fillReferenceSeed(editor, send, seedPrompt);
    await send.click();
    const deadline = Date.now() + 5_000;
    while (provider.requests.length === 0 && Date.now() < deadline) {
      await new Promise(resolve => setTimeout(resolve, 100));
    }
    if (provider.requests.length === 0 && (await editor.innerText()).trim() === '') {
      await fillReferenceSeed(editor, send, seedPrompt);
      await send.click();
    }
    await page.getByText('Reviewed: ' + seedPrompt, { exact: true }).last().waitFor();

    if (ceremonyOnly) {
      await readBrowserCalls(page);
      await ensureReferenceFilesTree(page);
      await page.locator('[data-files-body]').getByText('engine-0.ts', { exact: true }).first().click();
      assert(await waitReferenceFormatReady(page, 'code', 0), 'reference ceremony code preview must render');
      await closeReferenceActiveTab(page);
      await ensureReferenceFilesTree(page);
      await page.locator('[data-files-body]').getByText('report-0.pdf', { exact: true }).first().click();
      assert(await waitReferenceFormatReady(page, 'pdf', 0), 'reference ceremony pdf preview must render');
      await closeReferenceActiveTab(page);
      return {
        mode: 'ceremony',
        browser_calls: await readBrowserCalls(page),
      };
    }

    // Trigger a tool turn (read on card.txt) so workspace-changes records turn-start vs turn-end Git snapshots
    await editor.fill('Please record an inline patch');
    await send.click();
    await page.getByText('The tool result has been reviewed.', { exact: true }).last().waitFor();
    await page.getByRole('button', { name: 'Stop generating', exact: true }).waitFor({ state: 'hidden' });
    assert(provider.diffMutated, 'reference post-tool hook must mutate a-diff-target.ts before turn settlement');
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
        const ok = await waitReferenceFormatReady(page, spec.mode, i);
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
    }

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
