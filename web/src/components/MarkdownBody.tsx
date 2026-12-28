import { Fragment, memo, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  ForwardFinder,
  classifyTableColumns,
  getParsedMarkdown,
  type MdBlock,
  type MdChunk,
  type ParsedMarkdown,
} from "../lib/markdownBlocks";

export interface MarkdownBodyProps {
  readonly text: string;
  readonly missionId?: string | undefined;
  readonly sharedDir?: string | undefined;
  readonly resolveWorkspaceRawUrl?: ((relPath: string) => string) | undefined;
  readonly onOpenWorkspaceFile?: ((relPath: string) => void) | undefined;
}

interface InlineContext {
  readonly missionId?: string | undefined;
  readonly sharedDir?: string | undefined;
  readonly resolveWorkspaceRawUrl?: ((relPath: string) => string) | undefined;
  readonly onOpenWorkspaceFile?: ((relPath: string) => void) | undefined;
}

const IMAGE_EXT_RE = /\.(?:png|jpe?g|webp|gif|avif|svg|ico|bmp)(?:[?#].*)?$/i;
const VIDEO_EXT_RE = /\.(?:mp4|m4v|webm|mov|ogv)(?:[?#].*)?$/i;
const AUDIO_EXT_RE = /\.(?:mp3|wav|ogg|oga|m4a|aac|flac|opus)(?:[?#].*)?$/i;

export function svgMarkupToDataUri(rawSvg: string): string {
  let normalized = rawSvg.replace(/^\uFEFF/, "").trim();
  const svgTagMatch = normalized.match(/<svg\b[^>]*>/i);
  if (svgTagMatch) {
    let openTag = svgTagMatch[0];
    if (!/\bxmlns\s*=/i.test(openTag)) {
      openTag = openTag.replace(/^<svg\b/i, '<svg xmlns="http://www.w3.org/2000/svg"');
    }
    if (/\bxlink:/i.test(normalized) && !/\bxmlns:xlink\s*=/i.test(openTag)) {
      openTag = openTag.replace(/^<svg\b/i, '<svg xmlns:xlink="http://www.w3.org/1999/xlink"');
    }
    const hasWidth = /\bwidth\s*=/i.test(openTag);
    const hasHeight = /\bheight\s*=/i.test(openTag);
    if (!hasWidth || !hasHeight) {
      const vbMatch = openTag.match(
        /\bviewBox\s*=\s*["']\s*[-+]?\d*\.?\d+[\s,]+[-+]?\d*\.?\d+[\s,]+(\d*\.?\d+)[\s,]+(\d*\.?\d+)\s*["']/i,
      );
      if (vbMatch && vbMatch[1] && vbMatch[2]) {
        const inject = `${hasWidth ? "" : ` width="${vbMatch[1]}"`}${hasHeight ? "" : ` height="${vbMatch[2]}"`}`;
        openTag = openTag.replace(/^<svg\b/i, `<svg${inject}`);
      }
    }
    normalized =
      normalized.slice(0, svgTagMatch.index ?? 0) +
      openTag +
      normalized.slice((svgTagMatch.index ?? 0) + svgTagMatch[0].length);
  }
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(normalized)}`;
}

function isRenderableSvg(code: string): boolean {
  const trimmed = code.trim();
  return /^<(?:!doctype\s+svg|\?xml[^>]*>\s*<svg|svg)\b/i.test(trimmed) && trimmed.includes("</svg>");
}

function extractWorkspaceRelPath(
  rawPath: string,
  missionId?: string,
  sharedDir?: string,
): string | null {
  const normalized = rawPath.replace(/\\/g, "/");
  if (sharedDir) {
    const cleanRoot = sharedDir.replace(/\\/g, "/").replace(/\/+$/, "");
    if (cleanRoot.length > 0 && normalized.startsWith(`${cleanRoot}/`)) {
      const rel = normalized.slice(cleanRoot.length + 1).replace(/^\/+/, "");
      if (rel.length > 0 && !rel.includes("..")) {
        return rel;
      }
    }
  }
  if (missionId) {
    const marker = `/shared/${missionId}/`;
    const idx = normalized.indexOf(marker);
    if (idx !== -1) {
      const rel = normalized.slice(idx + marker.length).replace(/^\/+/, "");
      if (rel.length > 0 && !rel.includes("..")) {
        return rel;
      }
    }
  }
  return null;
}

function parseFileHref(rawHref: string): {
  readonly localPath: string;
  readonly lineTag: string | null;
} | null {
  const trimmed = rawHref.trim();
  if (!trimmed.toLowerCase().startsWith("file://")) {
    return null;
  }
  let rest = trimmed.slice("file://".length);
  if (rest.toLowerCase().startsWith("localhost/")) {
    rest = rest.slice("localhost".length);
  }
  const hashIdx = rest.indexOf("#");
  const rawPath = hashIdx === -1 ? rest : rest.slice(0, hashIdx);
  const rawHash = hashIdx === -1 ? "" : rest.slice(hashIdx + 1).trim();
  let decodedPath = rawPath;
  try {
    decodedPath = decodeURIComponent(rawPath);
  } catch {
    decodedPath = rawPath;
  }
  if (!decodedPath) {
    return null;
  }
  const lineTag = rawHash.length > 0 ? rawHash : null;
  return { localPath: decodedPath, lineTag };
}

function hasControlChars(value: string): boolean {
  for (let idx = 0; idx < value.length; idx += 1) {
    const code = value.charCodeAt(idx);
    if (code <= 0x1f || code === 0x7f) {
      return true;
    }
  }
  return false;
}

function parseRelativeOrLocalHref(
  rawHref: string,
  ctx: InlineContext,
): {
  readonly localPath: string;
  readonly lineTag: string | null;
  readonly workspaceRelPath: string | null;
} | null {
  const trimmed = rawHref.trim();
  if (
    trimmed.length === 0 ||
    trimmed.startsWith("#") ||
    trimmed.startsWith("//") ||
    trimmed.includes("\\") ||
    hasControlChars(trimmed)
  ) {
    return null;
  }
  const hashIdx = trimmed.indexOf("#");
  const rawPath = hashIdx === -1 ? trimmed : trimmed.slice(0, hashIdx);
  const rawHash = hashIdx === -1 ? "" : trimmed.slice(hashIdx + 1).trim();
  if (!rawPath || /^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(rawPath)) {
    return null;
  }
  let decodedPath = rawPath;
  try {
    decodedPath = decodeURIComponent(rawPath);
  } catch {
    decodedPath = rawPath;
  }
  if (!decodedPath || decodedPath.includes("\\") || hasControlChars(decodedPath)) {
    return null;
  }
  const segments = decodedPath.split("/");
  if (segments.some((seg) => seg === "..")) {
    return null;
  }
  const lineTag = rawHash.length > 0 ? rawHash : null;
  if (decodedPath.startsWith("/")) {
    const wsRel = extractWorkspaceRelPath(decodedPath, ctx.missionId, ctx.sharedDir);
    return { localPath: decodedPath, lineTag, workspaceRelPath: wsRel };
  }
  let rel = decodedPath;
  while (rel.startsWith("./")) {
    rel = rel.slice(2);
  }
  rel = rel.replace(/^\/+/, "").replace(/\/+$/, "");
  if (!rel) {
    return null;
  }
  const cleanRoot = ctx.sharedDir?.replace(/\\/g, "/").replace(/\/+$/, "") ?? "";
  const localPath = cleanRoot ? `${cleanRoot}/${rel}` : rel;
  return { localPath, lineTag, workspaceRelPath: rel };
}

function FileLinkChip({
  label,
  localPath,
  lineTag,
  workspaceRelPath,
  onOpenWorkspaceFile,
}: {
  readonly label: string;
  readonly localPath: string;
  readonly lineTag: string | null;
  readonly workspaceRelPath: string | null;
  readonly onOpenWorkspaceFile?: ((relPath: string) => void) | undefined;
}) {
  const [copied, setCopied] = useState(false);
  const cleanLabel =
    label.startsWith("`") && label.endsWith("`") && label.length >= 2
      ? label.slice(1, -1)
      : label;
  const labelIsCode = !/\s/.test(cleanLabel);
  const canOpenWorkspace = Boolean(workspaceRelPath && onOpenWorkspaceFile);
  const copyTarget = lineTag ? `${localPath}#${lineTag}` : localPath;
  const showLineTag = lineTag && !cleanLabel.includes(lineTag);

  function handleClick() {
    if (workspaceRelPath && onOpenWorkspaceFile) {
      onOpenWorkspaceFile(workspaceRelPath);
      return;
    }
    if (typeof navigator !== "undefined" && navigator.clipboard) {
      void navigator.clipboard.writeText(copyTarget).then(() => {
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1400);
      });
    }
  }

  return (
    <button
      type="button"
      className={`md-file-link ${canOpenWorkspace ? "md-file-link-ws" : ""}`}
      data-file-link-path={localPath}
      title={
        canOpenWorkspace
          ? `Open ${workspaceRelPath} in Workspace`
          : `${copyTarget} (click to copy path)`
      }
      onClick={handleClick}
    >
      <span className="md-file-link-icon" aria-hidden="true">
        <svg viewBox="0 0 16 16" width="12" height="12" fill="none">
          <path
            d="M4 1.8h5.3L12.8 5.3v8.9H4V1.8z"
            stroke="currentColor"
            strokeWidth="1.35"
            strokeLinejoin="round"
          />
          <path
            d="M9 1.8v3.7h3.8"
            stroke="currentColor"
            strokeWidth="1.35"
            strokeLinejoin="round"
          />
        </svg>
      </span>
      <span className={`md-file-link-label${labelIsCode ? " mono" : ""}`}>{cleanLabel}</span>
      {showLineTag && <span className="md-file-link-line mono">{lineTag}</span>}
      {copied && <span className="md-file-link-copied">Copied</span>}
    </button>
  );
}

function inlineBrowserLacksH264(): boolean {
  if (typeof document === "undefined") {
    return false;
  }
  const v = document.createElement("video");
  return v.canPlayType('video/mp4; codecs="avc1.42E01E"') === "";
}

function InlineMediaCard({
  kind,
  src,
  alt,
  workspaceRelPath,
  onOpenWorkspaceFile,
}: {
  readonly kind: "video" | "audio";
  readonly src: string;
  readonly alt: string;
  readonly workspaceRelPath?: string | null;
  readonly onOpenWorkspaceFile?: ((relPath: string) => void) | undefined;
}) {
  const canTranscode = src.includes("/workspace/raw");
  const lowerHint = (workspaceRelPath ?? src).toLowerCase();
  const preferTranscode =
    canTranscode &&
    kind === "video" &&
    (lowerHint.endsWith(".mp4") || lowerHint.endsWith(".m4v") || lowerHint.endsWith(".mov")) &&
    inlineBrowserLacksH264();
  const [failed, setFailed] = useState(false);
  const [transcoded, setTranscoded] = useState(preferTranscode);
  const [converting, setConverting] = useState(preferTranscode);

  const effectiveSrc =
    transcoded && canTranscode
      ? `${src}${src.includes("?") ? "&" : "?"}transcode=${kind === "video" ? "webm" : "ogg"}`
      : src;

  if (failed) {
    return (
      <span className="md-img-fallback mono">
        [{kind}: {alt || workspaceRelPath || src}]
      </span>
    );
  }

  return (
    <span className="md-media-card" data-inline-media={kind}>
      {converting && (
        <span className="file-pane-transcode-pill" role="status">
          Converting video for playback...
        </span>
      )}
      {kind === "video" ? (
        <video
          key={effectiveSrc}
          className="md-inline-video"
          controls
          playsInline
          preload="metadata"
          src={effectiveSrc}
          onLoadedMetadata={(e) => {
            if (!transcoded && canTranscode && e.currentTarget.videoWidth === 0) {
              setTranscoded(true);
              setConverting(true);
              return;
            }
            setConverting(false);
          }}
          onLoadedData={() => setConverting(false)}
          onCanPlay={() => setConverting(false)}
          onError={() => {
            if (!transcoded && canTranscode) {
              setTranscoded(true);
              setConverting(true);
              return;
            }
            setConverting(false);
            setFailed(true);
          }}
        />
      ) : (
        <audio
          key={effectiveSrc}
          className="md-inline-audio"
          controls
          preload="metadata"
          src={effectiveSrc}
          onError={() => {
            if (!transcoded && canTranscode) {
              setTranscoded(true);
              return;
            }
            setFailed(true);
          }}
        />
      )}
      {(alt || workspaceRelPath) && (
        <span className="md-media-caption">
          <span className="mono">{alt || workspaceRelPath}</span>
          {workspaceRelPath && onOpenWorkspaceFile && (
            <button
              type="button"
              className="md-media-open-btn"
              onClick={() => onOpenWorkspaceFile(workspaceRelPath)}
            >
              Open in pane
            </button>
          )}
        </span>
      )}
    </span>
  );
}

function InlineImageCard({
  src,
  alt,
  workspaceRelPath,
  onOpenWorkspaceFile,
}: {
  readonly src: string;
  readonly alt: string;
  readonly workspaceRelPath?: string | null;
  readonly onOpenWorkspaceFile?: ((relPath: string) => void) | undefined;
}) {
  const [failed, setFailed] = useState(false);

  if (failed) {
    return (
      <span className="md-img-fallback mono">
        [image: {alt || workspaceRelPath || src}]
      </span>
    );
  }

  return (
    <span className="md-inline-img-wrap">
      <button
        type="button"
        className={`md-inline-img-btn ${workspaceRelPath && onOpenWorkspaceFile ? "md-inline-img-clickable" : ""}`}
        title={
          workspaceRelPath && onOpenWorkspaceFile
            ? `Open ${workspaceRelPath} in Workspace pane`
            : alt || "Image"
        }
        onClick={() => {
          if (workspaceRelPath && onOpenWorkspaceFile) {
            onOpenWorkspaceFile(workspaceRelPath);
          }
        }}
      >
        <img
          className="md-inline-img"
          src={src}
          alt={alt || workspaceRelPath || "Shared image"}
          loading="lazy"
          referrerPolicy="no-referrer"
          onError={() => setFailed(true)}
        />
      </button>
      {(alt || workspaceRelPath) && (
        <span className="md-inline-img-caption">{alt || workspaceRelPath}</span>
      )}
    </span>
  );
}

interface CodeBlockProps {
  readonly lang: string;
  readonly code: string;
}

function CodeBlock({ lang, code }: CodeBlockProps) {
  const normalizedLang = lang.trim().toLowerCase();
  const canSvgPreview = normalizedLang === "svg" && isRenderableSvg(code);
  const canHtmlPreview =
    (normalizedLang === "html" || normalizedLang === "htm") && code.trim().length > 0;
  const canPreview = canSvgPreview || canHtmlPreview;
  const [viewMode, setViewMode] = useState<"preview" | "code">(
    canSvgPreview ? "preview" : "code",
  );
  const [copied, setCopied] = useState(false);

  function handleCopy() {
    if (typeof navigator !== "undefined" && navigator.clipboard) {
      void navigator.clipboard.writeText(code).then(() => {
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1600);
      });
    }
  }

  return (
    <div className="md-code-block" data-code-lang={normalizedLang || "code"}>
      <div className="md-code-head">
        <span className="md-code-lang mono">{lang || "code"}</span>
        <div className="md-code-actions">
          {canPreview && (
            <div className="md-code-toggle" role="tablist" aria-label="Snippet view">
              <button
                type="button"
                role="tab"
                aria-selected={viewMode === "preview"}
                data-inline-preview-tab="preview"
                className={`md-code-toggle-btn ${viewMode === "preview" ? "md-code-toggle-active" : ""}`}
                onClick={() => setViewMode("preview")}
              >
                Preview
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={viewMode === "code"}
                data-inline-preview-tab="code"
                className={`md-code-toggle-btn ${viewMode === "code" ? "md-code-toggle-active" : ""}`}
                onClick={() => setViewMode("code")}
              >
                Code
              </button>
            </div>
          )}
          <button type="button" className="md-code-copy" onClick={handleCopy}>
            {copied ? "Copied" : "Copy"}
          </button>
        </div>
      </div>
      {canSvgPreview && viewMode === "preview" ? (
        <div className="md-svg-preview-stage" data-inline-svg-preview>
          <img
            className="md-svg-preview-img"
            src={svgMarkupToDataUri(code)}
            alt="Rendered SVG"
          />
        </div>
      ) : canHtmlPreview && viewMode === "preview" ? (
        <div className="md-html-preview-stage" data-inline-html-preview>
          <iframe
            className="md-html-preview-frame"
            sandbox="allow-scripts"
            srcDoc={code}
            title="Inline HTML preview"
          />
        </div>
      ) : (
        <pre className="md-pre">
          <code>{code}</code>
        </pre>
      )}
    </div>
  );
}

function isSafeHttpHref(raw: string): boolean {
  const lower = raw.trim().toLowerCase();
  return lower.startsWith("https://") || lower.startsWith("http://");
}

function renderInline(text: string, keyPrefix: string, ctx: InlineContext): ReactNode[] {
  const out: ReactNode[] = [];
  // why: unclosed brackets, backticks, or stars would otherwise rescan the rest of the line once per character
  const finder = new ForwardFinder(text);
  let i = 0;
  let plain = "";
  let tokIdx = 0;

  const flushPlain = () => {
    if (plain.length > 0) {
      out.push(<Fragment key={`${keyPrefix}-p-${tokIdx++}`}>{plain}</Fragment>);
      plain = "";
    }
  };

  while (i < text.length) {
    const ch = text[i]!;

    if (ch === "`") {
      let tickLen = 1;
      while (i + tickLen < text.length && text[i + tickLen] === "`") {
        tickLen += 1;
      }
      const delim = "`".repeat(tickLen);
      const end = finder.indexOf(delim, i + tickLen);
      if (end !== -1 && !text.slice(i + tickLen, end).includes("\n")) {
        flushPlain();
        const codeContent = text.slice(i + tickLen, end);
        out.push(
          <code key={`${keyPrefix}-c-${tokIdx++}`} className="chat-code">
            {codeContent}
          </code>,
        );
        i = end + tickLen;
        continue;
      }
      plain += delim;
      i += tickLen;
      continue;
    }

    if (ch === "!" && text[i + 1] === "[") {
      const closeBracket = finder.indexOf("]", i + 2);
      if (closeBracket !== -1 && text[closeBracket + 1] === "(") {
        const closeParen = finder.indexOf(")", closeBracket + 2);
        if (closeParen !== -1) {
          const alt = text.slice(i + 2, closeBracket).trim();
          const rawSrc = text.slice(closeBracket + 2, closeParen).trim();
          let resolvedSrc: string | null = null;
          let wsRel: string | null = null;

          if (isSafeHttpHref(rawSrc)) {
            resolvedSrc = rawSrc;
          } else if (rawSrc.toLowerCase().startsWith("file://")) {
            const parsed = parseFileHref(rawSrc);
            if (parsed) {
              wsRel = extractWorkspaceRelPath(parsed.localPath, ctx.missionId, ctx.sharedDir);
              if (wsRel && ctx.resolveWorkspaceRawUrl) {
                resolvedSrc = ctx.resolveWorkspaceRawUrl(wsRel);
              }
            }
          } else if (
            !rawSrc.includes("://") &&
            !rawSrc.startsWith("/") &&
            !rawSrc.includes("..") &&
            (IMAGE_EXT_RE.test(rawSrc) ||
              VIDEO_EXT_RE.test(rawSrc) ||
              AUDIO_EXT_RE.test(rawSrc)) &&
            ctx.resolveWorkspaceRawUrl
          ) {
            wsRel = rawSrc.startsWith("./") ? rawSrc.slice(2) : rawSrc;
            resolvedSrc = ctx.resolveWorkspaceRawUrl(wsRel);
          }

          if (resolvedSrc) {
            flushPlain();
            const probeTarget = wsRel ?? rawSrc;
            if (VIDEO_EXT_RE.test(probeTarget)) {
              out.push(
                <InlineMediaCard
                  key={`${keyPrefix}-vid-${tokIdx++}`}
                  kind="video"
                  src={resolvedSrc}
                  alt={alt}
                  workspaceRelPath={wsRel}
                  onOpenWorkspaceFile={ctx.onOpenWorkspaceFile}
                />,
              );
            } else if (AUDIO_EXT_RE.test(probeTarget)) {
              out.push(
                <InlineMediaCard
                  key={`${keyPrefix}-aud-${tokIdx++}`}
                  kind="audio"
                  src={resolvedSrc}
                  alt={alt}
                  workspaceRelPath={wsRel}
                  onOpenWorkspaceFile={ctx.onOpenWorkspaceFile}
                />,
              );
            } else {
              out.push(
                <InlineImageCard
                  key={`${keyPrefix}-img-${tokIdx++}`}
                  src={resolvedSrc}
                  alt={alt}
                  workspaceRelPath={wsRel}
                  onOpenWorkspaceFile={ctx.onOpenWorkspaceFile}
                />,
              );
            }
            i = closeParen + 1;
            continue;
          }
        }
      }
    }

    if (ch === "[") {
      const closeBracket = finder.indexOf("]", i + 1);
      if (closeBracket !== -1 && text[closeBracket + 1] === "(") {
        const closeParen = finder.indexOf(")", closeBracket + 2);
        if (closeParen !== -1) {
          const label = text.slice(i + 1, closeBracket);
          const href = text.slice(closeBracket + 2, closeParen).trim();
          if (label.length > 0 && isSafeHttpHref(href)) {
            flushPlain();
            out.push(
              <a
                key={`${keyPrefix}-a-${tokIdx++}`}
                className="md-link"
                href={href}
                target="_blank"
                rel="noopener noreferrer"
              >
                {label}
              </a>,
            );
            i = closeParen + 1;
            continue;
          }
          const parsedFile = label.length > 0 ? parseFileHref(href) : null;
          if (parsedFile) {
            flushPlain();
            const wsRel = extractWorkspaceRelPath(
              parsedFile.localPath,
              ctx.missionId,
              ctx.sharedDir,
            );
            out.push(
              <FileLinkChip
                key={`${keyPrefix}-file-${tokIdx++}`}
                label={label}
                localPath={parsedFile.localPath}
                lineTag={parsedFile.lineTag}
                workspaceRelPath={wsRel}
                onOpenWorkspaceFile={ctx.onOpenWorkspaceFile}
              />,
            );
            i = closeParen + 1;
            continue;
          }
          const parsedRel = label.length > 0 ? parseRelativeOrLocalHref(href, ctx) : null;
          if (parsedRel) {
            flushPlain();
            out.push(
              <FileLinkChip
                key={`${keyPrefix}-relfile-${tokIdx++}`}
                label={label}
                localPath={parsedRel.localPath}
                lineTag={parsedRel.lineTag}
                workspaceRelPath={parsedRel.workspaceRelPath}
                onOpenWorkspaceFile={ctx.onOpenWorkspaceFile}
              />,
            );
            i = closeParen + 1;
            continue;
          }
        }
      }
    }

    if (ch === "*" && text[i + 1] === "*") {
      const end = finder.indexOf("**", i + 2);
      if (end !== -1 && end > i + 2) {
        flushPlain();
        const inner = text.slice(i + 2, end);
        out.push(
          <strong key={`${keyPrefix}-b-${tokIdx++}`}>
            {renderInline(inner, `${keyPrefix}-b${tokIdx}`, ctx)}
          </strong>,
        );
        i = end + 2;
        continue;
      }
    }

    if (ch === "~" && text[i + 1] === "~") {
      const end = finder.indexOf("~~", i + 2);
      if (end !== -1 && end > i + 2) {
        flushPlain();
        const inner = text.slice(i + 2, end);
        out.push(
          <del key={`${keyPrefix}-d-${tokIdx++}`}>
            {renderInline(inner, `${keyPrefix}-d${tokIdx}`, ctx)}
          </del>,
        );
        i = end + 2;
        continue;
      }
    }

    if (ch === "*" && text[i + 1] !== " " && text[i + 1] !== "*") {
      const end = finder.indexOf("*", i + 1);
      if (end !== -1 && end > i + 1 && text[end - 1] !== " ") {
        flushPlain();
        const inner = text.slice(i + 1, end);
        out.push(
          <em key={`${keyPrefix}-i-${tokIdx++}`}>
            {renderInline(inner, `${keyPrefix}-i${tokIdx}`, ctx)}
          </em>,
        );
        i = end + 1;
        continue;
      }
    }

    plain += ch;
    i += 1;
  }

  flushPlain();
  return out;
}

function renderBlock(block: MdBlock, bIdx: number, ctx: InlineContext): ReactNode {
  switch (block.kind) {
    case "code":
      return <CodeBlock key={bIdx} lang={block.lang} code={block.code} />;
    case "hr":
      return <hr key={bIdx} className="md-hr" />;
    case "heading":
      return (
        <div key={bIdx} className={`md-h md-h-${block.level}`}>
          {renderInline(block.text, `h-${bIdx}`, ctx)}
        </div>
      );
    case "quote":
      return (
        <blockquote key={bIdx} className="md-quote">
          {block.lines.map((ln, lIdx) => (
            <Fragment key={lIdx}>
              {lIdx > 0 && <br />}
              {renderInline(ln, `q-${bIdx}-${lIdx}`, ctx)}
            </Fragment>
          ))}
        </blockquote>
      );
    case "ul":
      return (
        <ul key={bIdx} className="md-list">
          {block.items.map((item, iIdx) => (
            <li key={iIdx}>{renderInline(item, `ul-${bIdx}-${iIdx}`, ctx)}</li>
          ))}
        </ul>
      );
    case "ol":
      return (
        <ol key={bIdx} className="md-list md-ol">
          {block.items.map((item, iIdx) => (
            <li key={iIdx}>{renderInline(item, `ol-${bIdx}-${iIdx}`, ctx)}</li>
          ))}
        </ol>
      );
    case "table": {
      const colKinds = classifyTableColumns(block.headers, block.rows);
      const hasFlexibleCol = colKinds.some((k) => k !== "compact");
      return (
        <div key={bIdx} className="md-table-wrap">
          <table className={`md-table ${hasFlexibleCol ? "md-table-has-prose" : ""}`}>
            <thead>
              <tr>
                {block.headers.map((h, hIdx) => {
                  const kind = colKinds[hIdx] ?? "medium";
                  const align = block.alignments[hIdx] ?? "left";
                  const alignCls = align === "left" ? "" : ` md-align-${align}`;
                  return (
                    <th key={hIdx} className={`md-table-col-${kind}${alignCls}`}>
                      {renderInline(h, `th-${bIdx}-${hIdx}`, ctx)}
                    </th>
                  );
                })}
              </tr>
            </thead>
            <tbody>
              {block.rows.map((row, rIdx) => (
                <tr key={rIdx}>
                  {block.headers.map((_, cIdx) => {
                    const kind = colKinds[cIdx] ?? "medium";
                    const align = block.alignments[cIdx] ?? "left";
                    const alignCls = align === "left" ? "" : ` md-align-${align}`;
                    return (
                      <td key={cIdx} className={`md-table-col-${kind}${alignCls}`}>
                        {renderInline(row[cIdx] ?? "", `td-${bIdx}-${rIdx}-${cIdx}`, ctx)}
                      </td>
                    );
                  })}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      );
    }
    case "para":
      return (
        <p key={bIdx} className="md-p">
          {block.lines.map((ln, lIdx) => (
            <Fragment key={lIdx}>
              {lIdx > 0 && <br />}
              {renderInline(ln, `p-${bIdx}-${lIdx}`, ctx)}
            </Fragment>
          ))}
        </p>
      );
  }
}

/** Chunks built at the start of a long body before its first paint. */
const HEAD_CHUNKS_AT_MOUNT = 1;
/** Chunks built at the end of a long body before its first paint; a chat opens scrolled to the end. */
const TAIL_CHUNKS_AT_MOUNT = 2;
/** Chunks added at each end per idle step afterwards. */
const EDGE_CHUNKS_PER_STEP = 3;
const EMPTY_CHUNK_SET: ReadonlySet<number> = new Set<number>();

/**
 * Building a body piece by piece changes heights above the reader after first paint.
 * Only do it where the browser skips off-screen chunks and keeps the reader's place when one resizes.
 */
const BUILDS_PROGRESSIVELY =
  typeof CSS !== "undefined" &&
  typeof CSS.supports === "function" &&
  CSS.supports("content-visibility", "auto") &&
  CSS.supports("overflow-anchor", "auto");

function runWhenIdle(run: () => void): () => void {
  if (typeof window.requestIdleCallback === "function") {
    const id = window.requestIdleCallback(run, { timeout: 300 });
    return () => window.cancelIdleCallback(id);
  }
  const id = window.setTimeout(run, 32);
  return () => window.clearTimeout(id);
}

interface MarkdownChunkProps {
  readonly blocks: readonly MdBlock[];
  readonly chunk: MdChunk;
  readonly index: number;
  readonly built: boolean;
  readonly ctx: InlineContext;
}

const MarkdownChunk = memo(function MarkdownChunk({
  blocks,
  chunk,
  index,
  built,
  ctx,
}: MarkdownChunkProps) {
  if (!built) {
    // why: an empty box has no height of its own once it is on screen, so reserve the estimate until its blocks exist
    return (
      <div
        className="md-chunk md-chunk-pending"
        data-md-chunk={index}
        style={{ height: `${chunk.estimatedHeightPx}px` }}
      />
    );
  }
  const rendered: ReactNode[] = [];
  for (let bIdx = chunk.start; bIdx < chunk.end; bIdx += 1) {
    rendered.push(renderBlock(blocks[bIdx]!, bIdx, ctx));
  }
  return (
    <div
      className="md-chunk"
      data-md-chunk={index}
      style={{ containIntrinsicSize: `auto 4000px auto ${chunk.estimatedHeightPx}px` }}
    >
      {rendered}
    </div>
  );
});

interface ChunkedMarkdownProps {
  readonly parsed: ParsedMarkdown;
  readonly ctx: InlineContext;
}

/**
 * Renders a very long body as chunks the browser can skip while they are off screen.
 * The two ends are built first, since a chat shows the end of a message and a document
 * its start; the rest is built during idle time, or at once when scrolled near.
 * Browsers that cannot do this safely get every chunk at once.
 */
function ChunkedMarkdown({ parsed, ctx }: ChunkedMarkdownProps) {
  const total = parsed.chunks.length;
  const [step, setStep] = useState(0);
  const [near, setNear] = useState<ReadonlySet<number>>(EMPTY_CHUNK_SET);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const head = HEAD_CHUNKS_AT_MOUNT + step * EDGE_CHUNKS_PER_STEP;
  const tail = TAIL_CHUNKS_AT_MOUNT + step * EDGE_CHUNKS_PER_STEP;
  const complete = !BUILDS_PROGRESSIVELY || head + tail >= total;

  useEffect(() => {
    if (complete) {
      return;
    }
    return runWhenIdle(() => setStep((cur) => cur + 1));
  }, [complete, step]);

  useEffect(() => {
    const root = rootRef.current;
    if (complete || !root || typeof IntersectionObserver === "undefined") {
      return;
    }
    const observer = new IntersectionObserver(
      (entries) => {
        const hits: number[] = [];
        for (const entry of entries) {
          const idx = Number((entry.target as HTMLElement).dataset.mdChunk);
          if (entry.isIntersecting && Number.isInteger(idx)) {
            hits.push(idx);
          }
        }
        if (hits.length > 0) {
          setNear((prev) => new Set([...prev, ...hits]));
        }
      },
      { rootMargin: "1200px 0px" },
    );
    for (const el of root.querySelectorAll(":scope > .md-chunk-pending")) {
      observer.observe(el);
    }
    return () => observer.disconnect();
  }, [complete, step, near]);

  return (
    <div className="md-body md-body-chunked" ref={rootRef}>
      {parsed.chunks.map((chunk, index) => (
        <MarkdownChunk
          key={index}
          blocks={parsed.blocks}
          chunk={chunk}
          index={index}
          built={complete || index < head || index >= total - tail || near.has(index)}
          ctx={ctx}
        />
      ))}
    </div>
  );
}

export const MarkdownBody = memo(function MarkdownBody({
  text,
  missionId,
  sharedDir,
  resolveWorkspaceRawUrl,
  onOpenWorkspaceFile,
}: MarkdownBodyProps) {
  const parsed = useMemo(() => getParsedMarkdown(text), [text]);
  const ctx = useMemo<InlineContext>(
    () => ({ missionId, sharedDir, resolveWorkspaceRawUrl, onOpenWorkspaceFile }),
    [missionId, sharedDir, resolveWorkspaceRawUrl, onOpenWorkspaceFile],
  );
  if (parsed.blocks.length === 0) {
    return null;
  }
  if (parsed.chunks.length > 0) {
    return <ChunkedMarkdown key={parsed.id} parsed={parsed} ctx={ctx} />;
  }
  return (
    <div className="md-body">
      {parsed.blocks.map((block, bIdx) => renderBlock(block, bIdx, ctx))}
    </div>
  );
});
