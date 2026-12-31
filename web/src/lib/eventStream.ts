import { isUnknownRoute } from "../api/client";
import type { EventBatchPayload, SseEventPayload } from "../api/types";

/** Events this close together are asked for as one. */
export const EVENT_BATCH_MS = 30;

/** How long the stream may be quiet while agents work before what is shown is read again. */
export const EVENTS_QUIET_MS = 45_000;

/** The JSON object an event carries, or null when it carries none. */
export function parseEventData<T extends object>(e: Event): T | null {
  const data = (e as MessageEvent<unknown>).data;
  if (typeof data !== "string" || data.length === 0) {
    return null;
  }
  try {
    const parsed: unknown = JSON.parse(data);
    return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? (parsed as T) : null;
  } catch {
    return null;
  }
}

/** Takes one live event: what it says, or null when that could not be read, and its kind. */
export type LiveEventHandler = (ev: SseEventPayload | null, kind: string) => void;

interface EventSink {
  addEventListener(type: string, listener: (e: Event) => void): void;
}

/**
 * Hands every event of a stream to its handler, whether it comes alone or in a batch. Each arrival is
 * one `pass`, which the caller can wrap to apply everything a batch brought in one go.
 */
export function deliverEvents(
  stream: EventSink,
  handlers: ReadonlyMap<string, LiveEventHandler>,
  pass: (run: () => void) => void,
): void {
  for (const [kind, handle] of handlers) {
    stream.addEventListener(kind, (e) => {
      pass(() => handle(parseEventData<SseEventPayload>(e), kind));
    });
  }
  stream.addEventListener("batch", (e) => {
    const events = parseEventData<EventBatchPayload>(e)?.events;
    if (!Array.isArray(events)) {
      return;
    }
    pass(() => {
      for (const ev of events as readonly (SseEventPayload | null)[]) {
        if (ev?.kind) {
          handlers.get(ev.kind)?.(ev, ev.kind);
        }
      }
    });
  });
}

export interface EventFocus {
  /** A stream has said its name. `missionId` is the Captain it was opened for. */
  ready(streamId: string | null, missionId: string | null): void;
  /** Says which Captain is on screen. */
  show(missionId: string | null): void;
  /** The stream is gone. */
  lost(): void;
  /** Whether the open stream can be told which Captain is on screen, so that crew's whole statuses come by themselves. */
  readonly active: boolean;
}

/**
 * Keeps the open event stream told which Captain is on screen, so it sends that crew's every word and
 * of the other crews only who started and who stopped. One request is under way at a time, and the
 * last Captain wins. A daemon that does not know the request is not asked again on that stream.
 */
export function createEventFocus(
  send: (streamId: string, missionId: string | null) => Promise<void>,
): EventFocus {
  let stream: string | null = null;
  let told: string | null = null;
  let wanted: string | null = null;
  let sending = false;

  function sync(): void {
    if (stream === null || sending || wanted === told) {
      return;
    }
    const to = stream;
    const missionId = wanted;
    sending = true;
    void send(to, missionId).then(
      () => {
        sending = false;
        if (stream === to) {
          told = missionId;
        }
        sync();
      },
      (eObj: unknown) => {
        sending = false;
        if (stream === to && isUnknownRoute(eObj)) {
          stream = null;
        }
        // why: after any other failure the next Captain to open asks again; asking at once could go on forever
        if (stream !== to) {
          sync();
        }
      },
    );
  }

  return {
    ready(streamId, missionId) {
      stream = streamId;
      told = missionId;
      sync();
    },
    show(missionId) {
      wanted = missionId;
      sync();
    },
    lost() {
      stream = null;
    },
    get active() {
      return stream !== null;
    },
  };
}
