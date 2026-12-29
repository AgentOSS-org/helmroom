import { useCallback, useRef } from "react";

/**
 * Returns one function for the life of the component that always calls the latest `fn`. A child that
 * receives it never redraws just because its parent made a new function on a later render.
 */
export function useStableCallback<A extends readonly unknown[], R>(
  fn: (...args: A) => R,
): (...args: A) => R {
  const latest = useRef(fn);
  latest.current = fn;
  return useCallback((...args: A) => latest.current(...args), []);
}
