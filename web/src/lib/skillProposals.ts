import type { SkillProposalStatus, SkillProposalSummary } from "../api/types";

export type ProposalFilter = "pending" | "all" | SkillProposalStatus;

/** What the review bar offers: a plain approve, an explicit overwrite of a skill that moved on, or nothing once reviewed. */
export type ProposalReviewAction = "approve" | "overwrite" | "none";

export const STALE_BADGE_LABEL = "Outdated — base changed";
export const COMPETING_PROPOSALS_NOTE =
  "Approving one will mark the others outdated so newer edits aren't silently overwritten.";
export const LIVE_DIFF_NOTE =
  "The diff below compares this proposal with the skill as it is now; red lines are current content that approving would remove.";

const DEFAULT_STALE_REASON = "The skill changed after this proposal was created.";

/** True for a pending proposal whose skill changed after the proposal was written. */
export function isProposalStale(proposal: SkillProposalSummary): boolean {
  return proposal.status === "pending" && proposal.is_stale === true;
}

/** Why a proposal is outdated, in the daemon's words; null when it is not. */
export function proposalStaleReason(proposal: SkillProposalSummary): string | null {
  if (!isProposalStale(proposal)) {
    return null;
  }
  const reason = proposal.stale_reason?.trim() ?? "";
  return reason.length > 0 ? reason : DEFAULT_STALE_REASON;
}

/** How many other pending proposals target the same skill; zero when the daemon does not report it. */
export function competingPendingCount(proposal: SkillProposalSummary): number {
  if (proposal.status !== "pending") {
    return 0;
  }
  const count = proposal.competing_pending_count ?? 0;
  return Number.isFinite(count) && count > 0 ? Math.floor(count) : 0;
}

export function competingProposalsLabel(proposal: SkillProposalSummary): string | null {
  const count = competingPendingCount(proposal);
  if (count === 0) {
    return null;
  }
  return `${count} competing ${count === 1 ? "proposal" : "proposals"} for ${proposal.slug}`;
}

export function proposalReviewAction(proposal: SkillProposalSummary): ProposalReviewAction {
  if (proposal.status !== "pending") {
    return "none";
  }
  return isProposalStale(proposal) ? "overwrite" : "approve";
}

export function filterProposals(
  proposals: readonly SkillProposalSummary[],
  filter: ProposalFilter,
): readonly SkillProposalSummary[] {
  return filter === "all" ? proposals : proposals.filter((p) => p.status === filter);
}

export function countProposalsWithStatus(
  proposals: readonly SkillProposalSummary[],
  status: SkillProposalStatus,
): number {
  return proposals.reduce((total, p) => (p.status === status ? total + 1 : total), 0);
}

/** The one-line outcome of a proposal that is no longer pending; null while it is. */
export function describeProposalOutcome(proposal: SkillProposalSummary): string | null {
  if (proposal.status === "pending") {
    return null;
  }
  if (proposal.status === "superseded") {
    return proposal.superseded_by_proposal_id
      ? `Superseded by ${proposal.superseded_by_proposal_id}`
      : "Superseded by a newer proposal from the same agent";
  }
  const verb = proposal.status === "approved" ? "Approved" : "Rejected";
  const note = proposal.review_note ? ` - ${proposal.review_note}` : "";
  return `${verb} by ${proposal.reviewed_by ?? "operator"}${note}`;
}

/** True when the daemon refused a review because the proposal or its skill changed underneath it. */
export function isProposalConflictError(err: unknown): boolean {
  if (!(err instanceof Error)) {
    return false;
  }
  const { status, code } = err as Error & { status?: unknown; code?: unknown };
  return status === 409 || code === "E_CONFLICT";
}

export interface ApproveConflictOutcome {
  /** The proposal is still open and now known to be outdated, so the review panel explains it in place. */
  readonly becameStale: boolean;
  /** What to show as an error instead; null when the panel already explains what happened. */
  readonly message: string | null;
}

/** Decides what to show after an approval was refused with a conflict, given the proposal as it is after a refresh. */
export function describeApproveConflict(
  refreshed: SkillProposalSummary | null,
  errorMessage: string,
): ApproveConflictOutcome {
  if (refreshed === null) {
    return { becameStale: false, message: errorMessage };
  }
  if (isProposalStale(refreshed)) {
    return { becameStale: true, message: null };
  }
  if (refreshed.status !== "pending") {
    return {
      becameStale: false,
      message: `This proposal is already ${refreshed.status}; nothing was applied.`,
    };
  }
  return { becameStale: false, message: errorMessage };
}
