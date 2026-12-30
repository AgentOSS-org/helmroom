import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { CaptainApiError } from "../src/api/client";
import {
  cleanWorkspacePath,
  describeDownloadFailure,
  describeFolderElsewhere,
  describeMissingPath,
  describeOpenFailure,
  isListedWorkspaceFolder,
  parentWorkspaceFolder,
  saysNoFileThere,
  workspaceFolderChain,
} from "../src/lib/workspaceOpen";

// why: a click on `flagship/v2-console` in chat asked the daemon for a file of that name, and the answer
// "Shared file 'flagship/v2-console' not found." went up as an error with no way to close it. These are the
// rules that now tell a folder from a file from nothing, and the words the console uses for each.

const files = (...paths: string[]) => paths.map((path) => ({ path }));

describe("a path as the shared workspace names it", () => {
  it("drops what a link adds around a path: `./`, a slash at either end or doubled, and stray space", () => {
    assert.equal(cleanWorkspacePath("flagship/v2-console"), "flagship/v2-console");
    assert.equal(cleanWorkspacePath("flagship/v2-console/"), "flagship/v2-console");
    assert.equal(cleanWorkspacePath("./flagship/v2-console"), "flagship/v2-console");
    assert.equal(cleanWorkspacePath("././notes/plan.md"), "notes/plan.md");
    assert.equal(cleanWorkspacePath("  /notes/plan.md//  "), "notes/plan.md");
    assert.equal(cleanWorkspacePath("notes/./drafts//plan.md"), "notes/drafts/plan.md");
    assert.equal(cleanWorkspacePath("notes\\plan.md"), "notes/plan.md");
  });

  it("leaves nothing of a path that names only the top of the workspace", () => {
    for (const raw of ["", " ", "/", "./", "//", ".", "./."]) {
      assert.equal(cleanWorkspacePath(raw), "", JSON.stringify(raw));
    }
  });

  it("keeps a step out of the workspace, so the daemon is asked about the link as it was written", () => {
    assert.equal(cleanWorkspacePath("../m-other/flagship/v2-console"), "../m-other/flagship/v2-console");
    assert.equal(cleanWorkspacePath("notes/../../outside.md"), "notes/../../outside.md");
  });

  it("names the folder a path lies in, and the top as an empty name", () => {
    assert.equal(parentWorkspaceFolder("flagship/v2-console"), "flagship");
    assert.equal(parentWorkspaceFolder("a/b/c/d.md"), "a/b/c");
    assert.equal(parentWorkspaceFolder("README.md"), "");
    assert.equal(parentWorkspaceFolder(""), "");
  });

  it("lists a folder and every folder above it, outermost first", () => {
    assert.deepEqual(workspaceFolderChain("flagship/v2-console"), ["flagship", "flagship/v2-console"]);
    assert.deepEqual(workspaceFolderChain("a/b/c"), ["a", "a/b", "a/b/c"]);
    assert.deepEqual(workspaceFolderChain("./a//b/"), ["a", "a/b"]);
    assert.deepEqual(workspaceFolderChain("solo"), ["solo"]);
    assert.deepEqual(workspaceFolderChain(""), []);
    assert.deepEqual(workspaceFolderChain("/"), []);
  });
});

describe("whether the listing on screen shows a folder at a path", () => {
  it("knows a folder the daemon listed by name", () => {
    assert.equal(isListedWorkspaceFolder("flagship/v2-console", [], ["flagship", "flagship/v2-console"]), true);
    assert.equal(isListedWorkspaceFolder("flagship", [], ["flagship", "flagship/v2-console"]), true);
  });

  it("knows a folder from the files and folders below it, when the listing does not name it", () => {
    assert.equal(isListedWorkspaceFolder("flagship", files("flagship/v2-console/PREDICTION.md"), []), true);
    assert.equal(
      isListedWorkspaceFolder("flagship/v2-console", files("flagship/v2-console/PREDICTION.md"), []),
      true,
    );
    assert.equal(isListedWorkspaceFolder("a", [], ["a/b/c"]), true);
  });

  it("does not take a file, a missing path, or a name that merely starts the same for a folder", () => {
    const listed = files("notes/plan.md", "flagship-notes.md", "flagship/v2-console/PREDICTION.md");
    assert.equal(isListedWorkspaceFolder("notes/plan.md", listed, ["notes", "flagship"]), false);
    assert.equal(isListedWorkspaceFolder("flagship/v3-console", listed, ["flagship"]), false);
    assert.equal(isListedWorkspaceFolder("flag", listed, ["flagship"]), false);
    assert.equal(isListedWorkspaceFolder("flagship/v2", listed, ["flagship", "flagship/v2-console"]), false);
    assert.equal(isListedWorkspaceFolder("", listed, ["notes"]), false, "the top of the workspace is not a folder in it");
  });
});

describe("what a refused read says about the path", () => {
  it("reads 404 and 400 as the daemon saying no file is there", () => {
    const missing = new CaptainApiError("E_NOT_FOUND", "Shared file 'flagship/v2-console' not found.", "", 404);
    const folder = new CaptainApiError(
      "E_INVALID_INPUT",
      "'flagship/v2-console' is a folder in the shared workspace, not a file.",
      "",
      400,
    );
    assert.equal(saysNoFileThere(missing), true);
    assert.equal(saysNoFileThere(folder), true);
  });

  it("reads nothing about the path into a daemon that failed or did not answer", () => {
    assert.equal(saysNoFileThere(new CaptainApiError("E_INTERNAL", "Failed reading shared file", "", 500)), false);
    assert.equal(saysNoFileThere(new CaptainApiError("E_UNREACHABLE", "Could not reach the daemon.", "", 0)), false);
    assert.equal(saysNoFileThere(new CaptainApiError("E_TIMEOUT", "Request timed out.", "", 504)), false);
    assert.equal(saysNoFileThere(new CaptainApiError("E_FORBIDDEN", "No access.", "", 403)), false);
    assert.equal(saysNoFileThere(new Error("boom")), false);
    assert.equal(saysNoFileThere("Shared file 'x' not found."), false);
    assert.equal(saysNoFileThere(null), false);
    assert.equal(saysNoFileThere(undefined), false);
  });
});

describe("the words for a click that opened nothing", () => {
  it("says calmly that a path is not in the Captain's workspace, without the daemon's error text", () => {
    const notice = describeMissingPath("flagship/v2-console", "The True King", true);
    assert.equal(notice.tone, "info");
    assert.equal(notice.title, "“flagship/v2-console” is not in The True King’s shared workspace.");
    assert.match(notice.detail, /moved or deleted/);
    assert.match(notice.detail, /outside this workspace/);
    assert.equal(notice.canBrowse, true);
    assert.doesNotMatch(`${notice.title} ${notice.detail}`, /Shared file|not found|E_NOT_FOUND/);
  });

  it("offers the Workspace list only where that list is the one on screen", () => {
    assert.equal(describeMissingPath("a.md", "Nova", false).canBrowse, false);
    assert.equal(describeFolderElsewhere("flagship", "Nova").canBrowse, false);
  });

  it("says whose workspace a folder is in when it is not the one on screen", () => {
    const notice = describeFolderElsewhere("flagship/v2-console", "Nova");
    assert.equal(notice.tone, "info");
    assert.equal(notice.title, "“flagship/v2-console” is a folder in Nova’s shared workspace.");
    assert.match(notice.detail, /Open Nova’s room/);
  });

  it("keeps the daemon's own words for a read or a download that failed", () => {
    const failed = new CaptainApiError("E_INTERNAL", "Failed reading shared file 'a.md': disk error", "", 500);
    const open = describeOpenFailure("a.md", failed);
    assert.equal(open.tone, "error");
    assert.equal(open.title, "Could not open “a.md”.");
    assert.equal(open.detail, "Failed reading shared file 'a.md': disk error");
    assert.equal(open.canBrowse, false);

    const download = describeDownloadFailure("reports/q4.pdf", "Save was cancelled");
    assert.equal(download.tone, "error");
    assert.equal(download.title, "Could not download “reports/q4.pdf”.");
    assert.equal(download.detail, "Save was cancelled", "a desktop shell rejects with plain text");
  });

  it("has something to say when the failure carries no message", () => {
    assert.equal(describeOpenFailure("a.md", {}).detail, "The Helmroom daemon did not return the file.");
    assert.equal(describeDownloadFailure("a.md", new Error("  ")).detail, "The Helmroom daemon did not return the file.");
  });
});
