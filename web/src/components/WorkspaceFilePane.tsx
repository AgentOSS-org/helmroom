import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import type { CaptainClient } from "../api/client";
import type { SharedFile } from "../api/types";
import {
  IMAGE_ZOOM_MAX,
  IMAGE_ZOOM_MIN,
  MEDIA_STAGE_PADDING_PX,
  computeDoubleClickZoom,
  computeFitZoomPercent,
  computeWheelZoomPercent,
  computeZoomScrollPosition,
  extractErrorMessage,
  stepZoomPercent,
  type ImageZoom,
} from "../utils/fileViewer";
import { AvatarPortrait } from "./Avatars";
import { DismissButton } from "./DismissButton";
import { MarkdownBody, svgMarkupToDataUri } from "./MarkdownBody";
import { PdfViewer } from "./PdfViewer";
import { SpreadsheetViewer } from "./SpreadsheetViewer";

interface Props {
  readonly file: SharedFile | null;
  readonly client: CaptainClient;
  readonly loading?: boolean;
  readonly previewUrl?: string | undefined;
  readonly rawUrl?: string | undefined;
  readonly assetUrl?: string | undefined;
  readonly resolveWorkspaceRawUrl?: ((relPath: string) => string) | undefined;
  readonly onOpenWorkspaceFile?: ((relPath: string) => void) | undefined;
  readonly fleetName: string;
  readonly fleetAgentCount: number;
  readonly sharedDir?: string;
  readonly variant?: "map" | "chat";
  readonly onClose: () => void;
  readonly onSave: (path: string, content: string) => Promise<void>;
}

export type FileExtKind =
  | "html"
  | "svg"
  | "image"
  | "video"
  | "audio"
  | "pdf"
  | "sheet"
  | "md"
  | "code"
  | "text";

export function fileExtTag(path: string): { readonly label: string; readonly kind: FileExtKind } {
  const lower = path.toLowerCase();
  if (lower.endsWith(".pdf")) {
    return { label: "PDF", kind: "pdf" };
  }
  if (lower.endsWith(".xlsx")) {
    return { label: "XLSX", kind: "sheet" };
  }
  if (lower.endsWith(".ods")) {
    return { label: "ODS", kind: "sheet" };
  }
  if (lower.endsWith(".csv")) {
    return { label: "CSV", kind: "sheet" };
  }
  if (lower.endsWith(".tsv")) {
    return { label: "TSV", kind: "sheet" };
  }
  if (lower.endsWith(".xls")) {
    return { label: "XLS", kind: "sheet" };
  }
  if (lower.endsWith(".html") || lower.endsWith(".htm")) {
    return { label: "HTML", kind: "html" };
  }
  if (lower.endsWith(".svg")) {
    return { label: "SVG", kind: "svg" };
  }
  if (
    lower.endsWith(".png") ||
    lower.endsWith(".jpg") ||
    lower.endsWith(".jpeg") ||
    lower.endsWith(".webp") ||
    lower.endsWith(".gif") ||
    lower.endsWith(".avif") ||
    lower.endsWith(".ico") ||
    lower.endsWith(".bmp")
  ) {
    const ext = lower.slice(lower.lastIndexOf(".") + 1).toUpperCase();
    return { label: ext === "JPEG" ? "JPG" : ext.slice(0, 4), kind: "image" };
  }
  if (
    lower.endsWith(".mp4") ||
    lower.endsWith(".m4v") ||
    lower.endsWith(".webm") ||
    lower.endsWith(".mov") ||
    lower.endsWith(".ogv")
  ) {
    const ext = lower.slice(lower.lastIndexOf(".") + 1).toUpperCase();
    return { label: ext.slice(0, 4), kind: "video" };
  }
  if (
    lower.endsWith(".mp3") ||
    lower.endsWith(".wav") ||
    lower.endsWith(".ogg") ||
    lower.endsWith(".oga") ||
    lower.endsWith(".m4a") ||
    lower.endsWith(".aac") ||
    lower.endsWith(".flac") ||
    lower.endsWith(".opus")
  ) {
    const ext = lower.slice(lower.lastIndexOf(".") + 1).toUpperCase();
    return { label: ext.slice(0, 4), kind: "audio" };
  }
  if (lower.endsWith(".md") || lower.endsWith(".markdown")) {
    return { label: "MD", kind: "md" };
  }
  if (
    lower.endsWith(".json") ||
    lower.endsWith(".ts") ||
    lower.endsWith(".tsx") ||
    lower.endsWith(".js") ||
    lower.endsWith(".rs") ||
    lower.endsWith(".py") ||
    lower.endsWith(".css") ||
    lower.endsWith(".sql") ||
    lower.endsWith(".yaml") ||
    lower.endsWith(".yml") ||
    lower.endsWith(".toml") ||
    lower.endsWith(".sh")
  ) {
    const ext = lower.slice(lower.lastIndexOf(".") + 1).toUpperCase();
    return { label: ext.slice(0, 4), kind: "code" };
  }
  if (lower.endsWith(".txt")) {
    return { label: "TXT", kind: "text" };
  }
  return { label: "FILE", kind: "text" };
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

function formatUpdatedAt(unixSecs: number): string {
  if (!unixSecs || unixSecs <= 0) {
    return "Just now";
  }
  return new Date(unixSecs * 1000).toLocaleString([], {
    month: "short",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });
}

function formatDuration(secs: number): string {
  if (!Number.isFinite(secs) || secs < 0) {
    return "";
  }
  const total = Math.round(secs);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) {
    return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  }
  return `${m}:${String(s).padStart(2, "0")}`;
}

function appendRev(url: string, rev: number): string {
  return `${url}${url.includes("?") ? "&" : "?"}r=${rev}`;
}

function appendTranscode(url: string, format: "webm" | "ogg"): string {
  return `${url}${url.includes("?") ? "&" : "?"}transcode=${format}`;
}

function browserLacksH264Mp4Support(): boolean {
  if (typeof document === "undefined") {
    return false;
  }
  const v = document.createElement("video");
  return v.canPlayType('video/mp4; codecs="avc1.42E01E"') === "";
}

function DownloadIcon({ size = 13 }: { readonly size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.6"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M8 2.5v7.5" />
      <path d="m4.75 7.25 3.25 3.25 3.25-3.25" />
      <path d="M2.75 13h10.5" />
    </svg>
  );
}

function ExpandIcon({ expanded, size = 13 }: { readonly expanded: boolean; readonly size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.6"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {expanded ? (
        <>
          <path d="M6 2.5v3.5H2.5" />
          <path d="M10 13.5V10h3.5" />
          <path d="M10 2.5v3.5h3.5" />
          <path d="M6 13.5V10H2.5" />
        </>
      ) : (
        <>
          <path d="M2.5 6V2.5H6" />
          <path d="M13.5 10v3.5H10" />
          <path d="M13.5 6V2.5H10" />
          <path d="M2.5 10v3.5H6" />
        </>
      )}
    </svg>
  );
}

export function WorkspaceFilePane({
  file,
  client,
  loading = false,
  previewUrl,
  rawUrl,
  assetUrl,
  resolveWorkspaceRawUrl,
  onOpenWorkspaceFile,
  fleetName,
  fleetAgentCount,
  sharedDir,
  variant = "chat",
  onClose,
  onSave,
}: Props) {
  const [paneWidth, setPaneWidth] = useState<number>(() => {
    try {
      const saved = Number(localStorage.getItem("captain.filePaneWidth"));
      if (Number.isFinite(saved) && saved >= 360 && saved <= 2400) {
        return saved;
      }
    } catch {
      return 540;
    }
    return 540;
  });
  const [expanded, setExpanded] = useState(false);
  const [resizing, setResizing] = useState(false);
  const [mode, setMode] = useState<"preview" | "source">("preview");
  const [backdrop, setBackdrop] = useState<"checker" | "dark" | "light">("checker");
  const [zoom, setZoom] = useState<ImageZoom>("fit");
  const [naturalDims, setNaturalDims] = useState<{ readonly w: number; readonly h: number } | null>(
    null,
  );
  const [fitZoomPct, setFitZoomPct] = useState<number>(100);
  const [canPan, setCanPan] = useState(false);
  const [isPanning, setIsPanning] = useState(false);
  const [mediaDuration, setMediaDuration] = useState<number | null>(null);
  const [mediaErr, setMediaErr] = useState(false);
  const [mediaTranscode, setMediaTranscode] = useState(false);
  const [mediaTranscoding, setMediaTranscoding] = useState(false);
  const [draft, setDraft] = useState("");
  const [saving, setSaving] = useState(false);
  const [savedFlash, setSavedFlash] = useState(false);
  const [previewRev, setPreviewRev] = useState(0);
  const [copied, setCopied] = useState(false);
  const [downloading, setDownloading] = useState(false);
  const [downloadedNotice, setDownloadedNotice] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const lastPathRef = useRef<string>("");
  const paneRef = useRef<HTMLElement | null>(null);
  const mediaStageRef = useRef<HTMLDivElement | null>(null);
  const mediaImgRef = useRef<HTMLImageElement | null>(null);
  const panDragRef = useRef<{
    readonly pointerId: number;
    readonly startX: number;
    readonly startY: number;
    readonly startScrollLeft: number;
    readonly startScrollTop: number;
  } | null>(null);
  const pendingScrollRef = useRef<{ readonly scrollLeft: number; readonly scrollTop: number } | null>(
    null,
  );
  const zoomRef = useRef<ImageZoom>(zoom);
  zoomRef.current = zoom;
  const naturalDimsRef = useRef<{ readonly w: number; readonly h: number } | null>(naturalDims);
  naturalDimsRef.current = naturalDims;
  const fitZoomPctRef = useRef<number>(fitZoomPct);
  fitZoomPctRef.current = fitZoomPct;

  const ext = file ? fileExtTag(file.path) : { label: "FILE", kind: "text" as FileExtKind };
  const isEditableSheet = ext.kind === "sheet" && (ext.label === "CSV" || ext.label === "TSV");
  const isBinaryFile =
    Boolean(file?.is_binary) ||
    ext.kind === "image" ||
    ext.kind === "video" ||
    ext.kind === "audio" ||
    ext.kind === "pdf" ||
    (ext.kind === "sheet" && !isEditableSheet);
  const supportsPreviewToggle =
    !isBinaryFile &&
    (ext.kind === "html" || ext.kind === "svg" || ext.kind === "md" || isEditableSheet);

  useEffect(() => {
    if (!file) {
      lastPathRef.current = "";
      return;
    }
    setDraft(file.content);
    setErr(null);
    setSavedFlash(false);
    setDownloadedNotice(null);
    setMediaErr(false);
    setMediaTranscode(false);
    setMediaTranscoding(false);
    setNaturalDims(null);
    setMediaDuration(null);
    if (lastPathRef.current !== `${file.mission_id}:${file.path}`) {
      lastPathRef.current = `${file.mission_id}:${file.path}`;
      const info = fileExtTag(file.path);
      setMode(
        info.kind === "html" ||
          info.kind === "svg" ||
          info.kind === "md" ||
          info.kind === "image" ||
          info.kind === "video" ||
          info.kind === "audio" ||
          info.kind === "pdf" ||
          info.kind === "sheet"
          ? "preview"
          : "source",
      );
      setZoom("fit");
      setIsPanning(false);
      panDragRef.current = null;
      pendingScrollRef.current = null;
    }
  }, [file]);

  // why: the pane is on screen while its file is still being read, and Escape has to close it then too
  const paneShown = file !== null || loading;
  useEffect(() => {
    if (!paneShown) {
      return;
    }
    function onKey(e: globalThis.KeyboardEvent) {
      if (e.key === "Escape") {
        onClose();
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [paneShown, onClose]);

  const hasErr = err !== null;
  useEffect(() => {
    if (!hasErr) {
      return;
    }
    function onKey(e: globalThis.KeyboardEvent) {
      if (e.key !== "Escape") {
        return;
      }
      // why: the error lies over edits it could not save, so Escape takes the error first and leaves the pane and the edits in it
      e.preventDefault();
      e.stopImmediatePropagation();
      setErr(null);
    }
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [hasErr]);

  const isSameFile = file !== null && lastPathRef.current === `${file.mission_id}:${file.path}`;
  const activeDraft = file === null ? "" : isSameFile ? draft : file.content;
  const mediaSrc = rawUrl ? appendRev(rawUrl, previewRev) : undefined;
  const canServerTranscode = Boolean(mediaSrc && mediaSrc.includes("/workspace/raw"));
  const lowerPath = file ? file.path.toLowerCase() : "";
  const preferTranscodeVideo =
    canServerTranscode &&
    ext.kind === "video" &&
    (lowerPath.endsWith(".mp4") || lowerPath.endsWith(".m4v") || lowerPath.endsWith(".mov")) &&
    browserLacksH264Mp4Support();
  const useVideoTranscode = canServerTranscode && (mediaTranscode || preferTranscodeVideo);
  const useAudioTranscode = canServerTranscode && mediaTranscode;
  const effectiveVideoSrc =
    mediaSrc && useVideoTranscode ? appendTranscode(mediaSrc, "webm") : mediaSrc;
  const effectiveAudioSrc =
    mediaSrc && useAudioTranscode ? appendTranscode(mediaSrc, "ogg") : mediaSrc;
  const imageSrc =
    ext.kind === "svg"
      ? !file?.content_truncated && activeDraft.trim().length > 0
        ? svgMarkupToDataUri(activeDraft)
        : mediaSrc
      : mediaSrc;

  useEffect(() => {
    setMediaErr(false);
    setMediaTranscode(false);
    setMediaTranscoding(preferTranscodeVideo);
  }, [imageSrc, mediaSrc, preferTranscodeVideo]);

  const isImagePreview =
    file !== null && ((mode === "preview" && ext.kind === "svg") || ext.kind === "image");

  const updateStageMetrics = useCallback(() => {
    const stage = mediaStageRef.current;
    if (!stage) {
      setCanPan(false);
      return;
    }
    const dims = naturalDimsRef.current;
    if (dims && dims.w > 0 && dims.h > 0) {
      setFitZoomPct(
        computeFitZoomPercent(
          dims.w,
          dims.h,
          stage.clientWidth,
          stage.clientHeight,
          MEDIA_STAGE_PADDING_PX * 2,
        ),
      );
    }
    setCanPan(
      stage.scrollWidth > stage.clientWidth + 1 ||
        stage.scrollHeight > stage.clientHeight + 1,
    );
  }, []);

  const applyImageZoom = useCallback(
    (nextZoom: ImageZoom, anchor?: { readonly x: number; readonly y: number }) => {
      const stage = mediaStageRef.current;
      const img = mediaImgRef.current;
      const dims = naturalDimsRef.current;
      if (!stage) {
        setZoom(nextZoom);
        return;
      }
      if (nextZoom === "fit") {
        pendingScrollRef.current = { scrollLeft: 0, scrollTop: 0 };
        setZoom("fit");
        return;
      }
      const prevRect = img?.getBoundingClientRect();
      const prevImgW = prevRect?.width ?? 0;
      const prevImgH = prevRect?.height ?? 0;
      const nextImgW =
        dims && dims.w > 0
          ? Math.max(1, Math.round((dims.w * nextZoom) / 100))
          : prevImgW > 0
            ? Math.max(
                1,
                Math.round(
                  (prevImgW * nextZoom) /
                    (zoomRef.current === "fit" ? fitZoomPctRef.current : zoomRef.current),
                ),
              )
            : 0;
      const nextImgH =
        dims && dims.h > 0
          ? Math.max(1, Math.round((dims.h * nextZoom) / 100))
          : prevImgH > 0
            ? Math.max(
                1,
                Math.round(
                  (prevImgH * nextZoom) /
                    (zoomRef.current === "fit" ? fitZoomPctRef.current : zoomRef.current),
                ),
              )
            : 0;
      if (nextImgW > 0 && nextImgH > 0) {
        const pointerX = anchor?.x ?? stage.clientWidth / 2;
        const pointerY = anchor?.y ?? stage.clientHeight / 2;
        pendingScrollRef.current = computeZoomScrollPosition({
          prevImgW,
          prevImgH,
          nextImgW,
          nextImgH,
          viewportW: stage.clientWidth,
          viewportH: stage.clientHeight,
          scrollLeft: stage.scrollLeft,
          scrollTop: stage.scrollTop,
          pointerX,
          pointerY,
          padding: MEDIA_STAGE_PADDING_PX,
        });
      }
      setZoom(nextZoom);
    },
    [],
  );

  useLayoutEffect(() => {
    if (!isImagePreview) {
      pendingScrollRef.current = null;
      return;
    }
    const stage = mediaStageRef.current;
    if (stage && pendingScrollRef.current) {
      stage.scrollLeft = pendingScrollRef.current.scrollLeft;
      stage.scrollTop = pendingScrollRef.current.scrollTop;
      pendingScrollRef.current = null;
    }
    updateStageMetrics();
  }, [isImagePreview, zoom, naturalDims, paneWidth, expanded, updateStageMetrics]);

  useEffect(() => {
    if (!isImagePreview) {
      setCanPan(false);
      setIsPanning(false);
      panDragRef.current = null;
      return;
    }
    const stage = mediaStageRef.current;
    if (!stage) {
      return;
    }
    updateStageMetrics();
    const onWheel = (e: globalThis.WheelEvent) => {
      if (!e.ctrlKey && !e.metaKey) {
        return;
      }
      e.preventDefault();
      const rect = stage.getBoundingClientRect();
      const currentPct =
        zoomRef.current === "fit" ? fitZoomPctRef.current : zoomRef.current;
      const nextPct = computeWheelZoomPercent(currentPct, e.deltaY);
      applyImageZoom(nextPct, {
        x: e.clientX - rect.left,
        y: e.clientY - rect.top,
      });
    };
    stage.addEventListener("wheel", onWheel, { passive: false });
    let ro: ResizeObserver | undefined;
    if (typeof ResizeObserver !== "undefined") {
      ro = new ResizeObserver(() => updateStageMetrics());
      ro.observe(stage);
    }
    return () => {
      stage.removeEventListener("wheel", onWheel);
      ro?.disconnect();
    };
  }, [isImagePreview, imageSrc, applyImageZoom, updateStageMetrics]);

  if (!file && !loading) {
    return null;
  }

  const isTruncated = Boolean(file?.content_truncated);
  const isReadOnlySource = isTruncated || (file !== null && file.size_bytes > 262_144);
  const isDirty = file !== null && !isBinaryFile && !isReadOnlySource && activeDraft !== file.content;
  const pathParts = file ? file.path.split("/") : [];
  const fileName = pathParts[pathParts.length - 1] ?? "";
  const folderParts = pathParts.slice(0, -1);
  const readers = file?.read_by ?? [];
  const htmlFrameUrl = assetUrl ?? previewUrl;

  function handleResizeDown(e: ReactPointerEvent<HTMLDivElement>) {
    if (e.button !== 0) {
      return;
    }
    e.preventDefault();
    e.stopPropagation();
    const startX = e.clientX;
    const measuredW = paneRef.current?.getBoundingClientRect().width;
    const startW = expanded && measuredW && measuredW > 0 ? Math.round(measuredW) : paneWidth;
    if (expanded) {
      setExpanded(false);
      setPaneWidth(startW);
    }
    setResizing(true);
    let latestW = startW;

    const onMove = (ev: globalThis.PointerEvent) => {
      const maxW = Math.max(420, window.innerWidth - 48);
      const delta = startX - ev.clientX;
      latestW = Math.round(Math.min(maxW, Math.max(360, startW + delta)));
      setPaneWidth(latestW);
    };

    const onUp = () => {
      setResizing(false);
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
      try {
        localStorage.setItem("captain.filePaneWidth", String(latestW));
      } catch {
        return;
      }
    };

    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
    try {
      e.currentTarget.setPointerCapture(e.pointerId);
    } catch {
      return;
    }
  }

  function handleMediaPointerDown(e: ReactPointerEvent<HTMLDivElement>) {
    if (e.button !== 0 && e.button !== 1) {
      return;
    }
    const stage = mediaStageRef.current;
    if (!stage) {
      return;
    }
    const scrollable =
      stage.scrollWidth > stage.clientWidth + 1 ||
      stage.scrollHeight > stage.clientHeight + 1;
    if (!scrollable) {
      return;
    }
    e.preventDefault();
    stage.focus({ preventScroll: true });
    panDragRef.current = {
      pointerId: e.pointerId,
      startX: e.clientX,
      startY: e.clientY,
      startScrollLeft: stage.scrollLeft,
      startScrollTop: stage.scrollTop,
    };
    setIsPanning(true);
    try {
      stage.setPointerCapture(e.pointerId);
    } catch {
      return;
    }
  }

  function handleMediaPointerMove(e: ReactPointerEvent<HTMLDivElement>) {
    const drag = panDragRef.current;
    const stage = mediaStageRef.current;
    if (!drag || !stage || drag.pointerId !== e.pointerId) {
      return;
    }
    stage.scrollLeft = drag.startScrollLeft - (e.clientX - drag.startX);
    stage.scrollTop = drag.startScrollTop - (e.clientY - drag.startY);
  }

  function handleMediaPointerEnd(e: ReactPointerEvent<HTMLDivElement>) {
    const drag = panDragRef.current;
    const stage = mediaStageRef.current;
    if (!drag || drag.pointerId !== e.pointerId) {
      return;
    }
    panDragRef.current = null;
    setIsPanning(false);
    if (stage) {
      try {
        if (stage.hasPointerCapture(e.pointerId)) {
          stage.releasePointerCapture(e.pointerId);
        }
      } catch {
        return;
      }
    }
  }

  function handleMediaDoubleClick(e: ReactMouseEvent<HTMLDivElement>) {
    const stage = mediaStageRef.current;
    if (!stage) {
      return;
    }
    const rect = stage.getBoundingClientRect();
    const next = computeDoubleClickZoom(zoom, fitZoomPct);
    applyImageZoom(next, {
      x: e.clientX - rect.left,
      y: e.clientY - rect.top,
    });
  }

  function handleMediaKeyDown(e: ReactKeyboardEvent<HTMLDivElement>) {
    const effective = zoom === "fit" ? fitZoomPct : zoom;
    if (e.key === "+" || e.key === "=") {
      e.preventDefault();
      applyImageZoom(stepZoomPercent(effective, "in"));
    } else if (e.key === "-" || e.key === "_") {
      e.preventDefault();
      applyImageZoom(stepZoomPercent(effective, "out"));
    } else if (e.key === "0") {
      e.preventDefault();
      applyImageZoom("fit");
    } else if (e.key === "1") {
      e.preventDefault();
      applyImageZoom(100);
    }
  }

  async function handleSave() {
    if (!file || saving || isBinaryFile) {
      return;
    }
    setErr(null);
    setSaving(true);
    try {
      await onSave(file.path, draft);
      setPreviewRev((n) => n + 1);
      setSavedFlash(true);
      window.setTimeout(() => setSavedFlash(false), 1800);
    } catch (eObj) {
      setErr(extractErrorMessage(eObj, "Failed saving file."));
    } finally {
      setSaving(false);
    }
  }

  function handleCopy() {
    if (!file || isBinaryFile) {
      return;
    }
    void navigator.clipboard?.writeText(draft).then(() => {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    });
  }

  async function handleDownload() {
    if (!file || downloading) {
      return;
    }
    setErr(null);
    setDownloading(true);
    try {
      const res = await client.downloadWorkspaceFile(file.mission_id, file.path, fileName);
      const notice = res.savedPath ? `Saved to ${res.savedPath}` : `Downloaded ${res.filename}`;
      setDownloadedNotice(notice);
      window.setTimeout(() => {
        setDownloadedNotice((prev) => (prev === notice ? null : prev));
      }, 2800);
    } catch (eObj) {
      setErr(extractErrorMessage(eObj, "Failed downloading file."));
    } finally {
      setDownloading(false);
    }
  }

  const effectiveZoomPct = zoom === "fit" ? fitZoomPct : zoom;

  return (
    <aside
      ref={paneRef}
      className={`file-inspector-pane ${variant === "map" ? "file-inspector-pane-map" : "file-inspector-pane-chat"} ${resizing ? "panel-resizing" : ""}`}
      style={{ width: expanded ? "calc(100% - 28px)" : `min(${paneWidth}px, calc(100% - 28px))` }}
      role="dialog"
      aria-label={file ? `Workspace file ${file.path}` : "Loading workspace file"}
      data-workspace-file-pane={file?.path ?? "loading"}
    >
      <div
        className={`resize-handle resize-handle-left ${resizing ? "resize-handle-active" : ""}`}
        role="separator"
        aria-orientation="vertical"
        aria-label="Resize workspace file pane"
        data-resize-handle="file-pane"
        title="Drag to resize horizontally (double-click to reset)"
        onPointerDown={handleResizeDown}
        onDoubleClick={() => {
          setExpanded(false);
          setPaneWidth(540);
          try {
            localStorage.setItem("captain.filePaneWidth", "540");
          } catch {
            return;
          }
        }}
      />

      <header className="file-pane-head">
        <div className="file-pane-title-wrap">
          <span className={`file-ext-badge file-ext-${ext.kind}`}>{ext.label}</span>
          <div className="file-pane-path-stack">
            {folderParts.length > 0 && (
              <span className="file-pane-folder mono">{folderParts.join(" / ")} /</span>
            )}
            <h2 className="file-pane-name mono">{file ? fileName : "Loading..."}</h2>
          </div>
        </div>
        <div className="file-pane-actions">
          {supportsPreviewToggle && file && (
            <div className="file-mode-toggle" role="tablist" aria-label="View mode">
              <button
                type="button"
                role="tab"
                aria-selected={mode === "preview"}
                data-file-view-mode="preview"
                className={`file-mode-btn ${mode === "preview" ? "file-mode-btn-active" : ""}`}
                onClick={() => setMode("preview")}
              >
                Preview
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={mode === "source"}
                data-file-view-mode="source"
                className={`file-mode-btn ${mode === "source" ? "file-mode-btn-active" : ""}`}
                onClick={() => setMode("source")}
              >
                Source
              </button>
            </div>
          )}
          {file && (
            <button
              type="button"
              className="btn-pill btn-pill-subtle file-dl-btn"
              data-action="download-workspace-file"
              disabled={downloading}
              onClick={() => void handleDownload()}
              title={downloadedNotice ?? `Download ${fileName} to Downloads`}
            >
              <DownloadIcon size={12} />
              <span>{downloading ? "Saving..." : downloadedNotice ? "Saved" : "Download"}</span>
            </button>
          )}
          {file && !isBinaryFile && (
            <button
              type="button"
              className="btn-pill btn-pill-subtle"
              onClick={handleCopy}
              title={isTruncated ? "Copy loaded preview text" : "Copy file contents"}
            >
              {copied ? "Copied" : isTruncated ? "Copy preview" : "Copy"}
            </button>
          )}
          {file && isDirty && (
            <button
              type="button"
              className="btn-pill btn-pill-accent"
              data-action="save-workspace-pane"
              disabled={saving}
              onClick={() => void handleSave()}
            >
              {saving ? "Saving..." : "Save"}
            </button>
          )}
          {savedFlash && !isDirty && <span className="file-saved-tag">Saved</span>}
          <button
            type="button"
            className="icon-btn"
            data-action="toggle-expand-file-pane"
            aria-label={expanded ? "Restore file pane width" : "Expand file pane"}
            title={expanded ? "Restore pane width" : "Expand pane to full width"}
            onClick={() => setExpanded((prev) => !prev)}
          >
            <ExpandIcon expanded={expanded} size={13} />
          </button>
          <button
            type="button"
            className="icon-btn"
            aria-label="Close file pane"
            onClick={onClose}
          >
            ✕
          </button>
        </div>
      </header>

      {file && (
        <div className="file-pane-details" data-file-pane-details>
          <div className="file-detail-grid">
            <div className="file-detail-item">
              <span className="file-detail-label">Author</span>
              <span className="file-detail-author">
                <AvatarPortrait
                  avatarId={file.updated_by.toLowerCase()}
                  name={file.updated_by}
                  size={18}
                />
                <span className="file-pane-meta-val">{file.updated_by}</span>
              </span>
            </div>
            <div className="file-detail-item">
              <span className="file-detail-label">Size &amp; updated</span>
              <span className="file-pane-meta-val mono">
                {formatBytes(file.size_bytes)}
                {naturalDims ? ` · ${naturalDims.w}×${naturalDims.h}` : ""}
                {mediaDuration !== null ? ` · ${formatDuration(mediaDuration)}` : ""} ·{" "}
                {formatUpdatedAt(file.updated_at)}
              </span>
            </div>
            <div className="file-detail-item">
              <span className="file-detail-label">Workspace scope</span>
              <span className="file-pane-meta-val" title={sharedDir || "Shared workspace"}>
                All {fleetAgentCount} {fleetAgentCount === 1 ? "agent" : "agents"} in {fleetName}
                &apos;s fleet
              </span>
            </div>
          </div>

          <div className="file-readers-row">
            <span className="file-detail-label">Read by ({readers.length})</span>
            {readers.length > 0 ? (
              <div className="file-reader-chips" data-file-readers>
                {readers.map((reader) => (
                  <span key={reader} className="file-reader-chip">
                    <AvatarPortrait avatarId={reader.toLowerCase()} name={reader} size={14} />
                    <span>{reader}</span>
                  </span>
                ))}
              </div>
            ) : (
              <span className="file-readers-none">
                No agent reads logged yet (tracks CLI &amp; tool reads automatically)
              </span>
            )}
          </div>
        </div>
      )}

      {err && (
        <div className="file-pane-err" role="alert">
          <span className="file-pane-err-text">{err}</span>
          <DismissButton label="Dismiss error" onDismiss={() => setErr(null)} />
        </div>
      )}

      <div className="file-pane-body">
        {loading && !file ? (
          <div className="plane-chat-empty">Loading workspace file...</div>
        ) : file && mode === "preview" && ext.kind === "html" ? (
          <div className="file-pane-html-wrap">
            <div className="file-pane-sandbox-bar">
              <span>
                {isDirty
                  ? "Unsaved edits in Source (click Save to refresh preview)"
                  : "Sandboxed live HTML preview"}
              </span>
              <button
                type="button"
                className="file-sandbox-src-link"
                onClick={() => setMode("source")}
              >
                Inspect / edit source →
              </button>
            </div>
            <iframe
              className="file-pane-iframe"
              data-html-preview-frame
              sandbox="allow-scripts"
              src={htmlFrameUrl ? appendRev(htmlFrameUrl, previewRev) : undefined}
              srcDoc={htmlFrameUrl ? undefined : draft}
              title={`HTML preview of ${file.path}`}
            />
          </div>
        ) : file &&
          ((mode === "preview" && ext.kind === "svg") || ext.kind === "image") ? (
          <div className="file-pane-media-wrap">
            <div className="file-pane-media-bar">
              <div className="file-media-seg" role="group" aria-label="Canvas backdrop">
                {(["checker", "dark", "light"] as const).map((bg) => (
                  <button
                    key={bg}
                    type="button"
                    className={`file-media-seg-btn ${backdrop === bg ? "file-media-seg-active" : ""}`}
                    onClick={() => setBackdrop(bg)}
                  >
                    {bg === "checker" ? "Grid" : bg === "dark" ? "Dark" : "Light"}
                  </button>
                ))}
              </div>
              <div className="file-media-seg" role="group" aria-label="Zoom level">
                <button
                  type="button"
                  data-media-zoom="fit"
                  className={`file-media-seg-btn ${zoom === "fit" ? "file-media-seg-active" : ""}`}
                  onClick={() => applyImageZoom("fit")}
                  title="Fit to pane (0)"
                >
                  Fit
                </button>
                <button
                  type="button"
                  data-media-zoom="out"
                  className="file-media-seg-btn"
                  aria-label="Zoom out"
                  disabled={effectiveZoomPct <= IMAGE_ZOOM_MIN}
                  onClick={() => applyImageZoom(stepZoomPercent(effectiveZoomPct, "out"))}
                  title="Zoom out (-)"
                >
                  −
                </button>
                <button
                  type="button"
                  data-media-zoom="100"
                  className={`file-media-seg-btn file-media-zoom-val mono ${zoom === 100 ? "file-media-seg-active" : ""}`}
                  onClick={() => applyImageZoom(100)}
                  title="Actual size 100% (1)"
                >
                  {effectiveZoomPct}%
                </button>
                <button
                  type="button"
                  data-media-zoom="in"
                  className="file-media-seg-btn"
                  aria-label="Zoom in"
                  disabled={effectiveZoomPct >= IMAGE_ZOOM_MAX}
                  onClick={() => applyImageZoom(stepZoomPercent(effectiveZoomPct, "in"))}
                  title="Zoom in (+)"
                >
                  +
                </button>
              </div>
            </div>
            <div
              ref={mediaStageRef}
              tabIndex={0}
              className={`file-pane-media-stage file-media-bg-${backdrop} ${canPan ? "file-pane-media-stage-pannable" : ""} ${isPanning ? "file-pane-media-stage-panning" : ""}`}
              data-media-preview-stage={ext.kind}
              title={
                canPan
                  ? "Drag to pan · Ctrl/Cmd + scroll to zoom · Double-click to fit"
                  : "Double-click or Ctrl/Cmd + scroll to zoom"
              }
              onPointerDown={handleMediaPointerDown}
              onPointerMove={handleMediaPointerMove}
              onPointerUp={handleMediaPointerEnd}
              onPointerCancel={handleMediaPointerEnd}
              onDoubleClick={handleMediaDoubleClick}
              onKeyDown={handleMediaKeyDown}
            >
              {mediaErr || !imageSrc ? (
                <div className="plane-chat-empty">
                  Unable to render preview for {file.path}.
                </div>
              ) : (
                <div
                  className={`file-pane-media-canvas ${zoom === "fit" ? "file-pane-media-canvas-fit" : ""}`}
                >
                  <img
                    ref={mediaImgRef}
                    className={`file-pane-media-img ${zoom === "fit" ? "file-pane-media-fit" : ""}`}
                    data-media-preview-img={ext.kind}
                    src={imageSrc}
                    alt={file.path}
                    draggable={false}
                    style={
                      zoom === "fit"
                        ? undefined
                        : naturalDims
                          ? {
                              width: `${Math.max(1, Math.round((naturalDims.w * zoom) / 100))}px`,
                              height: `${Math.max(1, Math.round((naturalDims.h * zoom) / 100))}px`,
                              maxWidth: "none",
                              maxHeight: "none",
                            }
                          : {
                              width: `${zoom}%`,
                              maxWidth: "none",
                              maxHeight: "none",
                            }
                    }
                    onLoad={(e) => {
                      const img = e.currentTarget;
                      if (img.naturalWidth > 0 && img.naturalHeight > 0) {
                        const dims = { w: img.naturalWidth, h: img.naturalHeight };
                        naturalDimsRef.current = dims;
                        setNaturalDims(dims);
                      }
                      updateStageMetrics();
                    }}
                    onError={() => setMediaErr(true)}
                  />
                </div>
              )}
            </div>
          </div>
        ) : file && ext.kind === "video" ? (
          <div className="file-pane-media-wrap">
            <div className="file-pane-media-stage file-media-bg-dark" data-media-preview-stage="video">
              {mediaErr || !effectiveVideoSrc ? (
                <div className="plane-chat-empty">
                  Unable to play video {file.path}.
                </div>
              ) : (
                <div className="file-pane-transcode-wrap">
                  {mediaTranscoding && (
                    <div className="file-pane-transcode-pill" role="status">
                      Converting video for playback...
                    </div>
                  )}
                  <video
                    key={effectiveVideoSrc}
                    className="file-pane-video"
                    data-media-preview-video
                    controls
                    playsInline
                    preload="metadata"
                    src={effectiveVideoSrc}
                    onLoadedMetadata={(e) => {
                      const v = e.currentTarget;
                      if (!useVideoTranscode && canServerTranscode && v.videoWidth === 0) {
                        setMediaTranscode(true);
                        setMediaTranscoding(true);
                        return;
                      }
                      setMediaTranscoding(false);
                      if (v.videoWidth > 0 && v.videoHeight > 0) {
                        setNaturalDims({ w: v.videoWidth, h: v.videoHeight });
                      }
                      if (Number.isFinite(v.duration) && v.duration > 0) {
                        setMediaDuration(v.duration);
                      }
                    }}
                    onLoadedData={() => setMediaTranscoding(false)}
                    onCanPlay={() => setMediaTranscoding(false)}
                    onError={() => {
                      if (!useVideoTranscode && canServerTranscode) {
                        setMediaTranscode(true);
                        setMediaTranscoding(true);
                        return;
                      }
                      setMediaTranscoding(false);
                      setMediaErr(true);
                    }}
                  />
                </div>
              )}
            </div>
          </div>
        ) : file && ext.kind === "audio" ? (
          <div className="file-pane-media-wrap">
            <div className="file-pane-audio-stage" data-media-preview-stage="audio">
              {mediaErr || !effectiveAudioSrc ? (
                <div className="plane-chat-empty">
                  Unable to play audio {file.path}.
                </div>
              ) : (
                <div className="file-pane-audio-card">
                  <div className="file-pane-audio-head">
                    <span className="file-ext-badge file-ext-audio">{ext.label}</span>
                    <div className="file-pane-audio-meta">
                      <div className="file-pane-audio-title mono">{fileName}</div>
                      <div className="file-pane-audio-sub mono">
                        {formatBytes(file.size_bytes)}
                        {mediaDuration !== null ? ` · ${formatDuration(mediaDuration)}` : ""}
                        {file.mime_type ? ` · ${file.mime_type}` : ""}
                      </div>
                    </div>
                  </div>
                  {mediaTranscoding && (
                    <div className="file-pane-transcode-pill" role="status">
                      Converting audio for playback...
                    </div>
                  )}
                  <audio
                    key={effectiveAudioSrc}
                    className="file-pane-audio"
                    data-media-preview-audio
                    controls
                    preload="metadata"
                    src={effectiveAudioSrc}
                    onLoadedMetadata={(e) => {
                      setMediaTranscoding(false);
                      const a = e.currentTarget;
                      if (Number.isFinite(a.duration) && a.duration > 0) {
                        setMediaDuration(a.duration);
                      }
                    }}
                    onCanPlay={() => setMediaTranscoding(false)}
                    onError={() => {
                      if (!useAudioTranscode && canServerTranscode) {
                        setMediaTranscode(true);
                        setMediaTranscoding(true);
                        return;
                      }
                      setMediaTranscoding(false);
                      setMediaErr(true);
                    }}
                  />
                </div>
              )}
            </div>
          </div>
        ) : file && ext.kind === "pdf" ? (
          <PdfViewer
            missionId={file.mission_id}
            path={file.path}
            fileName={fileName}
            rev={previewRev}
            client={client}
            onDownload={() => void handleDownload()}
            downloading={downloading}
          />
        ) : file && ext.kind === "sheet" && (mode === "preview" || isBinaryFile) ? (
          <SpreadsheetViewer
            missionId={file.mission_id}
            path={file.path}
            fileName={fileName}
            extLabel={ext.label}
            sizeBytes={file.size_bytes}
            rev={previewRev}
            textContent={isEditableSheet ? activeDraft : undefined}
            isTruncated={isTruncated}
            client={client}
            onDownload={() => void handleDownload()}
            downloading={downloading}
          />
        ) : file && isBinaryFile ? (
          <div className="file-binary-fallback-card" data-binary-fallback>
            <span className="file-ext-badge file-ext-text">{ext.label}</span>
            <div className="file-binary-fallback-title mono">{fileName}</div>
            <div className="file-binary-fallback-sub">
              Binary artifact ({file.mime_type || "application/octet-stream"},{" "}
              {formatBytes(file.size_bytes)}). Download a copy or open it directly from the shared
              workspace folder.
            </div>
            <button
              type="button"
              className="btn-pill btn-pill-accent file-dl-btn"
              data-action="binary-fallback-download"
              disabled={downloading}
              onClick={() => void handleDownload()}
            >
              <DownloadIcon size={13} />
              <span>{downloading ? "Saving..." : "Download file"}</span>
            </button>
          </div>
        ) : file && mode === "preview" && ext.kind === "md" ? (
          <div className="file-pane-md-wrap">
            {isTruncated && (
              <div className="file-pane-sandbox-bar">
                <span>
                  Showing first {formatBytes(file.content.length)} of {formatBytes(file.size_bytes)}{" "}
                  (read-only preview)
                </span>
              </div>
            )}
            <MarkdownBody
              text={draft}
              originalPictures
              missionId={file.mission_id}
              sharedDir={sharedDir}
              resolveWorkspaceRawUrl={resolveWorkspaceRawUrl}
              onOpenWorkspaceFile={onOpenWorkspaceFile}
            />
          </div>
        ) : file ? (
          <div className="file-pane-html-wrap">
            {isReadOnlySource && (
              <div className="file-pane-sandbox-bar">
                <span>
                  {isTruncated
                    ? `Showing first ${formatBytes(file.content.length)} of ${formatBytes(file.size_bytes)} (read-only in inspector; open on disk for full source)`
                    : `Large file (${formatBytes(file.size_bytes)}, read-only in inspector; edit directly on disk)`}
                </span>
              </div>
            )}
            <textarea
              id="ws-file-content"
              className="file-pane-source mono"
              aria-label={`Source editor for ${file.path}`}
              value={draft}
              readOnly={isReadOnlySource}
              onChange={(e) => {
                if (!isReadOnlySource) {
                  setDraft(e.target.value);
                }
              }}
              spellCheck={false}
            />
          </div>
        ) : null}
      </div>
    </aside>
  );
}
