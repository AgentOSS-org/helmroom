import {
  useEffect,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from "react";
import type { CaptainClient } from "../api/client";
import type { WorkspacePdfInfo } from "../api/types";

interface Props {
  readonly missionId: string;
  readonly path: string;
  readonly fileName: string;
  readonly rev: number;
  readonly client: CaptainClient;
  readonly onDownload: () => void;
  readonly downloading?: boolean;
}

type PdfZoom = "fit" | 100 | 150 | 200;

interface PageCardProps {
  readonly pageNumber: number;
  readonly totalPages: number;
  readonly missionId: string;
  readonly path: string;
  readonly rev: number;
  readonly zoom: PdfZoom;
  readonly client: CaptainClient;
  readonly shouldLoad: boolean;
  readonly registerRef: (page: number, el: HTMLDivElement | null) => void;
}

function PdfPageCard({
  pageNumber,
  totalPages,
  missionId,
  path,
  rev,
  zoom,
  client,
  shouldLoad,
  registerRef,
}: PageCardProps) {
  const [blobUrl, setBlobUrl] = useState<string | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [failed, setFailed] = useState(false);
  const useAuthFetch = client.hasBearerToken();
  const dpi = zoom === 200 ? 180 : 144;
  const directUrl = !useAuthFetch
    ? client.workspacePdfPageUrl(missionId, path, pageNumber, dpi, rev)
    : null;

  useEffect(() => {
    setLoaded(false);
    setFailed(false);
    if (!useAuthFetch || !shouldLoad) {
      setBlobUrl(null);
      return;
    }
    const ctrl = new AbortController();
    let activeUrl: string | null = null;
    void client
      .fetchWorkspacePdfPageBlob(missionId, path, pageNumber, dpi, ctrl.signal)
      .then((blob) => {
        activeUrl = URL.createObjectURL(blob);
        setBlobUrl(activeUrl);
      })
      .catch(() => {
        if (!ctrl.signal.aborted) {
          setFailed(true);
        }
      });
    return () => {
      ctrl.abort();
      if (activeUrl) {
        URL.revokeObjectURL(activeUrl);
      }
    };
  }, [useAuthFetch, shouldLoad, client, missionId, path, pageNumber, dpi, rev]);

  const imgSrc = shouldLoad ? (useAuthFetch ? blobUrl : directUrl) : null;
  const imgStyle =
    zoom === "fit"
      ? undefined
      : {
          width: `${Math.round((680 * zoom) / 100)}px`,
          maxWidth: "none",
        };

  return (
    <div
      ref={(el) => registerRef(pageNumber, el)}
      className={`pdf-page-card ${zoom === "fit" ? "pdf-page-card-fit" : ""}`}
      data-pdf-page={pageNumber}
    >
      <div className="pdf-page-sheet">
        {failed ? (
          <div className="pdf-page-placeholder">
            Unable to render page {pageNumber} of {totalPages}.
          </div>
        ) : imgSrc ? (
          <>
            {!loaded && (
              <div className="pdf-page-placeholder">Rendering page {pageNumber}...</div>
            )}
            <img
              className={`pdf-page-img ${zoom === "fit" ? "pdf-page-img-fit" : ""} ${loaded ? "pdf-page-img-ready" : "pdf-page-img-loading"}`}
              data-pdf-page-img={pageNumber}
              src={imgSrc}
              alt={`Page ${pageNumber} of ${totalPages}`}
              draggable={false}
              loading="lazy"
              style={imgStyle}
              onLoad={() => setLoaded(true)}
              onError={() => setFailed(true)}
            />
          </>
        ) : (
          <div className="pdf-page-placeholder">Page {pageNumber}</div>
        )}
      </div>
      <div className="pdf-page-caption mono">
        Page {pageNumber} / {totalPages}
      </div>
    </div>
  );
}

export function PdfViewer({
  missionId,
  path,
  fileName,
  rev,
  client,
  onDownload,
  downloading = false,
}: Props) {
  const [info, setInfo] = useState<WorkspacePdfInfo | null>(null);
  const [loadingInfo, setLoadingInfo] = useState(true);
  const [infoErr, setInfoErr] = useState<string | null>(null);
  const [viewMode, setViewMode] = useState<"rendered" | "native">("rendered");
  const [zoom, setZoom] = useState<PdfZoom>("fit");
  const [currentPage, setCurrentPage] = useState(1);
  const [visiblePages, setVisiblePages] = useState<ReadonlySet<number>>(() => new Set([1, 2]));
  const [nativeBlobUrl, setNativeBlobUrl] = useState<string | null>(null);
  const [nativeErr, setNativeErr] = useState<string | null>(null);
  const [canPan, setCanPan] = useState(false);
  const [isPanning, setIsPanning] = useState(false);

  const stageRef = useRef<HTMLDivElement | null>(null);
  const pageRefs = useRef<Map<number, HTMLDivElement>>(new Map());
  const panDragRef = useRef<{
    readonly pointerId: number;
    readonly startX: number;
    readonly startY: number;
    readonly startScrollLeft: number;
    readonly startScrollTop: number;
  } | null>(null);

  useEffect(() => {
    const stage = stageRef.current;
    if (!stage || viewMode !== "rendered") {
      setCanPan(false);
      return;
    }
    const update = () => {
      setCanPan(
        stage.scrollWidth > stage.clientWidth + 1 ||
          stage.scrollHeight > stage.clientHeight + 1,
      );
    };
    update();
    if (typeof ResizeObserver === "undefined") {
      return;
    }
    const ro = new ResizeObserver(update);
    ro.observe(stage);
    return () => ro.disconnect();
  }, [viewMode, zoom, info, visiblePages]);

  function handleStagePointerDown(e: ReactPointerEvent<HTMLDivElement>) {
    if (e.button !== 0 && e.button !== 1) {
      return;
    }
    if ((e.target as HTMLElement | null)?.closest("button, a, input")) {
      return;
    }
    const stage = stageRef.current;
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

  function handleStagePointerMove(e: ReactPointerEvent<HTMLDivElement>) {
    const drag = panDragRef.current;
    const stage = stageRef.current;
    if (!drag || !stage || drag.pointerId !== e.pointerId) {
      return;
    }
    stage.scrollLeft = drag.startScrollLeft - (e.clientX - drag.startX);
    stage.scrollTop = drag.startScrollTop - (e.clientY - drag.startY);
  }

  function handleStagePointerEnd(e: ReactPointerEvent<HTMLDivElement>) {
    const drag = panDragRef.current;
    const stage = stageRef.current;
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

  useEffect(() => {
    let cancelled = false;
    setLoadingInfo(true);
    setInfoErr(null);
    setInfo(null);
    setCurrentPage(1);
    setVisiblePages(new Set([1, 2]));

    void client
      .workspacePdfInfo(missionId, path)
      .then((res) => {
        if (cancelled) {
          return;
        }
        setInfo(res);
        setViewMode(res.renderer_available ? "rendered" : "native");
      })
      .catch((eObj: unknown) => {
        if (cancelled) {
          return;
        }
        setInfoErr(eObj instanceof Error ? eObj.message : "Failed inspecting PDF document.");
      })
      .finally(() => {
        if (!cancelled) {
          setLoadingInfo(false);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [client, missionId, path, rev]);

  const renderedCount = info
    ? Math.max(0, Math.min(info.page_count, info.max_render_pages))
    : 0;

  useEffect(() => {
    if (viewMode !== "rendered" || renderedCount <= 0) {
      return;
    }
    const root = stageRef.current;
    if (!root || typeof IntersectionObserver === "undefined") {
      const all = new Set<number>();
      for (let i = 1; i <= renderedCount; i += 1) {
        all.add(i);
      }
      setVisiblePages(all);
      return;
    }

    const observer = new IntersectionObserver(
      (entries) => {
        const newlyVisible: number[] = [];

        for (const entry of entries) {
          const raw = entry.target.getAttribute("data-pdf-page");
          const page = raw ? Number.parseInt(raw, 10) : NaN;
          if (!Number.isFinite(page)) {
            continue;
          }
          if (entry.isIntersecting) {
            newlyVisible.push(page);
            if (page + 1 <= renderedCount) {
              newlyVisible.push(page + 1);
            }
          }
        }
        if (newlyVisible.length > 0) {
          setVisiblePages((prev) => {
            let changed = false;
            for (const p of newlyVisible) {
              if (!prev.has(p)) {
                changed = true;
                break;
              }
            }
            if (!changed) {
              return prev;
            }
            const next = new Set(prev);
            for (const p of newlyVisible) {
              next.add(p);
            }
            return next;
          });
        }
      },
      {
        root,
        rootMargin: "320px 0px",
        threshold: 0.01,
      },
    );

    const onScroll = () => {
      const rootRect = root.getBoundingClientRect();
      const probeY = rootRect.top + rootRect.height * 0.25;
      let bestPage = 1;
      let bestDist = Number.POSITIVE_INFINITY;
      for (let i = 1; i <= renderedCount; i += 1) {
        const el = pageRefs.current.get(i);
        if (!el) {
          continue;
        }
        const rect = el.getBoundingClientRect();
        if (rect.top <= probeY && rect.bottom >= probeY) {
          bestPage = i;
          bestDist = 0;
          break;
        }
        const dist = Math.abs(rect.top - probeY);
        if (dist < bestDist) {
          bestDist = dist;
          bestPage = i;
        }
      }
      setCurrentPage(bestPage);
    };

    root.addEventListener("scroll", onScroll, { passive: true });
    for (let i = 1; i <= renderedCount; i += 1) {
      const el = pageRefs.current.get(i);
      if (el) {
        observer.observe(el);
      }
    }
    return () => {
      observer.disconnect();
      root.removeEventListener("scroll", onScroll);
    };
  }, [viewMode, renderedCount]);

  useEffect(() => {
    if (viewMode !== "native") {
      setNativeBlobUrl(null);
      setNativeErr(null);
      return;
    }
    const ctrl = new AbortController();
    let createdUrl: string | null = null;
    setNativeErr(null);
    void client
      .fetchWorkspaceRawBytes(missionId, path, { signal: ctrl.signal })
      .then(({ bytes }) => {
        const blob = new Blob([bytes.slice()], { type: "application/pdf" });
        createdUrl = URL.createObjectURL(blob);
        setNativeBlobUrl(createdUrl);
      })
      .catch((eObj: unknown) => {
        if (!ctrl.signal.aborted) {
          setNativeErr(eObj instanceof Error ? eObj.message : "Failed loading PDF.");
        }
      });

    return () => {
      ctrl.abort();
      if (createdUrl) {
        URL.revokeObjectURL(createdUrl);
      }
    };
  }, [viewMode, client, missionId, path, rev]);

  function registerPageRef(page: number, el: HTMLDivElement | null) {
    if (el) {
      pageRefs.current.set(page, el);
    } else {
      pageRefs.current.delete(page);
    }
  }

  function jumpToPage(nextPage: number) {
    if (renderedCount <= 0) {
      return;
    }
    const clamped = Math.max(1, Math.min(renderedCount, nextPage));
    setCurrentPage(clamped);
    setVisiblePages((prev) => {
      if (prev.has(clamped)) {
        return prev;
      }
      const next = new Set(prev);
      next.add(clamped);
      if (clamped + 1 <= renderedCount) {
        next.add(clamped + 1);
      }
      return next;
    });
    const el = pageRefs.current.get(clamped);
    if (el) {
      el.scrollIntoView({ behavior: "smooth", block: "start" });
    }
  }

  if (loadingInfo) {
    return (
      <div className="file-pane-media-wrap" data-pdf-viewer="loading">
        <div className="plane-chat-empty">Inspecting PDF document...</div>
      </div>
    );
  }

  if (infoErr) {
    return (
      <div className="file-pane-media-wrap" data-pdf-viewer="error">
        <div className="file-binary-fallback-card">
          <div className="file-binary-fallback-title">Unable to preview {fileName}</div>
          <div className="file-binary-fallback-sub">{infoErr}</div>
          <button
            type="button"
            className="btn-pill btn-pill-accent"
            disabled={downloading}
            onClick={onDownload}
          >
            {downloading ? "Downloading..." : "Download PDF"}
          </button>
        </div>
      </div>
    );
  }

  const totalPages = info?.page_count ?? 1;
  const rendererAvailable = Boolean(info?.renderer_available);

  return (
    <div className="file-pane-media-wrap" data-pdf-viewer={viewMode}>
      <div className="file-pane-media-bar pdf-viewer-bar">
        {viewMode === "rendered" ? (
          <>
            <div className="pdf-nav-group">
              <button
                type="button"
                className="file-media-seg-btn pdf-nav-btn"
                aria-label="Previous PDF page"
                disabled={currentPage <= 1}
                onClick={() => jumpToPage(currentPage - 1)}
              >
                ‹
              </button>
              <span className="pdf-page-indicator mono" data-pdf-page-indicator>
                Page {currentPage} of {totalPages}
              </span>
              <button
                type="button"
                className="file-media-seg-btn pdf-nav-btn"
                aria-label="Next PDF page"
                disabled={currentPage >= renderedCount}
                onClick={() => jumpToPage(currentPage + 1)}
              >
                ›
              </button>
            </div>

            <div className="pdf-toolbar-right">
              <div className="file-media-seg" role="group" aria-label="PDF zoom level">
                {(["fit", 100, 150, 200] as const).map((z) => (
                  <button
                    key={String(z)}
                    type="button"
                    className={`file-media-seg-btn ${zoom === z ? "file-media-seg-active" : ""}`}
                    onClick={() => setZoom(z)}
                  >
                    {z === "fit" ? "Fit" : `${z}%`}
                  </button>
                ))}
              </div>
              <button
                type="button"
                className="btn-pill btn-pill-subtle pdf-mode-switch"
                data-action="pdf-toggle-native"
                onClick={() => setViewMode("native")}
                title="Switch to native browser PDF embed"
              >
                Native PDF
              </button>
            </div>
          </>
        ) : (
          <>
            <span className="pdf-native-label">
              Native PDF viewer{info?.title ? ` · ${info.title}` : ""} ({totalPages}{" "}
              {totalPages === 1 ? "page" : "pages"})
            </span>
            <div className="pdf-toolbar-right">
              {rendererAvailable && (
                <button
                  type="button"
                  className="btn-pill btn-pill-subtle pdf-mode-switch"
                  data-action="pdf-toggle-rendered"
                  onClick={() => setViewMode("rendered")}
                >
                  Page view
                </button>
              )}
              <button
                type="button"
                className="btn-pill btn-pill-subtle"
                disabled={downloading}
                onClick={onDownload}
              >
                {downloading ? "Downloading..." : "Download"}
              </button>
            </div>
          </>
        )}
      </div>

      {viewMode === "rendered" ? (
        <div
          ref={stageRef}
          className={`pdf-viewer-stage ${canPan ? "pdf-viewer-stage-pannable" : ""} ${isPanning ? "pdf-viewer-stage-panning" : ""}`}
          data-pdf-stage="rendered"
          onPointerDown={handleStagePointerDown}
          onPointerMove={handleStagePointerMove}
          onPointerUp={handleStagePointerEnd}
          onPointerCancel={handleStagePointerEnd}
        >
          <div className="pdf-pages-column">
            {Array.from({ length: renderedCount }, (_, idx) => idx + 1).map((pageNum) => (
              <PdfPageCard
                key={`${missionId}:${path}:${rev}:${pageNum}`}
                pageNumber={pageNum}
                totalPages={totalPages}
                missionId={missionId}
                path={path}
                rev={rev}
                zoom={zoom}
                client={client}
                shouldLoad={visiblePages.has(pageNum)}
                registerRef={registerPageRef}
              />
            ))}
            {info && info.page_count > info.max_render_pages && (
              <div className="pdf-truncated-banner">
                <span>
                  Showing first {info.max_render_pages} of {info.page_count} pages. Download to
                  view the complete document.
                </span>
                <button
                  type="button"
                  className="btn-pill btn-pill-accent"
                  disabled={downloading}
                  onClick={onDownload}
                >
                  Download PDF
                </button>
              </div>
            )}
          </div>
        </div>
      ) : (
        <div className="pdf-native-wrap" data-pdf-stage="native">
          {nativeErr ? (
            <div className="file-binary-fallback-card">
              <div className="file-binary-fallback-title">Unable to load native PDF embed</div>
              <div className="file-binary-fallback-sub">{nativeErr}</div>
              <button
                type="button"
                className="btn-pill btn-pill-accent"
                disabled={downloading}
                onClick={onDownload}
              >
                Download PDF
              </button>
            </div>
          ) : nativeBlobUrl ? (
            <iframe
              className="file-pane-iframe"
              data-pdf-native-frame
              src={nativeBlobUrl}
              title={`PDF preview of ${fileName}`}
            />
          ) : (
            <div className="plane-chat-empty">Loading PDF...</div>
          )}
        </div>
      )}
    </div>
  );
}
