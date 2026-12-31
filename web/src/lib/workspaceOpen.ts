// why: a path clicked in chat can name a file, a folder, or nothing in the Captain's shared workspace, and
// only the first has contents to open. This module tells the three apart and words what the console says
// about the other two, so the room never answers a click with an error it cannot take back.
import { extractErrorMessage } from "../utils/fileViewer";

/**
 * A path as the shared workspace names it: forward slashes, with no `.` step and no slash at either end
 * or doubled. A `..` step is kept, so a link that leaves the workspace is still asked about as written.
 */
export function cleanWorkspacePath(raw: string): string {
  return raw
    .trim()
    .replace(/\\/g, "/")
    .split("/")
    .filter((part) => part.length > 0 && part !== ".")
    .join("/");
}

/** The folder a path lies in, or "" when it lies at the top of the workspace. */
export function parentWorkspaceFolder(path: string): string {
  const at = path.lastIndexOf("/");
  return at === -1 ? "" : path.slice(0, at);
}

/** A folder and every folder above it, outermost first: `a/b/c` gives `a`, `a/b`, `a/b/c`. */
export function workspaceFolderChain(path: string): string[] {
  const clean = cleanWorkspacePath(path);
  const parts = clean.length === 0 ? [] : clean.split("/");
  return parts.map((_, idx) => parts.slice(0, idx + 1).join("/"));
}

/** Whether the workspace listing the console already holds shows a folder at `path`. */
export function isListedWorkspaceFolder(
  path: string,
  files: readonly { readonly path: string }[],
  folders: readonly string[],
): boolean {
  if (path.length === 0 || files.some((f) => f.path === path)) {
    return false;
  }
  const below = `${path}/`;
  return (
    folders.some((dir) => dir === path || dir.startsWith(below)) ||
    files.some((f) => f.path.startsWith(below))
  );
}

/**
 * True when the daemon answered a file read with "there is no file to read at this path": nothing is
 * there (404), or the path is a folder or one the workspace cannot hold (400). Anything else, such as
 * a daemon that did not answer, says nothing about the path.
 */
export function saysNoFileThere(err: unknown): boolean {
  if (err === null || typeof err !== "object" || !("status" in err)) {
    return false;
  }
  const status = (err as { readonly status?: unknown }).status;
  return status === 404 || status === 400;
}

/** A request to show a folder of a Captain's workspace in the Workspace list. An empty path asks for the list itself. */
export interface WorkspaceFolderReveal {
  readonly missionId: string;
  readonly path: string;
}

/** What the console says when a click on a workspace path could not open anything. */
export interface WorkspaceNotice {
  /** `info` for a path that is simply not there; `error` when the daemon failed to answer or to deliver. */
  readonly tone: "info" | "error";
  readonly title: string;
  readonly detail: string;
  /** Offer to open the Workspace list, where the right file can be found. */
  readonly canBrowse: boolean;
}

/** Nothing is at the path in the Captain's shared workspace. */
export function describeMissingPath(
  path: string,
  captainName: string,
  canBrowse: boolean,
): WorkspaceNotice {
  return {
    tone: "info",
    title: `“${path}” is not in ${captainName}’s shared workspace.`,
    detail: "It may have been moved or deleted, or the link may point outside this workspace.",
    canBrowse,
  };
}

/** The path is a folder, but of a Captain whose workspace is not the one on screen. */
export function describeFolderElsewhere(path: string, captainName: string): WorkspaceNotice {
  return {
    tone: "info",
    title: `“${path}” is a folder in ${captainName}’s shared workspace.`,
    detail: `Open ${captainName}’s room to browse it in the Workspace tab.`,
    canBrowse: false,
  };
}

/** A message was not taken, and the reader has since gone to another room. */
export function describeUnsentMessage(
  captainName: string,
  toCrewmate: boolean,
  err: unknown,
): WorkspaceNotice {
  const where = toCrewmate ? `a crewmate of ${captainName}` : captainName;
  return {
    tone: "error",
    title: `Your message to ${where} was not sent.`,
    detail: `It is back in the message box of that room. ${extractErrorMessage(err, "The Helmroom daemon did not take it.")}`,
    canBrowse: false,
  };
}

/** The daemon could not be asked, or failed while reading. */
export function describeOpenFailure(path: string, err: unknown): WorkspaceNotice {
  return {
    tone: "error",
    title: `Could not open “${path}”.`,
    detail: extractErrorMessage(err, "The Helmroom daemon did not return the file."),
    canBrowse: false,
  };
}

/** A download did not arrive. */
export function describeDownloadFailure(path: string, err: unknown): WorkspaceNotice {
  return {
    tone: "error",
    title: `Could not download “${path}”.`,
    detail: extractErrorMessage(err, "The Helmroom daemon did not return the file."),
    canBrowse: false,
  };
}
