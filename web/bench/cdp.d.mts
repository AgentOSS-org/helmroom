export interface ChromePage {
  send(method: string, params?: Record<string, unknown>): Promise<Record<string, unknown>>;
  on(method: string, fn: (params: Record<string, unknown>) => void): void;
  /** Runs an expression in the page, waits for a promise it returns, and gives back its JSON value. */
  evaluate<T = unknown>(expression: string): Promise<T>;
}

export function findChrome(): string;
export function launchChrome(size?: {
  readonly width?: number;
  readonly height?: number;
}): Promise<{ readonly page: ChromePage; readonly close: () => Promise<void> }>;
