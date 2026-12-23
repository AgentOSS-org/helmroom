interface TauriInternals {
  readonly invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
}

interface TauriWindow extends Window {
  readonly __TAURI_INTERNALS__?: TauriInternals;
}

function getTauriInvoke(): TauriInternals["invoke"] | null {
  if (typeof window === "undefined") {
    return null;
  }
  const invoke = (window as TauriWindow).__TAURI_INTERNALS__?.invoke;
  return typeof invoke === "function" ? invoke : null;
}

export function openExternalUrl(url: string): void {
  const trimmed = url.trim();
  if (!trimmed.startsWith("https://") && !trimmed.startsWith("http://")) {
    return;
  }
  const invoke = getTauriInvoke();
  if (invoke) {
    void invoke("open_external_url", { url: trimmed }).catch(() => {
      window.open(trimmed, "_blank", "noopener,noreferrer");
    });
    return;
  }
  if (typeof window !== "undefined") {
    window.open(trimmed, "_blank", "noopener,noreferrer");
  }
}

export function installExternalLinkHandler(): void {
  if (typeof document === "undefined") {
    return;
  }
  document.addEventListener(
    "click",
    (event) => {
      const invoke = getTauriInvoke();
      if (!invoke) {
        return;
      }
      const target = event.target;
      if (!(target instanceof Element)) {
        return;
      }
      const anchor = target.closest("a[href]");
      if (!(anchor instanceof HTMLAnchorElement)) {
        return;
      }
      const href = anchor.getAttribute("href")?.trim() ?? "";
      if (
        anchor.getAttribute("target") === "_blank" &&
        (href.startsWith("https://") || href.startsWith("http://"))
      ) {
        event.preventDefault();
        openExternalUrl(href);
      }
    },
    true,
  );
}
