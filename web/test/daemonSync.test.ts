import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  decideUiVersionSync,
  formatVersionTag,
  isTauriEmbeddedLocation,
  normalizeVersionTag,
  probeUiRootReady,
  resolveLiveDaemonConsoleUrl,
  waitForVerifiedDaemonVerdict,
} from "../src/utils/daemonSync";

describe("version normalization and Tauri embedded origin detection", () => {
  it("normalizes and formats version tags consistently", () => {
    assert.equal(normalizeVersionTag("v1.0.8"), "1.0.8");
    assert.equal(normalizeVersionTag("  V1.0.8 "), "1.0.8");
    assert.equal(normalizeVersionTag("1.0.8"), "1.0.8");
    assert.equal(normalizeVersionTag("   "), "");
    assert.equal(formatVersionTag("1.0.8"), "v1.0.8");
    assert.equal(formatVersionTag("v1.0.8"), "v1.0.8");
    assert.equal(formatVersionTag(""), "");
  });

  it("detects embedded Tauri shell origins and computes live local console URL", () => {
    assert.equal(isTauriEmbeddedLocation({ protocol: "tauri:", hostname: "localhost" }), true);
    assert.equal(
      isTauriEmbeddedLocation({ protocol: "http:", hostname: "tauri.localhost" }),
      true,
    );
    assert.equal(
      isTauriEmbeddedLocation({ protocol: "https:", hostname: "tauri.localhost" }),
      true,
    );
    assert.equal(isTauriEmbeddedLocation({ protocol: "http:", hostname: "127.0.0.1" }), false);

    assert.equal(
      resolveLiveDaemonConsoleUrl(
        { kind: "local", url: "", bearerToken: "" },
        { protocol: "tauri:", hostname: "localhost" },
      ),
      "http://127.0.0.1:7710/",
    );
    assert.equal(
      resolveLiveDaemonConsoleUrl(
        { kind: "local", url: "http://127.0.0.1:7799/ignored?x=1#y", bearerToken: "" },
        { protocol: "http:", hostname: "tauri.localhost" },
      ),
      "http://127.0.0.1:7799/",
    );
    assert.equal(
      resolveLiveDaemonConsoleUrl(
        { kind: "local", url: "http://localhost:7710", bearerToken: "" },
        { protocol: "tauri:", hostname: "localhost" },
      ),
      "http://localhost:7710/",
    );
    assert.equal(
      resolveLiveDaemonConsoleUrl(
        { kind: "local", url: "javascript:alert(1)", bearerToken: "" },
        { protocol: "tauri:", hostname: "localhost" },
      ),
      null,
    );
    assert.equal(
      resolveLiveDaemonConsoleUrl(
        { kind: "local", url: "http://evil.example:7710/", bearerToken: "" },
        { protocol: "tauri:", hostname: "localhost" },
      ),
      null,
    );
    assert.equal(
      resolveLiveDaemonConsoleUrl(
        { kind: "remote", url: "https://helmroom.example.com", bearerToken: "tok" },
        { protocol: "tauri:", hostname: "localhost" },
      ),
      null,
    );
    assert.equal(
      resolveLiveDaemonConsoleUrl(
        { kind: "local", url: "", bearerToken: "" },
        { protocol: "http:", hostname: "127.0.0.1" },
      ),
      null,
    );
  });
});

describe("decideUiVersionSync", () => {
  it("always navigates away from embedded tauri://localhost when local daemon is live", () => {
    assert.deepEqual(
      decideUiVersionSync({
        uiVersion: "1.0.8",
        daemonVersion: "1.0.8",
        isProd: true,
        isEmbeddedTauriLocal: true,
        liveConsoleUrl: "http://127.0.0.1:7710/",
        lastReloadedForVersion: "1.0.8",
      }),
      {
        action: "navigate",
        targetUrl: "http://127.0.0.1:7710/",
        targetVersion: "1.0.8",
      },
    );
  });

  it("reloads once in production when live daemon version differs from loaded UI bundle", () => {
    assert.deepEqual(
      decideUiVersionSync({
        uiVersion: "1.0.7",
        daemonVersion: "1.0.8",
        isProd: true,
        isEmbeddedTauriLocal: false,
        liveConsoleUrl: null,
        lastReloadedForVersion: null,
      }),
      {
        action: "reload",
        targetVersion: "1.0.8",
      },
    );

    // Loop guard prevents reloading twice for the same target version.
    assert.deepEqual(
      decideUiVersionSync({
        uiVersion: "1.0.7",
        daemonVersion: "1.0.8",
        isProd: true,
        isEmbeddedTauriLocal: false,
        liveConsoleUrl: null,
        lastReloadedForVersion: "1.0.8",
      }),
      { action: "none" },
    );

    // Never interrupts dev servers or matching versions.
    assert.deepEqual(
      decideUiVersionSync({
        uiVersion: "1.0.7",
        daemonVersion: "1.0.8",
        isProd: false,
        isEmbeddedTauriLocal: false,
        liveConsoleUrl: null,
        lastReloadedForVersion: null,
      }),
      { action: "none" },
    );
    assert.deepEqual(
      decideUiVersionSync({
        uiVersion: "1.0.8",
        daemonVersion: "v1.0.8",
        isProd: true,
        isEmbeddedTauriLocal: false,
        liveConsoleUrl: null,
        lastReloadedForVersion: null,
      }),
      { action: "none" },
    );
  });
});

describe("probeUiRootReady", () => {
  it("requires HTTP 200 with the root mount element", async () => {
    const okFetch = (async () =>
      new Response('<!doctype html><html><body><div id="root"></div></body></html>', {
        status: 200,
      })) as typeof fetch;
    const emptyFetch = (async () => new Response("starting...", { status: 200 })) as typeof fetch;
    const errFetch = (async () => new Response("err", { status: 503 })) as typeof fetch;

    assert.equal(await probeUiRootReady("http://127.0.0.1:7710/", okFetch), true);
    assert.equal(await probeUiRootReady("http://127.0.0.1:7710/", emptyFetch), false);
    assert.equal(await probeUiRootReady("http://127.0.0.1:7710/", errFetch), false);
  });
});

describe("waitForVerifiedDaemonVerdict", () => {
  it("waits past old version, offline gap, and unready HTML until new version AND UI root verify", async () => {
    let clock = 0;
    let healthCalls = 0;
    let uiCalls = 0;
    const progressTicks: number[] = [];

    const healthSeq: Array<() => { ok: boolean; version: string }> = [
      () => ({ ok: true, version: "1.0.7" }),
      () => {
        throw new Error("connection refused");
      },
      () => {
        throw new Error("connection refused");
      },
      () => ({ ok: true, version: "1.0.8" }),
      () => ({ ok: true, version: "1.0.8" }),
    ];

    const res = await waitForVerifiedDaemonVerdict({
      expectedVersion: "v1.0.8",
      timeoutMs: 90_000,
      pollIntervalMs: 400,
      initialDelayMs: 500,
      now: () => clock,
      sleep: async (ms) => {
        clock += ms;
      },
      probeHealthz: async () => {
        const fn = healthSeq[Math.min(healthCalls, healthSeq.length - 1)]!;
        healthCalls += 1;
        const r = fn();
        return { ok: r.ok, version: r.version, protocol_version: 1, mode: "live" };
      },
      probeUiRoot: async () => {
        uiCalls += 1;
        // First UI root check fails (transient), second succeeds.
        return uiCalls >= 2;
      },
      onProgress: (p) => {
        progressTicks.push(p.elapsedMs);
      },
    });

    assert.deepEqual(res, { ok: true, version: "v1.0.8" });
    assert.equal(healthCalls, 5);
    assert.equal(uiCalls, 2);
    assert.ok(progressTicks.length >= 4);
  });

  it("supports long startup migrations past 25s inside the 90s budget", async () => {
    let clock = 0;
    const res = await waitForVerifiedDaemonVerdict({
      expectedVersion: "1.0.9",
      timeoutMs: 90_000,
      pollIntervalMs: 1_000,
      initialDelayMs: 0,
      now: () => clock,
      sleep: async (ms) => {
        clock += ms;
      },
      probeHealthz: async () => {
        if (clock < 40_000) {
          throw new Error("migrating");
        }
        return { ok: true, version: "1.0.9", protocol_version: 1, mode: "live" };
      },
      probeUiRoot: async () => true,
    });
    assert.deepEqual(res, { ok: true, version: "v1.0.9" });
    assert.equal(clock, 40_000);
  });

  it("times out cleanly and reports last seen version if expected version never arrives", async () => {
    let clock = 0;
    const res = await waitForVerifiedDaemonVerdict({
      expectedVersion: "1.0.9",
      timeoutMs: 2_000,
      pollIntervalMs: 500,
      initialDelayMs: 0,
      now: () => clock,
      sleep: async (ms) => {
        clock += ms;
      },
      probeHealthz: async () => ({
        ok: true,
        version: "1.0.8",
        protocol_version: 1,
        mode: "live",
      }),
      probeUiRoot: async () => true,
    });
    assert.deepEqual(res, { ok: false, reason: "timeout", lastVersion: "v1.0.8" });
  });
});
