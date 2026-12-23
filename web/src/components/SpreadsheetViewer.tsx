import { useEffect, useMemo, useState } from "react";
import type { CaptainClient } from "../api/client";
import {
  columnIndexToLetters,
  parseDelimited,
  parseOds,
  parseXlsx,
  type ParsedWorkbook,
  type SpreadsheetCell,
} from "../lib/spreadsheet";

interface Props {
  readonly missionId: string;
  readonly path: string;
  readonly fileName: string;
  readonly extLabel: string;
  readonly sizeBytes: number;
  readonly rev: number;
  readonly textContent?: string | undefined;
  readonly isTruncated?: boolean;
  readonly client: CaptainClient;
  readonly onDownload: () => void;
  readonly downloading?: boolean;
}

function formatBytes(n: number): string {
  if (n < 1024) {
    return `${n} B`;
  }
  if (n < 1024 * 1024) {
    return `${(n / 1024).toFixed(1)} KB`;
  }
  return `${(n / (1024 * 1024)).toFixed(2)} MB`;
}

export function SpreadsheetViewer({
  missionId,
  path,
  fileName,
  extLabel,
  sizeBytes,
  rev,
  textContent,
  isTruncated = false,
  client,
  onDownload,
  downloading = false,
}: Props) {
  const [workbook, setWorkbook] = useState<ParsedWorkbook | null>(null);
  const [loading, setLoading] = useState(true);
  const [parseErr, setParseErr] = useState<string | null>(null);
  const [activeSheetIdx, setActiveSheetIdx] = useState(0);
  const [filterQuery, setFilterQuery] = useState("");
  const [copiedCell, setCopiedCell] = useState<{
    readonly ref: string;
    readonly row: number;
    readonly col: number;
  } | null>(null);

  const isLegacyXls = extLabel === "XLS";
  const isCsvOrTsv = extLabel === "CSV" || extLabel === "TSV";

  useEffect(() => {
    setActiveSheetIdx(0);
    setFilterQuery("");
    setCopiedCell(null);
  }, [missionId, path]);

  useEffect(() => {
    if (isLegacyXls) {
      setWorkbook(null);
      setLoading(false);
      setParseErr(null);
      return;
    }

    if (isCsvOrTsv && textContent !== undefined && !isTruncated) {
      try {
        const parsed = parseDelimited(textContent, extLabel === "TSV" ? "\t" : ",", fileName);
        setWorkbook(parsed);
        setParseErr(null);
      } catch (eObj: unknown) {
        setWorkbook(null);
        setParseErr(eObj instanceof Error ? eObj.message : "Failed parsing delimited file.");
      } finally {
        setLoading(false);
      }
      return;
    }

    const ctrl = new AbortController();
    setLoading(true);
    setParseErr(null);

    void client
      .fetchWorkspaceRawBytes(missionId, path, { signal: ctrl.signal })
      .then(async ({ bytes }) => {
        if (ctrl.signal.aborted) {
          return;
        }
        let parsed: ParsedWorkbook;
        if (extLabel === "XLSX") {
          parsed = await parseXlsx(bytes);
        } else if (extLabel === "ODS") {
          parsed = await parseOds(bytes);
        } else {
          const decoded = new TextDecoder("utf-8", { fatal: false }).decode(bytes);
          parsed = parseDelimited(decoded, extLabel === "TSV" ? "\t" : ",", fileName);
        }
        if (!ctrl.signal.aborted) {
          setWorkbook(parsed);
        }
      })
      .catch((eObj: unknown) => {
        if (!ctrl.signal.aborted) {
          setWorkbook(null);
          setParseErr(eObj instanceof Error ? eObj.message : "Failed parsing spreadsheet.");
        }
      })
      .finally(() => {
        if (!ctrl.signal.aborted) {
          setLoading(false);
        }
      });

    return () => ctrl.abort();
  }, [client, missionId, path, fileName, extLabel, rev, textContent, isTruncated, isLegacyXls, isCsvOrTsv]);

  const activeSheet =
    workbook && workbook.sheets.length > 0
      ? workbook.sheets[Math.min(activeSheetIdx, workbook.sheets.length - 1)] ?? null
      : null;

  const normalizedQuery = filterQuery.trim().toLowerCase();

  const visibleRows = useMemo(() => {
    if (!activeSheet) {
      return [] as { readonly rowIndex: number; readonly cells: readonly SpreadsheetCell[] }[];
    }
    const out: { readonly rowIndex: number; readonly cells: readonly SpreadsheetCell[] }[] = [];
    for (let i = 0; i < activeSheet.rows.length; i += 1) {
      const cells = activeSheet.rows[i]!;
      if (
        normalizedQuery.length === 0 ||
        i === 0 ||
        cells.some((c) => c.value.toLowerCase().includes(normalizedQuery))
      ) {
        out.push({ rowIndex: i, cells });
      }
    }
    return out;
  }, [activeSheet, normalizedQuery]);

  function handleCellClick(rowIndex: number, colIndex: number, cell: SpreadsheetCell) {
    const ref = `${columnIndexToLetters(colIndex)}${rowIndex + 1}`;
    setCopiedCell({ ref, row: rowIndex, col: colIndex });
    void navigator.clipboard?.writeText(cell.value).catch(() => undefined);
    window.setTimeout(() => {
      setCopiedCell((prev) => (prev && prev.ref === ref ? null : prev));
    }, 1500);
  }

  if (isLegacyXls) {
    return (
      <div className="file-pane-media-wrap" data-spreadsheet-viewer="legacy-xls">
        <div className="file-binary-fallback-card">
          <span className="file-ext-badge file-ext-sheet">XLS</span>
          <div className="file-binary-fallback-title">Legacy Excel workbook ({fileName})</div>
          <div className="file-binary-fallback-sub">
            Binary .xls workbooks ({formatBytes(sizeBytes)}) cannot be previewed inline. Download
            the file to open it in Excel, LibreOffice Calc, or Numbers.
          </div>
          <button
            type="button"
            className="btn-pill btn-pill-accent"
            data-action="binary-fallback-download"
            disabled={downloading}
            onClick={onDownload}
          >
            {downloading ? "Downloading..." : "Download .xls"}
          </button>
        </div>
      </div>
    );
  }

  if (loading) {
    return (
      <div className="file-pane-media-wrap" data-spreadsheet-viewer="loading">
        <div className="plane-chat-empty">Parsing spreadsheet...</div>
      </div>
    );
  }

  if (parseErr || !workbook || !activeSheet) {
    return (
      <div className="file-pane-media-wrap" data-spreadsheet-viewer="error">
        <div className="file-binary-fallback-card">
          <span className="file-ext-badge file-ext-sheet">{extLabel}</span>
          <div className="file-binary-fallback-title">Unable to preview {fileName}</div>
          <div className="file-binary-fallback-sub">
            {parseErr ?? "This workbook contains no readable sheets."}
          </div>
          <button
            type="button"
            className="btn-pill btn-pill-accent"
            disabled={downloading}
            onClick={onDownload}
          >
            {downloading ? "Downloading..." : "Download file"}
          </button>
        </div>
      </div>
    );
  }

  const colCount = activeSheet.rows[0]?.length ?? 0;
  const colHeaders = Array.from({ length: colCount }, (_, idx) => columnIndexToLetters(idx));
  const matchedDataRows =
    normalizedQuery.length > 0 ? Math.max(0, visibleRows.length - 1) : activeSheet.rows.length;

  return (
    <div className="sheet-viewer-wrap" data-spreadsheet-viewer={workbook.format}>
      <div className="sheet-toolbar">
        <div className="sheet-search-wrap">
          <input
            type="search"
            className="sheet-search-input"
            aria-label="Filter spreadsheet rows"
            placeholder="Filter rows..."
            value={filterQuery}
            onChange={(e) => setFilterQuery(e.target.value)}
          />
          {filterQuery.length > 0 && (
            <button
              type="button"
              className="sheet-search-clear"
              aria-label="Clear row filter"
              onClick={() => setFilterQuery("")}
            >
              ×
            </button>
          )}
        </div>
        <div className="sheet-toolbar-meta mono">
          {copiedCell ? (
            <span className="sheet-copied-pill" role="status">
              Copied {copiedCell.ref}
            </span>
          ) : (
            <span className="sheet-dims-pill" data-sheet-dims>
              {normalizedQuery.length > 0
                ? `${matchedDataRows.toLocaleString()} match${matchedDataRows === 1 ? "" : "es"} · `
                : ""}
              {activeSheet.totalRows.toLocaleString()} rows ×{" "}
              {activeSheet.totalCols.toLocaleString()} cols
            </span>
          )}
        </div>
      </div>

      {(activeSheet.truncatedRows || activeSheet.truncatedCols || workbook.truncatedSheets) && (
        <div className="sheet-truncation-bar">
          <span>
            Showing{" "}
            {activeSheet.truncatedRows
              ? `first ${activeSheet.rows.length.toLocaleString()} of ${activeSheet.totalRows.toLocaleString()} rows`
              : `${activeSheet.rows.length.toLocaleString()} rows`}
            {activeSheet.truncatedCols
              ? ` · first ${colCount} of ${activeSheet.totalCols} columns`
              : ""}
            {workbook.truncatedSheets ? " · first 32 sheets" : ""}.
          </span>
          <button
            type="button"
            className="file-sandbox-src-link"
            disabled={downloading}
            onClick={onDownload}
          >
            Download full file
          </button>
        </div>
      )}

      {colCount === 0 || activeSheet.rows.length === 0 ? (
        <div className="plane-chat-empty">Sheet &ldquo;{activeSheet.name}&rdquo; is empty.</div>
      ) : (
        <div className="sheet-grid-scroll" data-sheet-grid>
          <table className="sheet-table">
            <thead>
              <tr>
                <th className="sheet-corner-th mono" scope="col">
                  #
                </th>
                {colHeaders.map((letter) => (
                  <th key={letter} className="sheet-col-th mono" scope="col">
                    {letter}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {visibleRows.map(({ rowIndex, cells }) => (
                <tr
                  key={rowIndex}
                  className={rowIndex === 0 ? "sheet-row-header" : undefined}
                >
                  <th className="sheet-row-th mono" scope="row">
                    {rowIndex + 1}
                  </th>
                  {cells.map((cell, colIndex) => {
                    const isCopied =
                      copiedCell !== null &&
                      copiedCell.row === rowIndex &&
                      copiedCell.col === colIndex;
                    const kindClass =
                      cell.kind === "number"
                        ? "sheet-cell-num mono"
                        : cell.kind === "date"
                          ? "sheet-cell-date mono"
                          : cell.kind === "boolean"
                            ? "sheet-cell-bool mono"
                            : cell.kind === "error"
                              ? "sheet-cell-err mono"
                              : "";
                    return (
                      <td
                        key={colIndex}
                        className={`sheet-td ${kindClass} ${isCopied ? "sheet-td-copied" : ""}`}
                        title={
                          cell.value
                            ? `${columnIndexToLetters(colIndex)}${rowIndex + 1}: ${cell.value} (click to copy)`
                            : `${columnIndexToLetters(colIndex)}${rowIndex + 1}`
                        }
                        onClick={() => handleCellClick(rowIndex, colIndex, cell)}
                      >
                        <span className="sheet-cell-text">{cell.value}</span>
                      </td>
                    );
                  })}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      <div className="sheet-tabs-bar" role="tablist" aria-label="Workbook sheets">
        {workbook.sheets.map((sheet, idx) => (
          <button
            key={`${sheet.name}:${idx}`}
            type="button"
            role="tab"
            aria-selected={idx === activeSheetIdx}
            data-sheet-tab={sheet.name}
            className={`sheet-tab-btn ${idx === activeSheetIdx ? "sheet-tab-btn-active" : ""}`}
            onClick={() => setActiveSheetIdx(idx)}
          >
            <span className="sheet-tab-name">{sheet.name}</span>
            <span className="sheet-tab-dim mono">
              {sheet.totalRows}×{sheet.totalCols}
            </span>
          </button>
        ))}
      </div>
    </div>
  );
}
