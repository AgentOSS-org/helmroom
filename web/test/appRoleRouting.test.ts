import assert from "node:assert/strict";
import { after, describe, it } from "node:test";
import type { Worker } from "../src/api/types";
import { installFakeDaemon } from "./helpers/fakeDaemon";
import { FakeEvent, installFakeDom } from "./helpers/fakeDom";
import { makeMission } from "./helpers/fixtures";
import { FIVE_ROLES } from "./helpers/hillclimbFixture";

// why: one set of global roles serves many Captains, so a change made anywhere has to reach the room on screen

const missions = [
  makeMission("m-1", { hillclimb_enabled: true }),
  makeMission("m-2", { hillclimb_enabled: true }),
  makeMission("m-3"),
];
const win = installFakeDom();
const daemon = installFakeDaemon(missions, new Map<string, readonly Worker[]>());
daemon.setDefaultRoles(FIVE_ROLES);
const { openConsole } = await import("./helpers/openConsole");
const app = await openConsole(win);

describe("the specialist roles of the whole console", () => {
  after(() => app.close());

  const roles = () =>
    app.room()?.querySelector('[data-action="open-crew-defaults"] .crew-def-trigger-roles')?.textContent ?? "";
  const banner = () => app.room()?.querySelector("[data-hillclimb-empty-banner]")?.textContent ?? "";
  const button = (action: string) => app.room()!.querySelector(`[data-action="${action}"]`)!;
  const press = (action: string) => app.act(async () => button(action).click());
  const defaultReads = () =>
    daemon.calls.filter((c) => c.method === "GET" && c.path === "/v1/settings/role-routing").length;

  it("reads the global roles once for all rooms, however often you go from one to another", async () => {
    await app.settle(() => app.title() !== null, "the first room");
    for (const id of ["m-3", "m-1", "m-3", "m-2", "m-1"]) {
      await app.openCaptain(id);
      await app.wait(60);
    }
    await app.settle(() => banner().includes("Roles: 5 default"), "the global roles in the banner");
    assert.equal(defaultReads(), 1);
  });

  it("reads them again after events were missed, as one of them may have changed the roles", async () => {
    const stream = daemon.stream();
    await app.act(async () => {
      stream.onopen?.();
      stream.onerror?.();
      stream.onopen?.();
    });
    await app.settle(() => defaultReads() === 2, "the global roles to be read again");
  });

  it("shows a global change from elsewhere right away", async () => {
    daemon.setDefaultRoles({ ...FIVE_ROLES, roles: FIVE_ROLES.roles.slice(0, 2) });
    daemon.stream().emit("role_routing.updated", { mission_id: null });
    await app.settle(() => banner().includes("Roles: 2 default"), "the changed global roles");
    assert.match(roles(), /2 roles/);
    await app.openCaptain("m-2");
    await app.settle(() => banner().includes("Roles: 2 default"), "the same roles in another Captain");
  });

  it("gives one Captain its own roles, and takes them back", async () => {
    await press("open-crew-defaults");
    await app.act(async () => app.room()!.querySelector(".rr-chip-rm")!.click());
    await app.act(async () => {
      app.room()!
        .querySelector("form[data-crew-defaults-popover]")!
        .dispatchEvent(new FakeEvent("submit", { bubbles: true, cancelable: true }));
    });
    await app.settle(() => banner().includes("Roles: 2 custom"), "the Captain's own roles");
    assert.deepEqual(
      daemon.calls.filter((c) => c.method === "PUT").map((c) => c.path),
      ["/v1/missions/m-2/role-routing"],
    );
    await press("open-crew-defaults");
    await press("reset-role-routing");
    await app.settle(() => banner().includes("Roles: 2 default"), "the global roles again");
    assert.deepEqual(
      daemon.calls.filter((c) => c.method === "DELETE").map((c) => c.path),
      ["/v1/missions/m-2/role-routing"],
    );
  });
});
