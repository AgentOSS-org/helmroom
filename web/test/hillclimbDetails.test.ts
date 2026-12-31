import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { MissionProgress, RoleRoutingConfig } from "../src/api/types";
import {
  computeBenchmarkBounds,
  computeMultiBenchmarkBounds,
  countConfiguredRoles,
  filterBenchmarks,
  formatChartValue,
  formatSignedDelta,
  plainTextPreview,
  resolveBenchmarkGroups,
  resolveLearningContext,
  resolveLearningEntries,
  roleRoutingSourceOf,
  rolesButtonLabel,
  sameRoleRouting,
} from "../src/lib/progress";
import {
  FakeEvent,
  installFakeDom,
  userInput,
  type FakeElement,
  type FakeTextControl,
} from "./helpers/fakeDom";
import { FIVE_ROLES, RICH_BENCHMARKS, richProgress } from "./helpers/hillclimbFixture";
import { longProgress } from "./helpers/longProgressFixture";

const win = installFakeDom();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { MissionProgressBanner, MissionProgressSheet } = await import(
  "../src/components/MissionProgressBanner"
);
const { CrewDefaultsPopover } = await import("../src/components/CrewDefaultsPopover");
const { SettingsPage } = await import("../src/components/SettingsPage");

const mounted: Array<() => Promise<void>> = [];
afterEach(async () => {
  for (const unmount of mounted.splice(0)) {
    await unmount();
  }
});

async function render(element: ReturnType<typeof createElement>) {
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);
  await act(async () => root.render(element));
  mounted.push(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return {
    host,
    text: () => host.textContent ?? "",
    rerender: (next: ReturnType<typeof createElement>) => act(async () => root.render(next)),
  };
}

function find(host: FakeElement, selector: string): FakeElement {
  const el = host.querySelector(selector);
  assert.ok(el, `${selector} is on the page`);
  return el;
}

async function click(host: FakeElement, selector: string) {
  const el = find(host, selector);
  await act(async () => el.click());
}

async function type(host: FakeElement, selector: string, value: string) {
  const box = find(host, selector) as FakeTextControl;
  await act(async () => userInput(box, value, "insertText", value));
}

async function press(key: string) {
  await act(async () => {
    win.dispatchEvent(new FakeEvent("keydown", { key, bubbles: true, cancelable: true }));
  });
}

async function openSheet(progress: MissionProgress, tab?: string, extra: Record<string, unknown> = {}) {
  const closed: number[] = [];
  const view = await render(
    createElement(MissionProgressSheet, { progress, open: true, onClose: () => closed.push(1), ...extra }),
  );
  if (tab) {
    const button = view.host.querySelectorAll('button[role="tab"]').find((b) => b.textContent.includes(tab));
    assert.ok(button, `the ${tab} tab is on the page`);
    await act(async () => button.click());
  }
  return { ...view, closed };
}

const GROUP_SIZES = { recall: 4, realworld: 3, temporal: 2, abstention: 2, speed: 3, scale: 2, sealed: 1, __all__: 17 };

describe("a benchmark group named differently from its benchmarks' category", () => {
  const groups = resolveBenchmarkGroups(richProgress("m-1"), RICH_BENCHMARKS);

  it("finds its benchmarks by id and by name", () => {
    for (const g of groups) {
      const size = GROUP_SIZES[g.id as keyof typeof GROUP_SIZES];
      assert.equal(filterBenchmarks(RICH_BENCHMARKS, g.id, "", groups).length, size, `by id ${g.id}`);
      assert.equal(filterBenchmarks(RICH_BENCHMARKS, g.name, "", groups).length, size, `by name ${g.name}`);
    }
    assert.equal(filterBenchmarks(RICH_BENCHMARKS, "__all__", "", groups).length, 17);
  });

  it("still narrows a group by what is typed, including a rival's name", () => {
    assert.deepEqual(
      filterBenchmarks(RICH_BENCHMARKS, "recall", "needle", groups).map((s) => s.id),
      ["needle"],
    );
    assert.deepEqual(
      filterBenchmarks(RICH_BENCHMARKS, "realworld", "mem0", groups).map((s) => s.id),
      ["code-agent"],
    );
  });
});

describe("the Benchmarks tab", () => {
  for (const mode of ["graph", "table"] as const) {
    it(`shows every group's own benchmarks in the ${mode}, and never says that nothing matches`, async () => {
      const { host, text } = await openSheet(richProgress("m-1"));
      await click(host, `[data-action="bench-view-${mode}"]`);
      const pills = host.querySelectorAll("[data-bench-group]").map((p) => p.getAttribute("data-bench-group")!);
      assert.deepEqual(pills, Object.keys(GROUP_SIZES));
      for (const id of pills) {
        await click(host, `[data-bench-group="${id}"]`);
        assert.doesNotMatch(text(), /“”|No benchmarks match|No benchmark data/, `${mode} of ${id}`);
        for (const suite of RICH_BENCHMARKS.filter((s) => id === "__all__" || s.category === id)) {
          if (suite.split !== "sealed" || id === "sealed" || mode === "table") {
            assert.ok(text().includes(suite.name), `${mode} of ${id} shows ${suite.name}`);
          }
        }
      }
    });
  }

  it("explains a sealed group and shows what is known about it, with no score", async () => {
    const { host } = await openSheet(richProgress("m-1"));
    await click(host, '[data-bench-group="sealed"]');
    const sealed = find(host, "[data-bench-sealed-group]").textContent;
    assert.match(sealed, /Sealed until the final evaluation/);
    assert.match(sealed, /Final exam, 300 unseen questions/);
    assert.match(sealed, /Audited by Orrin/);
    assert.match(sealed, /Not run yet/);
    assert.equal(host.querySelector(".progress-chart-svg"), null);
  });

  it("says that nothing was reported when there are groups but no benchmarks", async () => {
    const { host } = await openSheet(richProgress("m-1", { benchmarks: [] }));
    assert.equal(
      find(host, '[data-bench-empty="no-data"]').textContent,
      "No benchmark data reported yet. Once this Captain runs evaluations and publishes results, charts and comparisons will appear here.",
    );
  });

  it("names the words that match nothing, and one click clears them", async () => {
    const { host, text } = await openSheet(richProgress("m-1"));
    await type(host, ".bench-search-input", "zebra");
    assert.match(find(host, '[data-bench-empty="no-match"]').textContent, /No benchmarks match “zebra”\./);
    await click(host, '[data-action="clear-bench-filter"]');
    assert.equal(host.querySelector("[data-bench-empty]"), null);
    assert.ok(text().includes("Needle in a year of notes"));
  });

  it("never draws two units on one scale", async () => {
    const { host } = await openSheet(richProgress("m-1"));
    await click(host, '[data-bench-group="speed"]');
    const ticked = () =>
      host
        .querySelectorAll(".bench-series-row")
        .filter((row) => (row.querySelector("input") as unknown as HTMLInputElement).checked)
        .map((row) => row.querySelector(".bench-series-name-btn")!.textContent);
    assert.deepEqual(ticked(), ["Time to first result"]);
    const tokens = host
      .querySelectorAll(".bench-series-row")
      .find((row) => row.textContent.includes("Tokens added"))!
      .querySelector("input")!;
    await act(async () => tokens.click());
    assert.deepEqual(ticked(), ["Tokens added to every prompt"]);
  });

  it("names the skill group, not its id, when the table is grouped by origin", async () => {
    const { host, text } = await openSheet(richProgress("m-1"));
    await click(host, '[data-action="bench-view-table"]');
    await click(host, '[data-bench-group="__all__"]');
    await click(host, '[data-action="group-by-origin"]');
    assert.ok(text().includes("Real-World Agent Suites"));
    assert.equal(text().includes("realworld"), false);
  });
});

describe("chart numbers", () => {
  it("puts ticks on round numbers and keeps a percentage at or below 100", () => {
    assert.deepEqual(computeMultiBenchmarkBounds(RICH_BENCHMARKS.slice(0, 4)).ticks, [50, 60, 70, 80, 90, 100]);
    const latency = RICH_BENCHMARKS.find((s) => s.id === "latency")!;
    assert.deepEqual(computeBenchmarkBounds(latency).ticks, [0, 100, 200, 300, 400, 500]);
  });

  it("keeps scores between 0 and 1 apart instead of flattening them", () => {
    const f1 = { id: "f1", name: "F1", our_points: [{ label: "a", value: 0.81 }, { label: "b", value: 0.87 }] };
    const bounds = computeBenchmarkBounds(f1);
    assert.ok(bounds.min >= 0.7 && bounds.max <= 1, JSON.stringify(bounds));
    assert.equal(formatChartValue(0.853), "0.853");
  });

  it("keeps the limits a Captain set, and room for values below zero", () => {
    const fixed = { id: "x", name: "X", y_min: 12, y_max: 88, our_points: [{ label: "a", value: 50 }] };
    const bounds = computeBenchmarkBounds(fixed);
    assert.deepEqual([bounds.min, bounds.max], [12, 88]);
    assert.ok(bounds.ticks.every((t) => t >= 12 && t <= 88));
    const negative = { id: "n", name: "N", our_points: [{ label: "a", value: -20 }, { label: "b", value: 10 }] };
    assert.ok(computeBenchmarkBounds(negative).min <= -20);
  });

  it("writes values and units the way people do", () => {
    assert.equal(formatChartValue(91.6, "%"), "91.6%");
    assert.equal(formatChartValue(1850, "tokens"), "1,850 tokens");
    assert.equal(formatChartValue(96, "ms"), "96 ms");
    assert.equal(formatChartValue(3.2, "x"), "3.2x");
    assert.equal(formatChartValue(18.4, "$"), "$18.4");
    assert.equal(formatSignedDelta(-316, "ms"), "−316 ms");
    assert.equal(formatSignedDelta(7.6, "pp"), "+7.6pp");
  });
});

describe("what a learning rests on", () => {
  const progress = richProgress("m-1");
  const sources = {
    ideas: progress.ideas ?? [],
    findings: progress.research?.findings ?? [],
    suites: RICH_BENCHMARKS,
  };
  const entries = resolveLearningEntries(progress.learnings ?? [], sources.findings);
  const contextOf = (id: string) => {
    const entry = entries.find((e) => e.id === id)!;
    return { entry, ...resolveLearningContext(entry, entries, sources) };
  };

  it("gives every verdict a plain name", () => {
    assert.deepEqual(
      entries.map((e) => e.badge),
      [
        "Confirmed insight",
        "Disproven myth",
        "Confirmed insight",
        "Testing",
        "Confirmed insight",
        "Disproven myth",
        "Retired",
        "Paper",
        "Paper",
        "Our own test",
        "Open-source project",
      ],
    );
  });

  it("fills in a learning that is only a headline from its idea, research and benchmarks", () => {
    const dates = contextOf("learn-l-dates");
    assert.equal(dates.entry.body, null);
    assert.equal(dates.idea?.id, "idea-dated-facts");
    assert.deepEqual(dates.findings.map((f) => f.id), ["f-validity"]);
    assert.deepEqual(dates.benchmarks.map((b) => b.id), ["updates", "ordering"]);
    assert.equal(dates.headlineOnly, false);
  });

  it("borrows the report of the research it rests on, and says whose it is", () => {
    assert.deepEqual(contextOf("learn-l-skip").report, { path: "reports/skip-gate-study.md", from: null });
    assert.deepEqual(contextOf("learn-l-merge").report, {
      path: "reports/near-duplicates.md",
      from: "Near-duplicates fill a third of every result list at large scale",
    });
  });

  it("knows when there is nothing beyond the headline", () => {
    assert.equal(contextOf("learn-l-embeddings").headlineOnly, true);
  });

  it("previews the opening words, without Markdown signs and without running into the next section", () => {
    assert.equal(
      plainTextPreview("## Why\n\nWe read **214** [answers](x).\n\n### What changed\n\n- one"),
      "We read 214 answers.",
    );
  });
});

describe("the Brief tab", () => {
  const titlesOf = (progress: MissionProgress) => [
    ...(progress.learnings ?? []).map((l) => l.title),
    ...(progress.research?.findings ?? []).map((f) => f.title),
  ];

  it("shows every title in full, and filters by kind", async () => {
    const progress = richProgress("m-1");
    const { host, text } = await openSheet(progress, "Brief");
    const shown = () => host.querySelectorAll(".learn-row .learn-title").map((t) => t.textContent);
    assert.deepEqual(shown(), titlesOf(progress));
    assert.match(text(), /Current Implementation/);
    assert.match(text(), /Learnings & Discoveries/);
    assert.match(text(), /Known gaps/);
    for (const [key, count] of [["aha", 3], ["myth", 2], ["finding", 4], ["all", 11]] as const) {
      await click(host, `[data-learning-filter="${key}"]`);
      assert.equal(shown().length, count, key);
    }
  });

  it("opens a learning to read: the write-up, the idea, the research, the benchmarks and the report", async () => {
    const opened: string[] = [];
    const { host, closed } = await openSheet(richProgress("m-1"), "Brief", {
      onOpenWorkspaceFile: (path: string) => opened.push(path),
    });
    await click(host, '[data-learning-id="learn-l-skip"]');
    const reader = find(host, "[data-learning-reader]").textContent;
    for (const part of [
      "Most wrong answers came from looking something up when nothing needed to be looked up, not from finding the wrong memory",
      "Confirmed insight",
      "+17.5 correct refusals",
      "Vesper",
      "Reviewer",
      "The check was trained on English questions only.",
      "Train a 4 MB classifier",
      "Drop it if recall falls by more than half a point",
      "+17.5 correct refusals, 62 ms faster",
      "Irrelevant context lowers accuracy more than missing context does",
      "With one irrelevant passage in the prompt",
      "Says “I don't know” when it should",
      "86.5%",
      "96 ms",
    ]) {
      assert.ok(reader.includes(part), `the reader shows: ${part}`);
    }
    await click(host, '[data-action="open-learning-report"]');
    assert.deepEqual(opened, ["reports/skip-gate-study.md"]);
    assert.equal(closed.length, 1);
  });

  it("moves between learnings, and Escape leads back to the list before it closes the sheet", async () => {
    const { host, closed } = await openSheet(richProgress("m-1"), "Brief");
    await click(host, '[data-learning-id="learn-l-skip"]');
    await click(host, '[data-action="learning-next"]');
    assert.match(find(host, "[data-learning-title]").textContent, /^Summaries do not make memory better/);
    await click(host, '[data-action="learning-prev"]');
    assert.match(find(host, "[data-learning-title]").textContent, /^Most wrong answers/);
    await press("Escape");
    assert.equal(host.querySelector("[data-learning-reader]"), null);
    assert.equal(closed.length, 0);
    await press("Escape");
    assert.equal(closed.length, 1);
  });

  it("jumps to the idea and to the benchmark behind a learning", async () => {
    const { host } = await openSheet(richProgress("m-1"), "Brief");
    await click(host, '[data-learning-id="learn-l-dates"]');
    await click(host, '[data-linked-benchmark="updates"]');
    assert.ok(host.querySelector('[data-bench-row="updates"].is-expanded'));
    const brief = host.querySelectorAll('button[role="tab"]').find((b) => b.textContent.includes("Brief"))!;
    await act(async () => brief.click());
    await click(host, '[data-action="open-linked-idea"]');
    assert.ok(host.querySelector('[data-idea-row="idea-dated-facts"].is-expanded'));
  });

  it("is honest about a learning with nothing behind it", async () => {
    const { host } = await openSheet(richProgress("m-1"), "Brief");
    await click(host, '[data-learning-id="learn-l-embeddings"]');
    assert.match(find(host, "[data-learning-note]").textContent, /only.*headline/i);
    for (const part of ["[data-linked-idea]", "[data-linked-findings]", "[data-linked-benchmarks]"]) {
      assert.equal(host.querySelector(part), null);
    }
  });
});

describe("what the roles buttons say", () => {
  it("counts the roles and says whose they are", () => {
    assert.equal(rolesButtonLabel(FIVE_ROLES, "captain"), "Roles: 5 custom");
    assert.equal(rolesButtonLabel(FIVE_ROLES, "global"), "Roles: 5 default");
    assert.equal(rolesButtonLabel({ roles: [], approved_free_models: [] }, "global"), "Configure roles");
    assert.equal(rolesButtonLabel(null, null), "Roles");
  });

  it("treats the answer of an older daemon as the Captain's own roles", () => {
    const answer = { mission_id: "m", config: FIVE_ROLES, updated_by: "human", updated_at: 1_800_000_000 };
    assert.equal(roleRoutingSourceOf(answer), "captain");
    assert.equal(roleRoutingSourceOf({ ...answer, updated_at: null }), "captain");
    assert.equal(roleRoutingSourceOf({ ...answer, source: "global" }), "global");
    const none = { ...answer, config: { roles: [], approved_free_models: [] }, updated_at: null };
    assert.equal(roleRoutingSourceOf(none), "global");
  });

  for (const [source, label] of [["captain", "Roles: 5 custom"], ["global", "Roles: 5 default"]] as const) {
    it(`reads "${label}" on the empty banner and on the sheet`, async () => {
      const banner = await render(
        createElement(MissionProgressBanner, {
          progress: null,
          hillclimbEnabled: true,
          captainName: "Northstar",
          roleRouting: FIVE_ROLES,
          roleRoutingSource: source,
          sheetOpen: false,
          onToggleSheet: () => {},
          onOpenRoleRouting: () => {},
        }),
      );
      assert.ok(banner.text().includes(label));
      assert.equal(banner.text().includes("Configure roles"), false);
      const sheet = await openSheet(richProgress("m-1"), undefined, {
        roleRouting: FIVE_ROLES,
        roleRoutingSource: source,
        onOpenRoleRouting: () => {},
      });
      assert.ok(find(sheet.host, '[data-action="open-role-routing-from-sheet"]').textContent.includes(label));
    });
  }
});

const DEFAULTS = {
  workspace_id: "default",
  default_provider: "claude",
  default_model: "claude-opus-4-6",
  default_reasoning: "high",
  allow_agent_override: true,
} as const;
const THREE_ROLES: RoleRoutingConfig = { ...FIVE_ROLES, roles: FIVE_ROLES.roles.slice(0, 3) };

describe("the Crew menu of a Hillclimb Captain", () => {
  type Over = Partial<Parameters<typeof CrewDefaultsPopover>[0]>;

  function setup() {
    const calls = {
      captain: [] as RoleRoutingConfig[],
      savedFor: [] as string[],
      global: [] as RoleRoutingConfig[],
      crew: 0,
      resetFor: [] as string[],
    };
    const element = (over: Over = {}) =>
      createElement(CrewDefaultsPopover, {
        project: null,
        globalDefaults: DEFAULTS,
        effectiveDefaults: DEFAULTS,
        liveModels: [],
        planUsage: [],
        onSaveDefaults: async () => {
          calls.crew += 1;
        },
        missionId: "m-1",
        captainName: "Northstar",
        hillclimbEnabled: true,
        captainProvider: "claude",
        roleRouting: FIVE_ROLES,
        roleRoutingSource: "global",
        defaultRoleRouting: FIVE_ROLES,
        onSaveRoleRouting: async (config: RoleRoutingConfig, missionId: string) => {
          calls.captain.push(config);
          calls.savedFor.push(missionId);
        },
        onSaveDefaultRoleRouting: async (config: RoleRoutingConfig) => {
          calls.global.push(config);
        },
        onResetRoleRouting: async (missionId: string) => {
          calls.resetFor.push(missionId);
        },
        ...over,
      });
    return { calls, element };
  }
  const scope = (host: FakeElement) => find(host, "[data-role-routing-scope]").textContent;
  const submit = (host: FakeElement) =>
    act(async () => {
      find(host, "form[data-crew-defaults-popover]").dispatchEvent(
        new FakeEvent("submit", { bubbles: true, cancelable: true }),
      );
    });

  it("says that a Captain follows the global roles, and how to change that", async () => {
    const { element } = setup();
    const { host, text } = await render(element());
    await click(host, '[data-action="open-crew-defaults"]');
    assert.equal(scope(host), "Inheriting global");
    assert.ok(
      text().includes(
        "Inheriting your global Hillclimb defaults. Edit any role to customize just this Captain, or update global defaults in Settings.",
      ),
    );
    assert.equal(host.querySelector('[data-action="reset-role-routing"]'), null);
  });

  it("saves an edit to this Captain only, and leaves the crew defaults alone", async () => {
    const { calls, element } = setup();
    const { host } = await render(element());
    await click(host, '[data-action="open-crew-defaults"]');
    await click(host, ".rr-chip-rm");
    assert.equal(find(host, '[data-action="save-crew-defaults"]').textContent, "Save roles for Northstar");
    await submit(host);
    assert.equal(calls.captain.length, 1);
    assert.equal(calls.captain[0]!.roles.find((r) => r.role === "scout")?.entries.length, 1);
    assert.deepEqual([calls.global.length, calls.crew], [0, 0]);
  });

  it("makes a Captain's roles the global default, or drops them for the global ones", async () => {
    const { calls, element } = setup();
    const { host } = await render(element({ roleRouting: THREE_ROLES, roleRoutingSource: "captain" }));
    await click(host, '[data-action="open-crew-defaults"]');
    assert.equal(scope(host), "Custom for Northstar");
    await click(host, '[data-action="save-roles-as-global"]');
    assert.equal(calls.global.length, 1);
    assert.ok(sameRoleRouting(calls.global[0]!, THREE_ROLES));
    await click(host, '[data-action="reset-role-routing"]');
    assert.deepEqual(calls.resetFor, ["m-1"]);
    assert.deepEqual([calls.captain.length, calls.crew], [0, 0]);
  });

  it("fills in roles that arrive after it was opened, but never over an edit under way", async () => {
    const { element } = setup();
    const { host, rerender } = await render(element({ roleRouting: null, roleRoutingSource: null }));
    await click(host, '[data-action="open-crew-defaults"]');
    assert.ok(host.querySelector("[data-role-routing-loading]"));
    assert.equal(host.querySelectorAll(".rr-chip").length, 0);

    await rerender(element());
    assert.equal(host.querySelector("[data-role-routing-loading]"), null);
    assert.equal(host.querySelectorAll(".rr-chip").length, 8);

    await click(host, ".rr-chip-rm");
    await rerender(element({ roleRouting: THREE_ROLES }));
    assert.equal(host.querySelectorAll(".rr-chip").length, 7);
  });

  it("does not carry an unsaved edit over to the next Captain", async () => {
    const { calls, element } = setup();
    const { host, rerender } = await render(element());
    await click(host, '[data-action="open-crew-defaults"]');
    await click(host, ".rr-chip-rm");
    await rerender(element({ missionId: "m-2", captainName: "Lodestar", roleRouting: THREE_ROLES }));
    assert.equal(host.querySelector("[data-crew-defaults-popover]"), null);
    await click(host, '[data-action="open-crew-defaults"]');
    assert.equal(host.querySelectorAll(".rr-chip").length, 6);
    assert.equal(calls.captain.length, 0);
  });

  it("saves roles to the Captain they were made for when another room opens during the save", async () => {
    const { calls, element } = setup();
    let finishCrewSave = () => {};
    const onSaveDefaults = () => new Promise<void>((done) => (finishCrewSave = done));
    const { host, rerender } = await render(element({ onSaveDefaults }));
    await click(host, '[data-action="open-crew-defaults"]');
    await click(host, ".rr-chip-rm");
    await click(host, '[data-crew-def-effort="low"]');
    await submit(host);
    assert.deepEqual(calls.savedFor, []);
    await rerender(element({ onSaveDefaults, missionId: "m-2", captainName: "Lodestar" }));
    await act(async () => finishCrewSave());
    assert.deepEqual(calls.savedFor, ["m-1"]);
  });

  it("keeps the save buttons out of the part that scrolls", async () => {
    const { element } = setup();
    const { host } = await render(element());
    await click(host, '[data-action="open-crew-defaults"]');
    const foot = find(host, "[data-crew-def-foot]");
    assert.equal(foot.closest(".crew-def-scroll"), null);
    assert.ok(foot.querySelector('[data-action="save-crew-defaults"]'));
    assert.ok(find(host, "[data-role-routing-editor]").closest(".crew-def-scroll"));
  });
});

describe("the default Hillclimb roles in Settings", () => {
  const page = (over: Record<string, unknown>) =>
    createElement(SettingsPage, {
      section: "defaults",
      theme: "dark",
      daemonConfig: { kind: "local", url: "" },
      providerMode: "live",
      providerStatuses: [],
      missions: [],
      sandboxProfiles: [],
      sandboxKinds: [],
      sandboxInstances: [],
      workersByMission: new Map(),
      sandboxLoadError: null,
      sandboxesLoaded: true,
      onChangeSection: () => {},
      onClose: () => {},
      projects: [],
      liveModels: [],
      planUsage: [],
      workerDefaults: DEFAULTS,
      ...over,
    } as unknown as Parameters<typeof SettingsPage>[0]);

  it("saves an edited set for every Captain without its own", async () => {
    const saved: RoleRoutingConfig[] = [];
    const { host } = await render(
      page({
        defaultRoleRouting: FIVE_ROLES,
        onSaveDefaultRoleRouting: async (config: RoleRoutingConfig) => {
          saved.push(config);
        },
      }),
    );
    const card = find(host, "[data-default-hillclimb-roles]");
    assert.match(card.textContent, /Default Hillclimb specialist roles/);
    assert.equal(card.querySelectorAll(".rr-chip").length, 8);
    const save = find(card, '[data-action="save-default-roles"]') as unknown as HTMLButtonElement;
    assert.equal(save.disabled, true);
    await click(card, ".rr-chip-rm");
    assert.equal(save.disabled, false);
    await act(async () => {
      find(card, "form").dispatchEvent(new FakeEvent("submit", { bubbles: true, cancelable: true }));
    });
    assert.equal(saved.length, 1);
    assert.equal(countConfiguredRoles(saved[0]), 5);
    assert.match(card.textContent, /now start with these 5 roles/);
  });

  it("says so when the roles could not be read, instead of offering an empty set to save", async () => {
    const { host } = await render(
      page({ defaultRoleRouting: null, onSaveDefaultRoleRouting: async () => {} }),
    );
    const card = find(host, "[data-default-hillclimb-roles]");
    assert.match(card.textContent, /have not loaded yet/);
    assert.equal(card.querySelector('[data-action="save-default-roles"]'), null);
  });
});

describe("The banner with figures as long as a real Captain writes them", () => {
  it("keeps every word of a figure in its tooltip, and the parts apart", async () => {
    const progress = longProgress();
    const { host } = await render(
      createElement(MissionProgressBanner, { progress, sheetOpen: false, onToggleSheet: () => {} }),
    );
    const slots = host.querySelectorAll(".progress-slots .progress-slot");
    assert.equal(slots.length, 4);
    progress.slots.forEach((slot, i) => {
      assert.equal(slots[i]!.getAttribute("title"), `${slot.label}\n${slot.value}\n${slot.delta}`);
      assert.equal(slots[i]!.querySelector(".progress-slot-label")?.textContent, slot.label);
      assert.equal(slots[i]!.querySelector(".progress-slot-value")?.textContent, slot.value);
      assert.equal(slots[i]!.querySelector(".progress-slot-delta")?.textContent, slot.delta);
    });
  });
});
