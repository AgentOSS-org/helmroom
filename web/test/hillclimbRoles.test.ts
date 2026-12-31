import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { ComponentProps } from "react";
import type { RoleRouting, RoleRoutingConfig, WorkerDefaults } from "../src/api/types";
import { countCustomRoles, draftOverSavedRoles } from "../src/lib/progress";
import { FakeEvent, installFakeDom } from "./helpers/fakeDom";

// why: a Captain whose roles were set up long ago was told "Configure roles", because the banner never got to see
// them, and a settings panel opened before they had been read showed none and would have saved over them

const win = installFakeDom();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { MissionProgressBanner } = await import("../src/components/MissionProgressBanner");
const { CrewDefaultsPopover } = await import("../src/components/CrewDefaultsPopover");
type PopoverProps = ComponentProps<typeof CrewDefaultsPopover>;

const mounted: (() => Promise<void>)[] = [];
afterEach(async () => {
  for (const unmount of mounted.splice(0)) {
    await unmount();
  }
});

async function mount() {
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);
  mounted.push(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return { host, draw: (el: ReturnType<typeof createElement>) => act(async () => root.render(el)) };
}

function role(name: RoleRouting["role"], model: string): RoleRouting {
  return {
    role: name,
    strategy: "pool",
    entries: [{ id: `${name}-1`, selector: { kind: "exact", provider: "claude", model }, effort: "high" }],
  };
}
const SAVED: RoleRoutingConfig = {
  roles: [role("scout", "claude-scout"), role("researcher", "claude-researcher"), { role: "evaluator", strategy: "pool", entries: [] }],
  approved_free_models: ["Free-A"],
};
const NONE: RoleRoutingConfig = { roles: [], approved_free_models: [] };

describe("roles with models of their own", () => {
  it("are those that name at least one model", () => {
    assert.equal(countCustomRoles(SAVED), 2);
    assert.deepEqual([NONE, null, undefined].map(countCustomRoles), [0, 0, 0]);
  });

  it("are kept when a draft begun before they were known is saved, except those the draft changed", () => {
    const draft: RoleRoutingConfig = {
      roles: [role("scout", "claude-other")],
      approved_free_models: ["free-a", "free-b"],
      allow_any_free_models: false,
    };
    const merged = draftOverSavedRoles(draft, { ...SAVED, allow_any_free_models: true });
    const modelOf = (name: string) => {
      const selector = merged.roles.find((r) => r.role === name)?.entries[0]?.selector;
      return selector?.kind === "exact" ? selector.model : null;
    };
    assert.deepEqual([modelOf("scout"), modelOf("researcher")], ["claude-other", "claude-researcher"]);
    assert.equal(merged.roles.filter((r) => r.role === "scout").length, 1);
    assert.deepEqual(merged.approved_free_models, ["free-a", "free-b"], "the same model is listed once");
    assert.equal(merged.allow_any_free_models, true);
  });
});

describe("the banner of a Hillclimb room with no benchmarks yet", () => {
  const labelFor = async (roleRouting: RoleRoutingConfig | null | undefined) => {
    const { host, draw } = await mount();
    await draw(
      createElement(MissionProgressBanner, {
        progress: null,
        hillclimbEnabled: true,
        captainName: "Release Ops",
        roleRouting,
        sheetOpen: false,
        onToggleSheet: () => {},
        onOpenRoleRouting: () => {},
      }),
    );
    return host.querySelector('[data-action="open-role-routing-from-empty-banner"]')?.textContent;
  };

  it("says how many roles are set, and asks to configure them only when none is", async () => {
    assert.equal(await labelFor(SAVED), "Roles: 2 custom↗");
    assert.equal(await labelFor(NONE), "Configure roles↗");
  });

  it("says neither while the roles have not been read", async () => {
    assert.equal(await labelFor(null), "Roles↗");
  });
});

describe("the crew settings panel", () => {
  const DEFAULTS: WorkerDefaults = {
    workspace_id: "default",
    default_provider: "claude",
    default_model: "claude-opus",
    default_reasoning: "high",
    allow_agent_override: true,
  };

  async function openPanel(roleRouting: RoleRoutingConfig | null) {
    const saves: { readonly config: RoleRoutingConfig; readonly missionId: string }[] = [];
    let failure: string | null = null;
    const { host, draw } = await mount();
    const props = {
      project: null,
      globalDefaults: DEFAULTS,
      effectiveDefaults: DEFAULTS,
      liveModels: [],
      planUsage: [],
      onSaveDefaults: async () => {},
      missionId: "m-1",
      hillclimbEnabled: true,
      captainProvider: "claude",
      crew: [],
      onSaveRoleRouting: async (config, missionId) => {
        if (failure !== null) {
          throw new Error(failure);
        }
        saves.push({ config, missionId });
      },
    } satisfies Partial<PopoverProps>;
    const show = (routing: RoleRoutingConfig | null) =>
      draw(createElement(CrewDefaultsPopover, { ...props, roleRouting: routing }));
    await show(roleRouting);
    const press = async (action: string) => {
      const el = host.querySelector(`[data-action="${action}"]`);
      assert.ok(el, action);
      await act(async () => el.click());
    };
    await press("open-crew-defaults");
    return {
      saves,
      show,
      press,
      host,
      failWith: (message: string) => void (failure = message),
      card: (name: string) => host.querySelector(`[data-role-card="${name}"]`)?.textContent ?? "",
      save: () =>
        act(async () => {
          const form = host.querySelector("form[data-crew-defaults-popover]");
          assert.ok(form);
          form.dispatchEvent(new FakeEvent("submit", { bubbles: true, cancelable: true }));
        }),
    };
  }

  it("shows roles that arrive while it is open", async () => {
    const panel = await openPanel(null);
    assert.ok(!panel.card("scout").includes("claude-scout"));
    await panel.show(SAVED);
    assert.ok(panel.card("scout").includes("claude-scout"));
    assert.ok(panel.card("researcher").includes("claude-researcher"));
    await panel.show({ ...SAVED, roles: [role("scout", "claude-newer")] });
    assert.ok(panel.card("scout").includes("claude-newer"), "changed somewhere else meanwhile");
  });

  it("adds roles that arrive late to a draft already begun, so saving it loses none of them", async () => {
    const panel = await openPanel(null);
    await panel.press("free-policy-any");
    await panel.show(SAVED);
    assert.ok(panel.card("scout").includes("claude-scout"));
    await panel.save();
    assert.equal(panel.saves.length, 1);
    const { config, missionId } = panel.saves[0]!;
    assert.equal(missionId, "m-1");
    assert.equal(config.allow_any_free_models, true);
    assert.equal(countCustomRoles(config), 2);
  });

  it("leaves a draft alone that was made from the saved roles, whatever arrives", async () => {
    const panel = await openPanel(SAVED);
    await panel.press("free-policy-any");
    await panel.show({ ...SAVED, roles: [] });
    assert.ok(panel.card("scout").includes("claude-scout"));
    await panel.save();
    assert.equal(countCustomRoles(panel.saves[0]!.config), 2);
  });

  it("says why saving failed next to the button that was pressed, which stays in view", async () => {
    const panel = await openPanel(SAVED);
    panel.failWith("The daemon is busy.");
    await panel.press("free-policy-any");
    await panel.save();
    const foot = panel.host.querySelector(".crew-def-foot");
    assert.ok(foot?.querySelector('[data-action="save-crew-defaults"]'));
    assert.ok(foot?.textContent?.includes("The daemon is busy."));
  });
});
