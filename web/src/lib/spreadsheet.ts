export interface SpreadsheetCell {
  readonly value: string;
  readonly rawNumeric: number | null;
  readonly kind: "empty" | "number" | "string" | "boolean" | "date" | "error";
}

export interface SpreadsheetSheet {
  readonly name: string;
  readonly rows: readonly (readonly SpreadsheetCell[])[];
  readonly totalRows: number;
  readonly totalCols: number;
  readonly truncatedRows: boolean;
  readonly truncatedCols: boolean;
}

export interface ParsedWorkbook {
  readonly format: "xlsx" | "ods" | "csv" | "tsv";
  readonly sheets: readonly SpreadsheetSheet[];
  readonly truncatedSheets: boolean;
}

export const MAX_SPREADSHEET_FILE_BYTES = 25 * 1024 * 1024;
export const MAX_ZIP_ENTRY_UNCOMPRESSED_BYTES = 64 * 1024 * 1024;
export const MAX_SHEETS = 32;
export const MAX_ROWS_PER_SHEET = 5_000;
export const MAX_COLS_PER_SHEET = 200;

export const EMPTY_CELL: SpreadsheetCell = {
  value: "",
  rawNumeric: null,
  kind: "empty",
};

const utf8Decoder = new TextDecoder("utf-8", { fatal: false });

export function columnIndexToLetters(index: number): string {
  let n = index + 1;
  let out = "";
  while (n > 0) {
    const rem = (n - 1) % 26;
    out = String.fromCharCode(65 + rem) + out;
    n = Math.floor((n - 1) / 26);
  }
  return out || "A";
}

export function columnLettersToIndex(letters: string): number {
  let result = 0;
  const upper = letters.toUpperCase();
  for (let i = 0; i < upper.length; i += 1) {
    const code = upper.charCodeAt(i);
    if (code < 65 || code > 90) {
      return -1;
    }
    result = result * 26 + (code - 64);
  }
  return result - 1;
}

function parseCellRef(ref: string): { readonly col: number; readonly row: number } | null {
  const match = /^([A-Za-z]+)(\d+)$/.exec(ref.trim());
  if (!match) {
    return null;
  }
  const col = columnLettersToIndex(match[1]!);
  const row = Number.parseInt(match[2]!, 10) - 1;
  if (col < 0 || !Number.isFinite(row) || row < 0) {
    return null;
  }
  return { col, row };
}

interface ZipCentralEntry {
  readonly name: string;
  readonly compressionMethod: number;
  readonly compressedSize: number;
  readonly uncompressedSize: number;
  readonly localHeaderOffset: number;
}

function readZipDirectory(bytes: Uint8Array): Map<string, ZipCentralEntry> {
  if (bytes.byteLength < 22) {
    throw new Error("File is too small to be a valid ZIP archive.");
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const minPos = Math.max(0, bytes.byteLength - 65_557);
  let eocdPos = -1;
  for (let pos = bytes.byteLength - 22; pos >= minPos; pos -= 1) {
    if (view.getUint32(pos, true) === 0x06054b50) {
      const commentLen = view.getUint16(pos + 20, true);
      if (pos + 22 + commentLen === bytes.byteLength) {
        eocdPos = pos;
        break;
      }
    }
  }
  if (eocdPos < 0) {
    throw new Error("Invalid archive: ZIP end-of-central-directory record not found.");
  }

  const entryCount = view.getUint16(eocdPos + 10, true);
  const cdSize = view.getUint32(eocdPos + 12, true);
  const cdOffset = view.getUint32(eocdPos + 16, true);
  if (entryCount === 0xffff || cdSize === 0xffffffff || cdOffset === 0xffffffff) {
    throw new Error("ZIP64 spreadsheets are not supported in inline preview.");
  }
  if (cdOffset + cdSize > bytes.byteLength) {
    throw new Error("Invalid archive: ZIP central directory extends past end of file.");
  }

  const entries = new Map<string, ZipCentralEntry>();
  let offset = cdOffset;
  for (let i = 0; i < entryCount; i += 1) {
    if (offset + 46 > bytes.byteLength) {
      throw new Error("Invalid archive: truncated ZIP central directory header.");
    }
    if (view.getUint32(offset, true) !== 0x02014b50) {
      throw new Error("Invalid archive: corrupt ZIP central directory signature.");
    }
    const compressionMethod = view.getUint16(offset + 10, true);
    const compressedSize = view.getUint32(offset + 20, true);
    const uncompressedSize = view.getUint32(offset + 24, true);
    const fileNameLen = view.getUint16(offset + 28, true);
    const extraLen = view.getUint16(offset + 30, true);
    const commentLen = view.getUint16(offset + 32, true);
    const localHeaderOffset = view.getUint32(offset + 42, true);

    const nameStart = offset + 46;
    const nameEnd = nameStart + fileNameLen;
    if (nameEnd > bytes.byteLength) {
      throw new Error("Invalid archive: truncated ZIP entry filename.");
    }
    const rawName = utf8Decoder.decode(bytes.subarray(nameStart, nameEnd));
    const normalizedName = rawName.replace(/\\/g, "/").replace(/^\/+/, "");
    entries.set(normalizedName.toLowerCase(), {
      name: normalizedName,
      compressionMethod,
      compressedSize,
      uncompressedSize,
      localHeaderOffset,
    });
    offset = nameEnd + extraLen + commentLen;
  }
  return entries;
}

async function inflateRawBounded(
  compressed: Uint8Array,
  maxBytes: number,
): Promise<Uint8Array> {
  if (typeof DecompressionStream === "undefined") {
    throw new Error("This browser does not support DecompressionStream for spreadsheet preview.");
  }
  const stream = new DecompressionStream("deflate-raw");
  const writer = stream.writable.getWriter();
  const writePromise = writer
    .write(compressed.slice())
    .then(() => writer.close());

  const reader = stream.readable.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    while (true) {
      const { value, done } = await reader.read();
      if (done) {
        break;
      }
      if (value) {
        total += value.byteLength;
        if (total > maxBytes) {
          await reader.cancel();
          throw new Error("Spreadsheet archive entry exceeds the 64 MB safety limit.");
        }
        chunks.push(value);
      }
    }
  } finally {
    await writePromise.catch(() => undefined);
  }

  const out = new Uint8Array(total);
  let pos = 0;
  for (const chunk of chunks) {
    out.set(chunk, pos);
    pos += chunk.byteLength;
  }
  return out;
}

async function extractZipEntryBytes(
  archive: Uint8Array,
  entries: ReadonlyMap<string, ZipCentralEntry>,
  relPath: string,
): Promise<Uint8Array | null> {
  const key = relPath.replace(/\\/g, "/").replace(/^\/+/, "").toLowerCase();
  const entry = entries.get(key);
  if (!entry) {
    return null;
  }
  if (entry.uncompressedSize > MAX_ZIP_ENTRY_UNCOMPRESSED_BYTES) {
    throw new Error(`Archive entry "${entry.name}" exceeds the 64 MB uncompressed limit.`);
  }
  const view = new DataView(archive.buffer, archive.byteOffset, archive.byteLength);
  const pos = entry.localHeaderOffset;
  if (pos + 30 > archive.byteLength || view.getUint32(pos, true) !== 0x04034b50) {
    throw new Error(`Invalid archive: corrupt local header for "${entry.name}".`);
  }
  const localNameLen = view.getUint16(pos + 26, true);
  const localExtraLen = view.getUint16(pos + 28, true);
  const dataStart = pos + 30 + localNameLen + localExtraLen;
  const dataEnd = dataStart + entry.compressedSize;
  if (dataEnd > archive.byteLength) {
    throw new Error(`Invalid archive: truncated payload for "${entry.name}".`);
  }
  const payload = archive.subarray(dataStart, dataEnd);
  if (entry.compressionMethod === 0) {
    if (payload.byteLength > MAX_ZIP_ENTRY_UNCOMPRESSED_BYTES) {
      throw new Error(`Archive entry "${entry.name}" exceeds the 64 MB safety limit.`);
    }
    return payload.slice();
  }
  if (entry.compressionMethod === 8) {
    return inflateRawBounded(payload, MAX_ZIP_ENTRY_UNCOMPRESSED_BYTES);
  }
  throw new Error(
    `Unsupported ZIP compression method (${entry.compressionMethod}) in "${entry.name}".`,
  );
}

async function extractZipEntryText(
  archive: Uint8Array,
  entries: ReadonlyMap<string, ZipCentralEntry>,
  relPath: string,
): Promise<string | null> {
  const raw = await extractZipEntryBytes(archive, entries, relPath);
  return raw ? utf8Decoder.decode(raw) : null;
}

function parseXmlDocument(xml: string, label: string): Document {
  if (typeof DOMParser === "undefined") {
    throw new Error("DOMParser is not available in this environment.");
  }
  const doc = new DOMParser().parseFromString(xml, "application/xml");
  const errEl = doc.getElementsByTagName("parsererror")[0];
  if (errEl) {
    throw new Error(`Failed parsing ${label} XML.`);
  }
  return doc;
}

function getElementsByLocalName(root: Document | Element, localName: string): Element[] {
  const result: Element[] = [];
  const all = root.getElementsByTagName("*");
  for (let i = 0; i < all.length; i += 1) {
    const el = all[i]!;
    if (el.localName === localName || el.tagName === localName) {
      result.push(el);
    }
  }
  return result;
}

function directChildrenByLocalName(parent: Element, localName: string): Element[] {
  const result: Element[] = [];
  for (let i = 0; i < parent.children.length; i += 1) {
    const child = parent.children[i]!;
    if (child.localName === localName || child.tagName === localName) {
      result.push(child);
    }
  }
  return result;
}

function firstDirectChildByLocalName(parent: Element, localName: string): Element | null {
  for (let i = 0; i < parent.children.length; i += 1) {
    const child = parent.children[i]!;
    if (child.localName === localName || child.tagName === localName) {
      return child;
    }
  }
  return null;
}

function getAttrByLocalName(el: Element, localName: string): string | null {
  const direct = el.getAttribute(localName);
  if (direct !== null) {
    return direct;
  }
  for (let i = 0; i < el.attributes.length; i += 1) {
    const attr = el.attributes[i]!;
    if (attr.localName === localName) {
      return attr.value;
    }
  }
  return null;
}

type DateFormatKind = "none" | "date" | "time" | "datetime";

function classifyNumberFormat(numFmtId: number, customCode?: string): DateFormatKind {
  if ((numFmtId >= 14 && numFmtId <= 17) || numFmtId === 27 || numFmtId === 30) {
    return "date";
  }
  if ((numFmtId >= 18 && numFmtId <= 21) || (numFmtId >= 45 && numFmtId <= 47)) {
    return "time";
  }
  if (numFmtId === 22) {
    return "datetime";
  }
  if (!customCode) {
    return "none";
  }
  const stripped = customCode
    .replace(/"[^"]*"/g, "")
    .replace(/\[[^\]]*\]/g, "")
    .replace(/\\./g, "")
    .toLowerCase();
  const hasDate = /[yd]/.test(stripped);
  const hasTime = /[hs]/.test(stripped) || stripped.includes("am/pm") || stripped.includes("a/p");
  if (hasDate && hasTime) {
    return "datetime";
  }
  if (hasDate) {
    return "date";
  }
  if (hasTime) {
    return "time";
  }
  return "none";
}

function pad2(n: number): string {
  return String(n).padStart(2, "0");
}

function formatExcelSerialDate(serial: number, kind: DateFormatKind, date1904: boolean): string {
  if (!Number.isFinite(serial)) {
    return String(serial);
  }
  const wholeDays = Math.floor(serial);
  const fracDay = serial - wholeDays;
  const totalSecs = Math.round(fracDay * 86_400);
  const carryDays = Math.floor(totalSecs / 86_400);
  const secsInDay = ((totalSecs % 86_400) + 86_400) % 86_400;
  const hours = Math.floor(secsInDay / 3600);
  const mins = Math.floor((secsInDay % 3600) / 60);
  const secs = secsInDay % 60;

  if (kind === "time") {
    return `${pad2(hours)}:${pad2(mins)}:${pad2(secs)}`;
  }

  let utcMs: number;
  if (date1904) {
    utcMs = Date.UTC(1904, 0, 1) + (wholeDays + carryDays) * 86_400_000;
  } else {
    // why: Excel's 1900 date system inherits Lotus 1-2-3's leap-year bug (serial 60 is 1900-02-29), so serials >= 60 align against 1899-12-30
    const adjusted = wholeDays + carryDays;
    if (adjusted < 60) {
      utcMs = Date.UTC(1899, 11, 31) + adjusted * 86_400_000;
    } else {
      utcMs = Date.UTC(1899, 11, 30) + adjusted * 86_400_000;
    }
  }
  const dt = new Date(utcMs);
  const datePart = `${dt.getUTCFullYear()}-${pad2(dt.getUTCMonth() + 1)}-${pad2(dt.getUTCDate())}`;
  if (kind === "datetime" || (kind === "date" && secsInDay > 0)) {
    return secs > 0
      ? `${datePart} ${pad2(hours)}:${pad2(mins)}:${pad2(secs)}`
      : `${datePart} ${pad2(hours)}:${pad2(mins)}`;
  }
  return datePart;
}

function formatNumericDisplay(raw: string, num: number): string {
  const trimmed = raw.trim();
  if (trimmed.length > 0 && !/[eE]/.test(trimmed) && trimmed.length <= 16) {
    return trimmed;
  }
  return String(num);
}

function resolveXlsxTargetPath(target: string): string {
  const clean = target.replace(/\\/g, "/");
  if (clean.startsWith("/")) {
    return clean.replace(/^\/+/, "");
  }
  if (clean.startsWith("xl/")) {
    return clean;
  }
  const parts = `xl/${clean}`.split("/");
  const resolved: string[] = [];
  for (const part of parts) {
    if (!part || part === ".") {
      continue;
    }
    if (part === "..") {
      resolved.pop();
    } else {
      resolved.push(part);
    }
  }
  return resolved.join("/");
}

export async function parseXlsx(bytes: Uint8Array): Promise<ParsedWorkbook> {
  if (bytes.byteLength > MAX_SPREADSHEET_FILE_BYTES) {
    throw new Error("Workbook exceeds the 25 MB inline preview limit.");
  }
  const entries = readZipDirectory(bytes);

  const workbookXml = await extractZipEntryText(bytes, entries, "xl/workbook.xml");
  if (!workbookXml) {
    throw new Error("Invalid .xlsx file: xl/workbook.xml is missing.");
  }
  const wbDoc = parseXmlDocument(workbookXml, "xl/workbook.xml");
  const wbPr = getElementsByLocalName(wbDoc, "workbookPr")[0];
  const date1904Attr = wbPr?.getAttribute("date1904")?.toLowerCase();
  const date1904 = date1904Attr === "1" || date1904Attr === "true";

  const relsXml = await extractZipEntryText(bytes, entries, "xl/_rels/workbook.xml.rels");
  const relMap = new Map<string, string>();
  if (relsXml) {
    const relsDoc = parseXmlDocument(relsXml, "xl/_rels/workbook.xml.rels");
    for (const rel of getElementsByLocalName(relsDoc, "Relationship")) {
      const id = rel.getAttribute("Id");
      const target = rel.getAttribute("Target");
      if (id && target) {
        relMap.set(id, resolveXlsxTargetPath(target));
      }
    }
  }

  const sharedStrings: string[] = [];
  const ssXml = await extractZipEntryText(bytes, entries, "xl/sharedStrings.xml");
  if (ssXml) {
    const ssDoc = parseXmlDocument(ssXml, "xl/sharedStrings.xml");
    for (const si of getElementsByLocalName(ssDoc, "si")) {
      const tNodes = getElementsByLocalName(si, "t");
      let text = "";
      for (const t of tNodes) {
        text += t.textContent ?? "";
      }
      sharedStrings.push(text);
    }
  }

  const xfDateKinds: DateFormatKind[] = [];
  const stylesXml = await extractZipEntryText(bytes, entries, "xl/styles.xml");
  if (stylesXml) {
    const stylesDoc = parseXmlDocument(stylesXml, "xl/styles.xml");
    const customFmts = new Map<number, string>();
    for (const nf of getElementsByLocalName(stylesDoc, "numFmt")) {
      const id = Number.parseInt(nf.getAttribute("numFmtId") ?? "", 10);
      const code = nf.getAttribute("formatCode") ?? "";
      if (Number.isFinite(id)) {
        customFmts.set(id, code);
      }
    }
    const cellXfs = getElementsByLocalName(stylesDoc, "cellXfs")[0];
    if (cellXfs) {
      for (const xf of directChildrenByLocalName(cellXfs, "xf")) {
        const fmtId = Number.parseInt(xf.getAttribute("numFmtId") ?? "0", 10);
        const kind = Number.isFinite(fmtId)
          ? classifyNumberFormat(fmtId, customFmts.get(fmtId))
          : "none";
        xfDateKinds.push(kind);
      }
    }
  }

  const sheetEls = getElementsByLocalName(wbDoc, "sheet");
  const truncatedSheets = sheetEls.length > MAX_SHEETS;
  const sheetsToLoad = sheetEls.slice(0, MAX_SHEETS);
  const sheets: SpreadsheetSheet[] = [];

  for (let sIdx = 0; sIdx < sheetsToLoad.length; sIdx += 1) {
    const sheetEl = sheetsToLoad[sIdx]!;
    const name = sheetEl.getAttribute("name")?.trim() || `Sheet ${sIdx + 1}`;
    const rId =
      sheetEl.getAttributeNS(
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
        "id",
      ) ??
      sheetEl.getAttribute("r:id") ??
      getAttrByLocalName(sheetEl, "id");
    const targetPath = (rId ? relMap.get(rId) : undefined) ?? `xl/worksheets/sheet${sIdx + 1}.xml`;
    const sheetXml = await extractZipEntryText(bytes, entries, targetPath);
    if (!sheetXml) {
      sheets.push({
        name,
        rows: [],
        totalRows: 0,
        totalCols: 0,
        truncatedRows: false,
        truncatedCols: false,
      });
      continue;
    }

    const sheetDoc = parseXmlDocument(sheetXml, targetPath);
    const sheetData = getElementsByLocalName(sheetDoc, "sheetData")[0];
    const rowEls = sheetData ? directChildrenByLocalName(sheetData, "row") : [];

    const rowMap = new Map<number, Map<number, SpreadsheetCell>>();
    let maxRowIdx = -1;
    let maxColIdx = -1;
    let truncatedRows = false;
    let truncatedCols = false;
    let nextRowIdx = 0;

    for (const rowEl of rowEls) {
      const rAttr = rowEl.getAttribute("r");
      const parsedRow = rAttr ? Number.parseInt(rAttr, 10) - 1 : nextRowIdx;
      const rowIdx = Number.isFinite(parsedRow) && parsedRow >= 0 ? parsedRow : nextRowIdx;
      nextRowIdx = rowIdx + 1;
      if (rowIdx > maxRowIdx) {
        maxRowIdx = rowIdx;
      }
      if (rowIdx >= MAX_ROWS_PER_SHEET) {
        truncatedRows = true;
        continue;
      }

      const cellEls = directChildrenByLocalName(rowEl, "c");
      let nextColIdx = 0;
      for (const cellEl of cellEls) {
        const refAttr = cellEl.getAttribute("r");
        const parsedRef = refAttr ? parseCellRef(refAttr) : null;
        const colIdx = parsedRef ? parsedRef.col : nextColIdx;
        nextColIdx = colIdx + 1;
        if (colIdx > maxColIdx) {
          maxColIdx = colIdx;
        }
        if (colIdx >= MAX_COLS_PER_SHEET) {
          truncatedCols = true;
          continue;
        }

        const cellType = cellEl.getAttribute("t") ?? "";
        const styleIdx = Number.parseInt(cellEl.getAttribute("s") ?? "-1", 10);
        const vEl = firstDirectChildByLocalName(cellEl, "v");
        const vText = vEl?.textContent ?? "";

        let cell: SpreadsheetCell = EMPTY_CELL;
        if (cellType === "s") {
          const idx = Number.parseInt(vText, 10);
          const resolved = Number.isFinite(idx) && idx >= 0 ? (sharedStrings[idx] ?? "") : "";
          cell =
            resolved.length > 0
              ? { value: resolved, rawNumeric: null, kind: "string" }
              : EMPTY_CELL;
        } else if (cellType === "inlineStr") {
          const isEl = firstDirectChildByLocalName(cellEl, "is");
          let inlineVal = "";
          if (isEl) {
            for (const t of getElementsByLocalName(isEl, "t")) {
              inlineVal += t.textContent ?? "";
            }
          }
          cell =
            inlineVal.length > 0
              ? { value: inlineVal, rawNumeric: null, kind: "string" }
              : EMPTY_CELL;
        } else if (cellType === "str") {
          cell =
            vText.length > 0 ? { value: vText, rawNumeric: null, kind: "string" } : EMPTY_CELL;
        } else if (cellType === "b") {
          cell = {
            value: vText.trim() === "1" || vText.trim().toLowerCase() === "true" ? "TRUE" : "FALSE",
            rawNumeric: null,
            kind: "boolean",
          };
        } else if (cellType === "e") {
          cell = { value: vText || "#ERR", rawNumeric: null, kind: "error" };
        } else if (vText.trim().length > 0) {
          const num = Number(vText);
          if (Number.isFinite(num)) {
            const dateKind =
              styleIdx >= 0 && styleIdx < xfDateKinds.length ? xfDateKinds[styleIdx]! : "none";
            if (dateKind !== "none") {
              cell = {
                value: formatExcelSerialDate(num, dateKind, date1904),
                rawNumeric: null,
                kind: "date",
              };
            } else {
              cell = {
                value: formatNumericDisplay(vText, num),
                rawNumeric: num,
                kind: "number",
              };
            }
          } else {
            cell = { value: vText, rawNumeric: null, kind: "string" };
          }
        }

        if (cell.kind !== "empty") {
          let cols = rowMap.get(rowIdx);
          if (!cols) {
            cols = new Map<number, SpreadsheetCell>();
            rowMap.set(rowIdx, cols);
          }
          cols.set(colIdx, cell);
        }
      }
    }

    const totalRows = maxRowIdx + 1;
    const totalCols = maxColIdx + 1;
    const renderRows = Math.min(totalRows, MAX_ROWS_PER_SHEET);
    const renderCols = Math.min(totalCols, MAX_COLS_PER_SHEET);
    const denseRows: SpreadsheetCell[][] = [];
    for (let r = 0; r < renderRows; r += 1) {
      const cols = rowMap.get(r);
      const rowArr: SpreadsheetCell[] = Array.from({ length: renderCols }, () => EMPTY_CELL);
      if (cols) {
        for (const [cIdx, cell] of cols) {
          if (cIdx < renderCols) {
            rowArr[cIdx] = cell;
          }
        }
      }
      denseRows.push(rowArr);
    }

    sheets.push({
      name,
      rows: denseRows,
      totalRows,
      totalCols,
      truncatedRows,
      truncatedCols,
    });
  }

  return {
    format: "xlsx",
    sheets,
    truncatedSheets,
  };
}

export async function parseOds(bytes: Uint8Array): Promise<ParsedWorkbook> {
  if (bytes.byteLength > MAX_SPREADSHEET_FILE_BYTES) {
    throw new Error("Spreadsheet exceeds the 25 MB inline preview limit.");
  }
  const entries = readZipDirectory(bytes);
  const contentXml = await extractZipEntryText(bytes, entries, "content.xml");
  if (!contentXml) {
    throw new Error("Invalid .ods file: content.xml is missing.");
  }
  const doc = parseXmlDocument(contentXml, "content.xml");
  const tableEls = getElementsByLocalName(doc, "table");
  const truncatedSheets = tableEls.length > MAX_SHEETS;
  const tablesToLoad = tableEls.slice(0, MAX_SHEETS);
  const sheets: SpreadsheetSheet[] = [];

  for (let tIdx = 0; tIdx < tablesToLoad.length; tIdx += 1) {
    const tableEl = tablesToLoad[tIdx]!;
    const name = getAttrByLocalName(tableEl, "name")?.trim() || `Sheet ${tIdx + 1}`;
    const rowEls = directChildrenByLocalName(tableEl, "table-row");

    const rawRows: SpreadsheetCell[][] = [];
    let pendingBlankRows = 0;
    let totalRows = 0;
    let totalCols = 0;
    let truncatedRows = false;
    let truncatedCols = false;

    for (const rowEl of rowEls) {
      const repeatRowRaw = Number.parseInt(
        getAttrByLocalName(rowEl, "number-rows-repeated") ?? "1",
        10,
      );
      const repeatRows =
        Number.isFinite(repeatRowRaw) && repeatRowRaw > 0 ? repeatRowRaw : 1;

      const parsedRow: SpreadsheetCell[] = [];
      let pendingBlankCols = 0;
      let rowHasValue = false;
      let rowColCount = 0;

      for (let i = 0; i < rowEl.children.length; i += 1) {
        const cellEl = rowEl.children[i]!;
        if (cellEl.localName !== "table-cell" && cellEl.localName !== "covered-table-cell") {
          continue;
        }
        const repeatColRaw = Number.parseInt(
          getAttrByLocalName(cellEl, "number-columns-repeated") ?? "1",
          10,
        );
        const repeatCols =
          Number.isFinite(repeatColRaw) && repeatColRaw > 0 ? repeatColRaw : 1;

        const pNodes = getElementsByLocalName(cellEl, "p");
        const displayText = pNodes.map((p) => p.textContent ?? "").join("\n");
        const valueType = getAttrByLocalName(cellEl, "value-type") ?? "";
        const numericAttr = getAttrByLocalName(cellEl, "value");
        const dateAttr = getAttrByLocalName(cellEl, "date-value");
        const boolAttr = getAttrByLocalName(cellEl, "boolean-value");

        let cell: SpreadsheetCell = EMPTY_CELL;
        if (valueType === "float" || valueType === "currency" || valueType === "percentage") {
          const num = numericAttr !== null ? Number(numericAttr) : Number(displayText);
          if (Number.isFinite(num)) {
            cell = {
              value: displayText.length > 0 ? displayText : String(num),
              rawNumeric: num,
              kind: "number",
            };
          } else if (displayText.length > 0) {
            cell = { value: displayText, rawNumeric: null, kind: "string" };
          }
        } else if (valueType === "date") {
          const val = displayText.length > 0 ? displayText : (dateAttr ?? "");
          if (val.length > 0) {
            cell = { value: val, rawNumeric: null, kind: "date" };
          }
        } else if (valueType === "boolean") {
          const val =
            displayText.length > 0
              ? displayText.toUpperCase()
              : boolAttr === "true"
                ? "TRUE"
                : "FALSE";
          cell = { value: val, rawNumeric: null, kind: "boolean" };
        } else if (displayText.length > 0) {
          cell = { value: displayText, rawNumeric: null, kind: "string" };
        }

        if (cell.kind === "empty") {
          pendingBlankCols += repeatCols;
          continue;
        }

        rowHasValue = true;
        if (pendingBlankCols > 0) {
          const blanksToPush = Math.min(pendingBlankCols, Math.max(0, MAX_COLS_PER_SHEET - parsedRow.length));
          for (let b = 0; b < blanksToPush; b += 1) {
            parsedRow.push(EMPTY_CELL);
          }
          rowColCount += pendingBlankCols;
          pendingBlankCols = 0;
        }

        const boundedRepeat = Math.min(repeatCols, MAX_COLS_PER_SHEET);
        for (let r = 0; r < boundedRepeat; r += 1) {
          if (parsedRow.length < MAX_COLS_PER_SHEET) {
            parsedRow.push(cell);
          } else {
            truncatedCols = true;
          }
        }
        rowColCount += repeatCols;
        if (rowColCount > MAX_COLS_PER_SHEET) {
          truncatedCols = true;
        }
      }

      if (!rowHasValue) {
        pendingBlankRows += repeatRows;
        continue;
      }

      if (pendingBlankRows > 0) {
        totalRows += pendingBlankRows;
        const blanksToAdd = Math.min(
          pendingBlankRows,
          Math.max(0, MAX_ROWS_PER_SHEET - rawRows.length),
        );
        for (let b = 0; b < blanksToAdd; b += 1) {
          rawRows.push([]);
        }
        if (rawRows.length >= MAX_ROWS_PER_SHEET) {
          truncatedRows = true;
        }
        pendingBlankRows = 0;
      }

      if (rowColCount > totalCols) {
        totalCols = rowColCount;
      }
      totalRows += repeatRows;
      const rowsToEmit = Math.min(repeatRows, Math.max(0, MAX_ROWS_PER_SHEET - rawRows.length));
      for (let r = 0; r < rowsToEmit; r += 1) {
        rawRows.push(parsedRow.slice());
      }
      if (totalRows > MAX_ROWS_PER_SHEET) {
        truncatedRows = true;
      }
    }

    const renderCols = Math.min(totalCols, MAX_COLS_PER_SHEET);
    const normalizedRows = rawRows.map((row) => {
      if (row.length === renderCols) {
        return row;
      }
      if (row.length > renderCols) {
        return row.slice(0, renderCols);
      }
      return [
        ...row,
        ...Array.from({ length: renderCols - row.length }, () => EMPTY_CELL),
      ];
    });

    sheets.push({
      name,
      rows: normalizedRows,
      totalRows,
      totalCols,
      truncatedRows,
      truncatedCols,
    });
  }

  return {
    format: "ods",
    sheets,
    truncatedSheets,
  };
}

function classifyDelimitedValue(raw: string): SpreadsheetCell {
  if (raw.length === 0) {
    return EMPTY_CELL;
  }
  const trimmed = raw.trim();
  if (trimmed.length === 0) {
    return { value: raw, rawNumeric: null, kind: "string" };
  }
  const lower = trimmed.toLowerCase();
  if (lower === "true" || lower === "false") {
    return { value: trimmed.toUpperCase(), rawNumeric: null, kind: "boolean" };
  }
  if (/^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$/.test(trimmed)) {
    const num = Number(trimmed);
    if (Number.isFinite(num)) {
      return { value: trimmed, rawNumeric: num, kind: "number" };
    }
  }
  return { value: raw, rawNumeric: null, kind: "string" };
}

export function parseDelimited(
  text: string,
  delimiter: "," | "\t",
  sheetName = "Sheet1",
): ParsedWorkbook {
  const input = text.startsWith("\uFEFF") ? text.slice(1) : text;
  const rows: SpreadsheetCell[][] = [];
  let currentRow: SpreadsheetCell[] = [];
  let field = "";
  let inQuotes = false;
  let totalRows = 0;
  let totalCols = 0;
  let currentColCount = 0;
  let truncatedRows = false;
  let truncatedCols = false;

  const pushField = () => {
    currentColCount += 1;
    if (currentColCount <= MAX_COLS_PER_SHEET) {
      currentRow.push(classifyDelimitedValue(field));
    } else {
      truncatedCols = true;
    }
    field = "";
  };

  const pushRow = () => {
    totalRows += 1;
    if (currentColCount > totalCols) {
      totalCols = currentColCount;
    }
    if (rows.length < MAX_ROWS_PER_SHEET) {
      rows.push(currentRow);
    } else {
      truncatedRows = true;
    }
    currentRow = [];
    currentColCount = 0;
  };

  for (let i = 0; i < input.length; i += 1) {
    const ch = input[i]!;
    if (inQuotes) {
      if (ch === '"') {
        if (input[i + 1] === '"') {
          field += '"';
          i += 1;
        } else {
          inQuotes = false;
        }
      } else {
        field += ch;
      }
      continue;
    }

    if (ch === '"' && field.length === 0) {
      inQuotes = true;
    } else if (ch === delimiter) {
      pushField();
    } else if (ch === "\r") {
      pushField();
      pushRow();
      if (input[i + 1] === "\n") {
        i += 1;
      }
    } else if (ch === "\n") {
      pushField();
      pushRow();
    } else {
      field += ch;
    }
  }

  if (field.length > 0 || currentRow.length > 0 || inQuotes) {
    pushField();
    pushRow();
  }

  const renderCols = Math.min(totalCols, MAX_COLS_PER_SHEET);
  const normalizedRows = rows.map((row) => {
    if (row.length === renderCols) {
      return row;
    }
    if (row.length > renderCols) {
      return row.slice(0, renderCols);
    }
    return [
      ...row,
      ...Array.from({ length: renderCols - row.length }, () => EMPTY_CELL),
    ];
  });

  return {
    format: delimiter === "\t" ? "tsv" : "csv",
    sheets: [
      {
        name: sheetName,
        rows: normalizedRows,
        totalRows,
        totalCols,
        truncatedRows,
        truncatedCols,
      },
    ],
    truncatedSheets: false,
  };
}
