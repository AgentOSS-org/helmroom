import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  IMAGE_ZOOM_MAX,
  IMAGE_ZOOM_MIN,
  clampZoomPercent,
  classifyTauriDownloadError,
  computeDoubleClickZoom,
  computeFitZoomPercent,
  computeWheelZoomPercent,
  computeZoomScrollPosition,
  extractErrorMessage,
  stepZoomPercent,
} from "../src/utils/fileViewer";

describe("extractErrorMessage", () => {
  it("reads Error instances, plain Tauri string rejections, and message objects", () => {
    assert.equal(extractErrorMessage(new Error("Disk full"), "Fallback"), "Disk full");
    assert.equal(
      extractErrorMessage("Download exceeds maximum allowed size of 50 MiB.", "Fallback"),
      "Download exceeds maximum allowed size of 50 MiB.",
    );
    assert.equal(extractErrorMessage({ message: "Permission denied" }, "Fallback"), "Permission denied");
    assert.equal(extractErrorMessage("   ", "Fallback"), "Fallback");
    assert.equal(extractErrorMessage(null, "Fallback"), "Fallback");
  });
});

describe("classifyTauriDownloadError", () => {
  it("flags outdated desktop shell / ACL rejections with an actionable hint", () => {
    for (const raw of [
      "Command save_download_to_downloads not found",
      "save_download_to_downloads is not allowed by ACL",
      "Command save_download_to_downloads not allowed on window main",
      "unknown command save_download_to_downloads",
    ]) {
      const res = classifyTauriDownloadError(raw);
      assert.equal(res.isShellMismatch, true, raw);
      assert.match(res.message, /helmroom-desktop/i);
      assert.match(res.message, /browser/i);
    }
  });

  it("preserves real Rust filesystem and size errors verbatim", () => {
    for (const raw of [
      "Download exceeds maximum allowed size of 50 MiB.",
      "Failed writing downloaded file: No space left on device",
      "Could not determine the Downloads directory on this system.",
    ]) {
      const res = classifyTauriDownloadError(raw);
      assert.equal(res.isShellMismatch, false, raw);
      assert.equal(res.message, raw);
    }
  });
});

describe("image zoom math", () => {
  it("computes fit zoom without upscaling small images", () => {
    assert.equal(computeFitZoomPercent(2000, 1000, 540, 540, 40), 25);
    assert.equal(computeFitZoomPercent(200, 100, 540, 540, 40), 100);
    assert.equal(computeFitZoomPercent(0, 100, 540, 540, 40), 100);
  });

  it("steps cleanly across presets and clamps to min/max", () => {
    assert.equal(stepZoomPercent(16, "in"), 25);
    assert.equal(stepZoomPercent(25, "in"), 50);
    assert.equal(stepZoomPercent(100, "in"), 125);
    assert.equal(stepZoomPercent(400, "in"), IMAGE_ZOOM_MAX);
    assert.equal(stepZoomPercent(100, "out"), 75);
    assert.equal(stepZoomPercent(25, "out"), IMAGE_ZOOM_MIN);
    assert.equal(clampZoomPercent(999), IMAGE_ZOOM_MAX);
    assert.equal(clampZoomPercent(5), IMAGE_ZOOM_MIN);
    assert.equal(clampZoomPercent(Number.NaN), 100);
  });

  it("adjusts wheel zoom smoothly and respects bounds", () => {
    assert.ok(computeWheelZoomPercent(100, -100) > 100);
    assert.ok(computeWheelZoomPercent(100, 100) < 100);
    assert.equal(computeWheelZoomPercent(IMAGE_ZOOM_MAX, -100), IMAGE_ZOOM_MAX);
    assert.equal(computeWheelZoomPercent(IMAGE_ZOOM_MIN, 100), IMAGE_ZOOM_MIN);
    assert.equal(computeWheelZoomPercent(100, 0), 100);
  });

  it("toggles double-click between fit and 100%/200%", () => {
    assert.equal(computeDoubleClickZoom("fit", 40), 100);
    assert.equal(computeDoubleClickZoom("fit", 100), 200);
    assert.equal(computeDoubleClickZoom(100, 40), "fit");
    assert.equal(computeDoubleClickZoom(200, 100), "fit");
  });

  it("keeps the pixel under the pointer anchored when zooming in and out", () => {
    const centered = computeZoomScrollPosition({
      prevImgW: 460,
      prevImgH: 230,
      nextImgW: 2000,
      nextImgH: 1000,
      viewportW: 500,
      viewportH: 500,
      scrollLeft: 0,
      scrollTop: 0,
      pointerX: 250,
      pointerY: 250,
      padding: 20,
    });
    assert.deepEqual(centered, { scrollLeft: 770, scrollTop: 270 });

    const topLeft = computeZoomScrollPosition({
      prevImgW: 460,
      prevImgH: 230,
      nextImgW: 2000,
      nextImgH: 1000,
      viewportW: 500,
      viewportH: 500,
      scrollLeft: 0,
      scrollTop: 0,
      pointerX: 20,
      pointerY: 135,
      padding: 20,
    });
    assert.deepEqual(topLeft, { scrollLeft: 0, scrollTop: 0 });

    const bottomRight = computeZoomScrollPosition({
      prevImgW: 460,
      prevImgH: 230,
      nextImgW: 2000,
      nextImgH: 1000,
      viewportW: 500,
      viewportH: 500,
      scrollLeft: 0,
      scrollTop: 0,
      pointerX: 480,
      pointerY: 365,
      padding: 20,
    });
    assert.deepEqual(bottomRight, { scrollLeft: 1540, scrollTop: 540 });
  });
});
