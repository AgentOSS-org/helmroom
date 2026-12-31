import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { ComponentProps } from "react";
import type {
  ApproveSkillProposalResponse,
  ListSkillProposalsResponse,
  SkillFileContent,
  SkillProposalSummary,
  SkillSummary,
} from "../src/api/types";
import { FakeElement, installFakeDom } from "./helpers/fakeDom";

// why: React looks at the document once, as it loads, so the test document has to be in place first
const win = installFakeDom();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { CaptainApiError, CaptainClient } = await import("../src/api/client");
const { SkillsPanel } = await import("../src/components/SkillsPanel");
const {
  COMPETING_PROPOSALS_NOTE,
  STALE_BADGE_LABEL,
  competingPendingCount,
  competingProposalsLabel,
  countProposalsWithStatus,
  describeApproveConflict,
  describeProposalOutcome,
  filterProposals,
  isProposalConflictError,
  isProposalStale,
  proposalReviewAction,
  proposalStaleReason,
} = await import("../src/lib/skillProposals");

type PanelProps = ComponentProps<typeof SkillsPanel>;
type PanelClient = PanelProps["client"];

const STALE_REASON = "Skill was updated by sp-newer after this proposal was created.";
const CONFLICT_MESSAGE =
  "Skill proposal 'sp-fresh' is outdated and was not applied to 'website-hook'. Skill was edited after this proposal was created.";

function makeProposal(id: string, over: Partial<SkillProposalSummary> = {}): SkillProposalSummary {
  return {
    id,
    workspace_id: "default",
    kind: "update_skill",
    target_skill_id: "skl-hook",
    slug: "website-hook",
    name: "Website Hook",
    description: "Site architecture",
    default_global: true,
    files: [{ path: "SKILL.md", content: "# Website Hook\nolder edit\n", executable: false, delete: false }],
    rationale: `Rationale for ${id}`,
    proposed_by: "worker:w-1",
    mission_id: null,
    worker_id: null,
    status: "pending",
    reviewed_by: null,
    review_note: "",
    created_at: 1_800_000_000,
    updated_at: 1_800_000_000,
    base_fingerprint: "a".repeat(64),
    base_updated_at: 1_799_999_000,
    superseded_by_proposal_id: null,
    outdated_by_proposal_id: null,
    is_stale: false,
    stale_reason: null,
    competing_pending_count: 0,
    ...over,
  };
}

const SKILL: SkillSummary = {
  id: "skl-hook",
  workspace_id: "default",
  slug: "website-hook",
  name: "Website Hook",
  description: "Site architecture",
  default_global: true,
  source_path: "",
  disk_path: "/data/skills/website-hook",
  file_count: 2,
  total_bytes: 64,
  created_by: "dub",
  created_at: 1_799_000_000,
  updated_at: 1_800_000_050,
  attachments: [],
  pull_count: 0,
  last_pulled_at: null,
  pulls: [],
};

describe("what a proposal tells its reviewer", () => {
  it("treats only a pending proposal as outdated", () => {
    const stale = makeProposal("sp-old", { is_stale: true, stale_reason: STALE_REASON });
    assert.equal(isProposalStale(stale), true);
    assert.equal(proposalStaleReason(stale), STALE_REASON);
    assert.equal(proposalReviewAction(stale), "overwrite");

    const fresh = makeProposal("sp-fresh");
    assert.equal(isProposalStale(fresh), false);
    assert.equal(proposalStaleReason(fresh), null);
    assert.equal(proposalReviewAction(fresh), "approve");

    // why: a reviewed proposal keeps whatever the daemon last reported, and must not offer an overwrite
    const approved = makeProposal("sp-done", { status: "approved", is_stale: true });
    assert.equal(isProposalStale(approved), false);
    assert.equal(proposalReviewAction(approved), "none");

    const unexplained = makeProposal("sp-quiet", { is_stale: true, stale_reason: "  " });
    assert.equal(proposalStaleReason(unexplained), "The skill changed after this proposal was created.");
  });

  it("reads a proposal from a daemon that predates the conflict guard", () => {
    const legacy: SkillProposalSummary = {
      id: "sp-legacy",
      workspace_id: "default",
      kind: "update_skill",
      target_skill_id: "skl-hook",
      slug: "website-hook",
      name: "Website Hook",
      description: "",
      default_global: false,
      files: [],
      rationale: "",
      proposed_by: "worker:w-1",
      mission_id: null,
      worker_id: null,
      status: "pending",
      reviewed_by: null,
      review_note: "",
      created_at: 1_800_000_000,
      updated_at: 1_800_000_000,
    };
    assert.equal(isProposalStale(legacy), false);
    assert.equal(competingPendingCount(legacy), 0);
    assert.equal(competingProposalsLabel(legacy), null);
    assert.equal(proposalReviewAction(legacy), "approve");
  });

  it("counts and names competing proposals", () => {
    assert.equal(
      competingProposalsLabel(makeProposal("sp-a", { competing_pending_count: 1 })),
      "1 competing proposal for website-hook",
    );
    assert.equal(
      competingProposalsLabel(makeProposal("sp-b", { competing_pending_count: 3, slug: "rust-qa" })),
      "3 competing proposals for rust-qa",
    );
    assert.equal(competingProposalsLabel(makeProposal("sp-c")), null);
    assert.equal(
      competingPendingCount(makeProposal("sp-d", { status: "rejected", competing_pending_count: 2 })),
      0,
      "a reviewed proposal competes with nothing",
    );
    assert.equal(competingPendingCount(makeProposal("sp-e", { competing_pending_count: -4 })), 0);
  });

  it("keeps superseded proposals out of the pending queue and in the history", () => {
    const proposals = [
      makeProposal("sp-new"),
      makeProposal("sp-old", { status: "superseded", superseded_by_proposal_id: "sp-new" }),
      makeProposal("sp-ok", { status: "approved", reviewed_by: "dub", review_note: "ship it" }),
      makeProposal("sp-no", { status: "rejected", reviewed_by: "dub" }),
    ];
    assert.deepEqual(
      filterProposals(proposals, "pending").map((p) => p.id),
      ["sp-new"],
    );
    assert.deepEqual(
      filterProposals(proposals, "superseded").map((p) => p.id),
      ["sp-old"],
    );
    assert.equal(filterProposals(proposals, "all"), proposals);
    assert.equal(countProposalsWithStatus(proposals, "pending"), 1);
    assert.equal(countProposalsWithStatus(proposals, "superseded"), 1);

    assert.equal(describeProposalOutcome(proposals[0]!), null);
    assert.equal(describeProposalOutcome(proposals[1]!), "Superseded by sp-new");
    assert.equal(describeProposalOutcome(proposals[2]!), "Approved by dub - ship it");
    assert.equal(describeProposalOutcome(proposals[3]!), "Rejected by dub");
    assert.equal(
      describeProposalOutcome(makeProposal("sp-lost", { status: "superseded" })),
      "Superseded by a newer proposal from the same agent",
    );
  });

  it("recognizes a refused review and decides what to show for it", () => {
    const conflict = new CaptainApiError("E_CONFLICT", CONFLICT_MESSAGE, "pass force=true", 409);
    assert.equal(isProposalConflictError(conflict), true);
    assert.equal(isProposalConflictError(new CaptainApiError("E_FORBIDDEN", "no", "", 403)), false);
    assert.equal(isProposalConflictError(new Error("boom")), false);
    assert.equal(isProposalConflictError("E_CONFLICT"), false);

    assert.deepEqual(
      describeApproveConflict(makeProposal("sp-fresh", { is_stale: true }), CONFLICT_MESSAGE),
      { becameStale: true, message: null },
    );
    assert.deepEqual(
      describeApproveConflict(makeProposal("sp-fresh", { status: "approved" }), CONFLICT_MESSAGE),
      { becameStale: false, message: "This proposal is already approved; nothing was applied." },
    );
    assert.deepEqual(describeApproveConflict(null, CONFLICT_MESSAGE), {
      becameStale: false,
      message: CONFLICT_MESSAGE,
    });
    assert.deepEqual(describeApproveConflict(makeProposal("sp-fresh"), CONFLICT_MESSAGE), {
      becameStale: false,
      message: CONFLICT_MESSAGE,
    });
  });
});

describe("the approve request", () => {
  interface SentRequest {
    readonly url: string;
    readonly method: string;
    readonly body: unknown;
  }

  /** Answers every request the client makes with one canned reply, and records what was asked. */
  function stubFetch(status: number, reply: unknown): { sent: SentRequest[]; restore: () => void } {
    const sent: SentRequest[] = [];
    const original = globalThis.fetch;
    globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
      sent.push({
        url: String(input),
        method: init?.method ?? "GET",
        body: typeof init?.body === "string" ? JSON.parse(init.body) : null,
      });
      return new Response(JSON.stringify(reply), { status });
    }) as typeof fetch;
    return {
      sent,
      restore: () => {
        globalThis.fetch = original;
      },
    };
  }

  const client = new CaptainClient({ kind: "remote", url: "https://daemon.test", bearerToken: "t" });
  const approved: ApproveSkillProposalResponse = {
    proposal: makeProposal("sp-old", { status: "approved" }),
    skill: SKILL,
  };

  it("sends force only when the reviewer chose to overwrite", async () => {
    const net = stubFetch(200, approved);
    try {
      await client.approveSkillProposal("sp-old", "  replace on purpose  ", { force: true });
      await client.approveSkillProposal("sp-old", "", { force: false });
      await client.approveSkillProposal("sp-old");
    } finally {
      net.restore();
    }
    assert.deepEqual(net.sent, [
      {
        url: "https://daemon.test/v1/skills/proposals/sp-old/approve",
        method: "POST",
        body: { note: "replace on purpose", force: true },
      },
      { url: "https://daemon.test/v1/skills/proposals/sp-old/approve", method: "POST", body: {} },
      { url: "https://daemon.test/v1/skills/proposals/sp-old/approve", method: "POST", body: {} },
    ]);
  });

  it("reports a refused approval as a conflict the panel can recognize", async () => {
    const net = stubFetch(409, {
      error: { code: "E_CONFLICT", message: CONFLICT_MESSAGE, hint: "pass force=true" },
    });
    let thrown: unknown = null;
    try {
      await client.approveSkillProposal("sp-fresh");
    } catch (eObj) {
      thrown = eObj;
    } finally {
      net.restore();
    }
    assert.ok(thrown instanceof CaptainApiError);
    assert.equal(thrown.status, 409);
    assert.equal(thrown.code, "E_CONFLICT");
    assert.equal(thrown.message, CONFLICT_MESSAGE);
    assert.equal(isProposalConflictError(thrown), true);
  });
});

describe("the proposal review panel", () => {
  // why: a panel left mounted by a failed test keeps its refresh timer running, and the run would never end
  const mounted: (() => Promise<void>)[] = [];
  afterEach(async () => {
    for (const unmount of mounted.splice(0)) {
      await unmount();
    }
  });

  interface ApproveCall {
    readonly id: string;
    readonly note: string | undefined;
    readonly force: boolean;
  }

  interface Daemon {
    proposals: SkillProposalSummary[];
    /** What is on disk now, by path; a path missing here does not exist in the skill. */
    liveFiles: Record<string, string>;
    onApprove: (call: ApproveCall) => ApproveSkillProposalResponse;
    readonly approveCalls: ApproveCall[];
    readonly rejectCalls: string[];
    listCalls: number;
    readCalls: number;
  }

  function makeDaemon(proposals: SkillProposalSummary[]): Daemon {
    const daemon: Daemon = {
      proposals,
      liveFiles: { "SKILL.md": "# Website Hook\nnewer superset\n" },
      onApprove: (call) => {
        daemon.proposals = daemon.proposals.map((p) =>
          p.id === call.id ? { ...p, status: "approved", reviewed_by: "dub", is_stale: false } : p,
        );
        return { proposal: daemon.proposals.find((p) => p.id === call.id)!, skill: SKILL };
      },
      approveCalls: [],
      rejectCalls: [],
      listCalls: 0,
      readCalls: 0,
    };
    return daemon;
  }

  function clientFor(daemon: Daemon): PanelClient {
    const fake = {
      async listSkillProposals(): Promise<ListSkillProposalsResponse> {
        daemon.listCalls += 1;
        return { proposals: daemon.proposals };
      },
      async readSkillFile(_skill: string, path: string): Promise<SkillFileContent> {
        daemon.readCalls += 1;
        const content = daemon.liveFiles[path];
        if (content === undefined) {
          throw new CaptainApiError("E_NOT_FOUND", `File '${path}' not found.`, "", 404);
        }
        return {
          skill_id: SKILL.id,
          slug: SKILL.slug,
          path,
          content,
          size_bytes: content.length,
          executable: false,
          is_binary: false,
          updated_at: 1_800_000_050,
        };
      },
      async approveSkillProposal(
        id: string,
        note?: string,
        options?: { readonly force?: boolean },
      ): Promise<ApproveSkillProposalResponse> {
        const call = { id, note, force: options?.force === true };
        daemon.approveCalls.push(call);
        return daemon.onApprove(call);
      },
      async rejectSkillProposal(id: string): Promise<SkillProposalSummary> {
        daemon.rejectCalls.push(id);
        daemon.proposals = daemon.proposals.map((p) =>
          p.id === id ? { ...p, status: "rejected", reviewed_by: "dub" } : p,
        );
        return daemon.proposals.find((p) => p.id === id)!;
      },
    };
    return fake as unknown as PanelClient;
  }

  /** Lets the promises a click started run to the end, with React applying each state change. */
  async function settle(): Promise<void> {
    for (let i = 0; i < 4; i += 1) {
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
    }
  }

  async function click(el: FakeElement | null): Promise<void> {
    assert.ok(el instanceof FakeElement, "the control to click is on screen");
    await act(async () => {
      el.click();
    });
    await settle();
  }

  async function mountPanel(daemon: Daemon, over: Partial<PanelProps> = {}) {
    const noop = () => {};
    const props: PanelProps = {
      client: clientFor(daemon),
      skills: [],
      skillsDir: "/data/skills",
      skillsRevision: 0,
      projects: [],
      missions: [],
      selectedMission: null,
      selectedMissionWorkers: [],
      leftRailCollapsed: false,
      onExpandLeftRail: noop,
      onRefreshSkills: async () => {},
      onClose: noop,
      mode: "page",
      ...over,
    };
    const host = win.document.body.appendChild(win.document.createElement("div"));
    const root = createRoot(host as unknown as Element);
    await act(async () => {
      root.render(createElement(SkillsPanel, props));
    });
    mounted.push(async () => {
      await act(async () => {
        root.unmount();
      });
      host.remove();
    });
    await settle();
    const tab = host.querySelectorAll(".skills-left-tab").find((el) => el.textContent.includes("Proposals"));
    await click(tab ?? null);
    return {
      host,
      rows: () => host.querySelectorAll("[data-proposal-id]"),
      row: (id: string) => host.querySelector(`[data-proposal-id="${id}"]`),
      action: (name: string) => host.querySelector(`[data-action="${name}"]`),
      detail: () => host.querySelector(".proposal-detail-shell"),
      filter: (label: string) =>
        host.querySelectorAll(".proposals-filter-pill").find((el) => el.textContent.startsWith(label)) ?? null,
    };
  }

  const fresh = () => makeProposal("sp-fresh", { competing_pending_count: 1, created_at: 1_800_000_020 });
  const stale = () =>
    makeProposal("sp-old", {
      is_stale: true,
      stale_reason: STALE_REASON,
      outdated_by_proposal_id: "sp-newer",
      competing_pending_count: 1,
      created_at: 1_800_000_010,
    });
  const newer = () =>
    makeProposal("sp-newer", { status: "approved", reviewed_by: "dub", created_at: 1_800_000_005 });
  const replaced = () =>
    makeProposal("sp-first", {
      status: "superseded",
      superseded_by_proposal_id: "sp-old",
      review_note: "Superseded by newer proposal sp-old from the same agent",
      created_at: 1_800_000_000,
    });

  it("asks for proposals every 15 seconds only while no live events arrive to announce them", async () => {
    const real = win.setInterval;
    const every: (number | undefined)[] = [];
    win.setInterval = (run, ms) => {
      every.push(ms);
      return real(run, ms);
    };
    try {
      await mountPanel(makeDaemon([fresh()]), { live: true });
      assert.deepEqual(every, []);
      await mountPanel(makeDaemon([fresh()]), { live: false });
      assert.deepEqual(every, [15_000]);
    } finally {
      win.setInterval = real;
    }
  });

  it("lists only open proposals as pending and flags the outdated and competing ones", async () => {
    const panel = await mountPanel(makeDaemon([fresh(), stale(), newer(), replaced()]));
    assert.deepEqual(
      panel.rows().map((row) => row.getAttribute("data-proposal-id")),
      ["sp-fresh", "sp-old"],
      "superseded and reviewed proposals stay out of the pending queue",
    );
    assert.equal(panel.row("sp-old")?.querySelector(".proposal-stale-badge")?.textContent, "Outdated");
    assert.equal(panel.row("sp-old")?.querySelector(".proposal-conflict-badge")?.textContent, "1 competing");
    assert.equal(panel.row("sp-fresh")?.querySelector(".proposal-stale-badge"), null);
    assert.equal(panel.filter("Superseded")?.textContent, "Superseded (1)");

    const detail = panel.detail();
    assert.ok(detail);
    const competing = detail.querySelector(".proposal-conflict-banner");
    assert.ok(competing, "a competing proposal gets a warning");
    assert.ok(competing.textContent.includes("1 competing proposal for website-hook"));
    assert.ok(competing.textContent.includes(COMPETING_PROPOSALS_NOTE));
    assert.equal(detail.querySelector(".proposal-stale-banner"), null, "a current proposal has no outdated warning");
    assert.ok(panel.action("approve-proposal"), "a current proposal offers a plain approve");
    assert.equal(panel.action("overwrite-proposal"), null);
  });

  it("shows no warnings and no extra filter when nothing conflicts", async () => {
    const panel = await mountPanel(makeDaemon([makeProposal("sp-only")]));
    assert.equal(panel.host.querySelector(".proposal-conflict-banner"), null);
    assert.equal(panel.host.querySelector(".proposal-stale-banner"), null);
    assert.equal(panel.host.querySelector(".proposal-stale-badge"), null);
    assert.equal(panel.host.querySelector(".proposal-conflict-badge"), null);
    assert.equal(panel.filter("Superseded"), null);
  });

  it("explains an outdated proposal above a diff against the skill as it is now", async () => {
    const panel = await mountPanel(makeDaemon([fresh(), stale(), newer(), replaced()]));
    await click(panel.row("sp-old"));
    const detail = panel.detail();
    assert.ok(detail);
    assert.ok(
      detail.querySelector(".proposal-detail-header .proposal-stale-badge")?.textContent === STALE_BADGE_LABEL,
    );
    const banner = detail.querySelector(".proposal-stale-banner");
    assert.ok(banner);
    assert.ok(banner.textContent.includes(STALE_BADGE_LABEL));
    assert.ok(banner.textContent.includes(STALE_REASON));
    assert.ok(!banner.textContent.includes("Not applied"), "nothing was refused yet");

    const children = detail.children;
    assert.ok(
      children.indexOf(banner) < children.indexOf(detail.querySelector(".proposal-files-scroll")!),
      "the warning sits above the diff",
    );
    const removed = detail.querySelectorAll(".proposal-diff-remove").map((line) => line.textContent);
    const added = detail.querySelectorAll(".proposal-diff-add").map((line) => line.textContent);
    assert.ok(
      removed.some((line) => line.includes("newer superset")),
      "the diff shows the current line that approving would remove",
    );
    assert.ok(added.some((line) => line.includes("older edit")));

    assert.equal(panel.action("approve-proposal"), null, "an outdated proposal has no plain approve");
    assert.ok(panel.action("overwrite-proposal"));
    assert.equal(panel.action("overwrite-proposal")?.textContent, "Overwrite anyway");
  });

  it("asks before overwriting, and only then sends force", async () => {
    const daemon = makeDaemon([fresh(), stale(), newer()]);
    const panel = await mountPanel(daemon);
    await click(panel.row("sp-old"));

    await click(panel.action("overwrite-proposal"));
    const confirm = panel.host.querySelector(".proposal-stale-confirm");
    assert.ok(confirm, "the overwrite needs a second, explicit step");
    assert.ok(confirm.textContent.includes("website-hook"));
    assert.ok(confirm.textContent.includes("SKILL.md"), "the files about to be replaced are named");
    assert.equal(daemon.approveCalls.length, 0, "nothing is sent before the confirmation");

    await click(panel.action("cancel-overwrite-proposal"));
    assert.equal(panel.host.querySelector(".proposal-stale-confirm"), null);
    assert.equal(daemon.approveCalls.length, 0);

    await click(panel.action("overwrite-proposal"));
    await click(panel.action("confirm-overwrite-proposal"));
    assert.deepEqual(daemon.approveCalls, [{ id: "sp-old", note: "", force: true }]);
    assert.ok(panel.host.querySelector(".proposal-ok-banner")?.textContent.includes("Overwrote"));
    assert.equal(panel.host.querySelector(".proposal-stale-confirm"), null);
    assert.equal(panel.row("sp-old"), null, "the applied proposal leaves the pending queue");
  });

  it("approves a current proposal without force", async () => {
    const daemon = makeDaemon([fresh()]);
    const panel = await mountPanel(daemon);
    await click(panel.action("approve-proposal"));
    assert.deepEqual(daemon.approveCalls, [{ id: "sp-fresh", note: "", force: false }]);
    assert.equal(panel.host.querySelector(".m-banner-err"), null);
    assert.ok(panel.host.querySelector(".proposal-ok-banner")?.textContent.includes("Approved and applied"));
  });

  it("turns a refused approval into the outdated warning and a fresh diff, not an error", async () => {
    const daemon = makeDaemon([makeProposal("sp-fresh")]);
    daemon.liveFiles = { "SKILL.md": "# Website Hook\nv1\n" };
    daemon.onApprove = () => {
      // the skill changed after the panel last looked, so the daemon refuses and now reports the proposal as outdated
      daemon.liveFiles = { "SKILL.md": "# Website Hook\nedited by hand\n" };
      daemon.proposals = [
        makeProposal("sp-fresh", {
          is_stale: true,
          stale_reason: "Skill was edited after this proposal was created.",
        }),
      ];
      throw new CaptainApiError("E_CONFLICT", CONFLICT_MESSAGE, "pass force=true", 409);
    };
    const panel = await mountPanel(daemon);
    const listsBefore = daemon.listCalls;
    const readsBefore = daemon.readCalls;
    assert.equal(panel.host.querySelector(".proposal-stale-banner"), null);

    await click(panel.action("approve-proposal"));

    assert.deepEqual(daemon.approveCalls, [{ id: "sp-fresh", note: "", force: false }]);
    assert.ok(daemon.listCalls > listsBefore, "the proposals are read again");
    assert.ok(daemon.readCalls > readsBefore, "the current files are read again for the diff");
    assert.equal(panel.host.querySelector(".m-banner-err"), null, "no raw error is shown");
    const banner = panel.host.querySelector(".proposal-stale-banner");
    assert.ok(banner);
    assert.ok(banner.textContent.includes(`Not applied. ${STALE_BADGE_LABEL}`));
    assert.ok(banner.textContent.includes("Skill was edited after this proposal was created."));
    assert.ok(
      panel.host
        .querySelectorAll(".proposal-diff-remove")
        .some((line) => line.textContent.includes("edited by hand")),
      "the diff is against what is on disk now",
    );
    assert.equal(panel.action("approve-proposal"), null);
    assert.ok(panel.action("overwrite-proposal"), "the reviewer can still choose to overwrite");
  });

  it("shows another conflict as a plain message when the proposal is no longer open", async () => {
    const daemon = makeDaemon([makeProposal("sp-fresh")]);
    daemon.onApprove = () => {
      daemon.proposals = [makeProposal("sp-fresh", { status: "rejected", reviewed_by: "ana" })];
      throw new CaptainApiError("E_CONFLICT", "Skill proposal 'sp-fresh' is already rejected.", "", 409);
    };
    const panel = await mountPanel(daemon);
    await click(panel.action("approve-proposal"));
    assert.equal(
      panel.host.querySelector(".m-banner-err")?.textContent,
      "This proposal is already rejected; nothing was applied.",
    );
    assert.equal(panel.host.querySelector(".proposal-stale-banner"), null);
  });

  it("keeps a superseded proposal in the history with a way to the one that replaced it", async () => {
    const panel = await mountPanel(makeDaemon([fresh(), stale(), newer(), replaced()]));
    await click(panel.filter("Superseded"));
    assert.deepEqual(
      panel.rows().map((row) => row.getAttribute("data-proposal-id")),
      ["sp-first"],
    );
    assert.equal(panel.row("sp-first")?.querySelector(".proposal-stale-ref")?.textContent, "Superseded by sp-old");
    assert.equal(panel.row("sp-first")?.querySelector(".proposal-status-pill")?.textContent, "superseded");

    const bar = panel.host.querySelector(".proposal-reviewed-bar");
    assert.ok(bar);
    assert.ok(bar.textContent.includes("Superseded by sp-old"));
    assert.equal(panel.action("approve-proposal"), null, "a superseded proposal cannot be reviewed");
    assert.equal(panel.action("overwrite-proposal"), null);
    assert.equal(panel.action("reject-proposal"), null);

    await click(panel.action("open-superseding-proposal"));
    assert.ok(
      panel.host.querySelector(".proposal-meta-line")?.textContent.includes("sp-old"),
      "the replacing proposal is opened",
    );
    assert.equal(panel.rows().length, 4, "the filter widens so the opened proposal is listed");
  });

  it("links an outdated proposal to the approval that outdated it", async () => {
    const panel = await mountPanel(makeDaemon([fresh(), stale(), newer()]));
    await click(panel.row("sp-old"));
    const link = panel.action("open-outdating-proposal");
    assert.equal(link?.textContent, "View sp-newer");
    await click(link);
    assert.ok(panel.host.querySelector(".proposal-meta-line")?.textContent.includes("sp-newer"));
    assert.ok(panel.host.querySelector(".proposal-reviewed-bar")?.textContent.includes("Approved by"));
  });
});
