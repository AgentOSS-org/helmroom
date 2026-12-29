// why: React reports every finished update to a DevTools hook when one exists; this one walks the part of
// the tree that update touched and counts which watched components actually drew, as DevTools does

interface Fiber {
  readonly elementType: unknown;
  readonly flags: number;
  readonly alternate: Fiber | null;
  readonly child: Fiber | null;
  readonly sibling: Fiber | null;
}

interface FiberRoot {
  readonly current: Fiber;
}

/** The flag React sets on a component it called and that produced new output. */
const PERFORMED_WORK = 1;

export interface RenderCounter {
  /** Starts counting draws of `component` under `name`. */
  readonly watch: (name: string, component: unknown) => void;
  /** How many times the component drew since the last reset, mounts included. */
  readonly count: (name: string) => number;
  readonly reset: () => void;
}

/** Installs the hook. Call it before React's DOM code is imported, because that code looks for the hook as it loads. */
export function installRenderCounter(): RenderCounter {
  const watched = new Map<unknown, string>();
  const counts = new Map<string, number>();

  const visit = (fiber: Fiber, previous: Fiber | null) => {
    const name = watched.get(fiber.elementType);
    if (name !== undefined && (previous === null || (fiber.flags & PERFORMED_WORK) !== 0)) {
      counts.set(name, (counts.get(name) ?? 0) + 1);
    }
    // an untouched subtree keeps the very same child, and nothing below it drew
    if (previous === null || fiber.child !== previous.child) {
      for (let child = fiber.child; child !== null; child = child.sibling) {
        visit(child, child.alternate);
      }
    }
  };

  let nextRendererId = 1;
  const hook = {
    supportsFiber: true,
    isDisabled: false,
    renderers: new Map<number, unknown>(),
    inject(renderer: unknown): number {
      const id = nextRendererId;
      nextRendererId += 1;
      hook.renderers.set(id, renderer);
      return id;
    },
    onCommitFiberRoot(_rendererId: number, root: FiberRoot): void {
      visit(root.current, root.current.alternate);
    },
    onCommitFiberUnmount(): void {},
    onPostCommitFiberRoot(): void {},
    onScheduleFiberRoot(): void {},
    setStrictMode(): void {},
    checkDCE(): void {},
  };
  Object.defineProperty(globalThis, "__REACT_DEVTOOLS_GLOBAL_HOOK__", {
    value: hook,
    configurable: true,
    writable: true,
  });

  return {
    watch(name, component) {
      watched.set(component, name);
      counts.set(name, 0);
    },
    count(name) {
      return counts.get(name) ?? 0;
    },
    reset() {
      for (const name of counts.keys()) {
        counts.set(name, 0);
      }
    },
  };
}
