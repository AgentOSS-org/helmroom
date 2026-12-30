type PinAuthor =
  | { readonly kind: "human" }
  | { readonly kind: "captain" | "worker"; readonly id: string };

// Only canonical agent IDs identify an agent. Legacy handles stay protected.
export function classifyPinAuthor(pinnedBy: string): PinAuthor {
  if (/^captain:m-[a-zA-Z0-9_-]+$/.test(pinnedBy)) {
    return { kind: "captain", id: pinnedBy.slice("captain:".length) };
  }
  if (/^worker:w-[a-zA-Z0-9_-]+$/.test(pinnedBy)) {
    return { kind: "worker", id: pinnedBy.slice("worker:".length) };
  }
  return { kind: "human" };
}
