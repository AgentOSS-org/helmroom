import { useRef } from "react";

/** How many keys are remembered: the rooms kept in the page, and some to spare. */
const KEPT_KEYS = 8;

/**
 * Like `useMemo`, but remembers one value for each of the last few keys. Coming back to a key finds the
 * very same object there, as long as what it was made from is the same.
 * why: a room that is kept in the page is drawn again only for props that changed, and `useMemo` forgets a room's as soon as another one opens
 */
export function useKeyedMemo<T>(
  key: string,
  make: (previous: T | undefined) => T,
  deps: readonly unknown[],
): T {
  const held = useRef<Map<string, { readonly value: T; readonly deps: readonly unknown[] }>>(null);
  held.current ??= new Map();
  const kept = held.current;
  const found = kept.get(key);
  const isCurrent =
    found !== undefined &&
    found.deps.length === deps.length &&
    found.deps.every((dep, i) => Object.is(dep, deps[i]));
  const entry = isCurrent ? found : { value: make(found?.value), deps };
  // put back in at the end, so the key used longest ago is the first to go
  kept.delete(key);
  kept.set(key, entry);
  if (kept.size > KEPT_KEYS) {
    kept.delete(kept.keys().next().value!);
  }
  return entry.value;
}
