import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";

type TimeFormatModule = typeof import("../src/lib/timeFormat");

let instance = 0;
/** Loads a private copy of the module, so each test starts with no formatters built. */
async function freshModule(): Promise<TimeFormatModule> {
  instance += 1;
  return (await import(`../src/lib/timeFormat.ts?instance=${instance}`)) as TimeFormatModule;
}

const SAMPLES = [1, 59, 1_700_000_000, 1_735_689_599, 1_735_689_600, 1_800_000_000.75, 4_102_444_800];

describe("chat timestamps", () => {
  const OriginalFormat = Intl.DateTimeFormat;

  afterEach(() => {
    Intl.DateTimeFormat = OriginalFormat;
  });

  /** Counts how many formatters are built while it is installed. */
  function countBuilds(): { readonly count: () => number } {
    let built = 0;
    const Counting = function (this: unknown, ...args: ConstructorParameters<typeof Intl.DateTimeFormat>) {
      built += 1;
      return new OriginalFormat(...args);
    } as unknown as typeof Intl.DateTimeFormat;
    Intl.DateTimeFormat = Counting;
    return { count: () => built };
  }

  it("shows the same clock time the browser's own formatting gives", async () => {
    const { formatClockTime } = await freshModule();
    for (const secs of SAMPLES) {
      assert.equal(
        formatClockTime(secs),
        new Date(secs * 1000).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" }),
        String(secs),
      );
    }
  });

  it("shows the same full date and time the browser's own formatting gives", async () => {
    const { formatFullDateTime } = await freshModule();
    for (const secs of SAMPLES) {
      assert.equal(
        formatFullDateTime(secs),
        new Date(secs * 1000).toLocaleString([], {
          year: "numeric",
          month: "short",
          day: "numeric",
          hour: "numeric",
          minute: "2-digit",
          second: "2-digit",
        }),
        String(secs),
      );
    }
  });

  it("is empty for a missing, zero or negative timestamp", async () => {
    const { formatClockTime, formatFullDateTime } = await freshModule();
    for (const secs of [0, -1, -1_700_000_000, Number.NaN]) {
      assert.equal(formatClockTime(secs), "", String(secs));
      assert.equal(formatFullDateTime(secs), "", String(secs));
    }
  });

  it("is empty, and does not throw, for a timestamp no calendar can hold", async () => {
    const { formatClockTime, formatFullDateTime } = await freshModule();
    for (const secs of [Infinity, 1e300, 8.64e12 + 1]) {
      assert.equal(formatClockTime(secs), "", String(secs));
      assert.equal(formatFullDateTime(secs), "", String(secs));
    }
    // the last second a date can hold still formats
    assert.notEqual(formatClockTime(8.64e12), "");
  });

  it("builds one formatter per style, not one per message", async () => {
    const { formatClockTime, formatFullDateTime } = await freshModule();
    const builds = countBuilds();
    const now = 5_000_000;
    for (let i = 0; i < 500; i += 1) {
      formatClockTime(1_700_000_000 + i * 60, now + i);
      formatFullDateTime(1_700_000_000 + i * 60, now + i);
    }
    assert.equal(builds.count(), 2);
  });

  it("rebuilds its formatters after a minute, to pick up a changed time zone or language", async () => {
    const { formatClockTime } = await freshModule();
    const builds = countBuilds();
    const now = 9_000_000;
    formatClockTime(1_700_000_000, now);
    formatClockTime(1_700_000_000, now + 59_999);
    assert.equal(builds.count(), 1);
    formatClockTime(1_700_000_000, now + 60_000);
    assert.equal(builds.count(), 2);
    formatClockTime(1_700_000_000, now + 60_001);
    assert.equal(builds.count(), 2);
  });

  it("rebuilds its formatters when the clock jumps back", async () => {
    const { formatClockTime } = await freshModule();
    const builds = countBuilds();
    formatClockTime(1_700_000_000, 9_000_000);
    formatClockTime(1_700_000_000, 1_000);
    assert.equal(builds.count(), 2);
  });

  it("formats a thousand timestamps quickly", async () => {
    const { formatClockTime, formatFullDateTime } = await freshModule();
    const started = performance.now();
    for (let i = 0; i < 1000; i += 1) {
      formatClockTime(1_700_000_000 + i * 37);
      formatFullDateTime(1_700_000_000 + i * 37);
    }
    assert.ok(performance.now() - started < 1500);
  });
});
