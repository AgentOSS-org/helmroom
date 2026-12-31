import type { ChatAttachment, ChatMessage } from "../api/types";

/** How far a daemon's clock may run behind this one before a sent message is not known by its text. */
const CLOCK_SLACK_SECS = 60;

/** How much of a message the daemon's own line about it quotes. */
const ECHO_QUOTE_CHARS = 120;

/** How long a sent message waits for the daemon's line about it. */
const ECHO_WAIT_MS = 60_000;

let sentCount = 0;

/**
 * A message as it is drawn the moment it is sent, before the daemon has it.
 * why: the room shows it in the same frame as the key press, however long the daemon takes to answer
 */
export function makePendingMessage(msg: {
  readonly missionId: string;
  readonly workerId: string | null;
  readonly body: string;
  readonly attachments?: readonly ChatAttachment[] | undefined;
}): ChatMessage {
  sentCount += 1;
  const id = `sending-${Date.now().toString(36)}-${sentCount}`;
  return {
    id,
    client_key: id,
    sending: true,
    workspace_id: "",
    mission_id: msg.missionId,
    room_worker_id: msg.workerId,
    from_worker_id: null,
    from_mission_id: null,
    sender_name: "You",
    sender_role: "human",
    relation: "human_direct",
    // why: the daemon trims a message, and the row must not change size when its own copy arrives
    body: msg.body.trim(),
    attachments: msg.attachments ?? [],
    created_at: Math.floor(Date.now() / 1000),
  };
}

/** The key a message's row is drawn under, which stays the same while the message goes from sent to confirmed. */
export function messageRowKey(message: ChatMessage): string {
  return message.client_key ?? message.id;
}

function isSameWord(pending: ChatMessage, message: ChatMessage): boolean {
  if (
    message.sender_role !== "human" ||
    message.relation !== pending.relation ||
    message.created_at < pending.created_at - CLOCK_SLACK_SECS ||
    message.body.trim() !== pending.body
  ) {
    return false;
  }
  const sent = pending.attachments ?? [];
  const got = message.attachments ?? [];
  return sent.length === got.length && sent.every((a, i) => a.rel_path === got[i]!.rel_path);
}

/**
 * Finds, among `after`, the messages this console sent and is still waiting on. Each such message takes
 * over its pending row, so nobody sees it twice. `before` is what the room held until now.
 */
export function settlePending(
  pending: readonly ChatMessage[],
  before: readonly ChatMessage[],
  after: readonly ChatMessage[],
): { readonly messages: readonly ChatMessage[]; readonly pending: readonly ChatMessage[] } {
  if (pending.length === 0 || before === after) {
    return { messages: after, pending };
  }
  const known = new Set(before.map((m) => m.id));
  const left = pending.slice();
  let settled = false;
  const messages = after.map((m) => {
    if (left.length === 0 || known.has(m.id)) {
      return m;
    }
    const at = left.findIndex((p) => isSameWord(p, m));
    if (at === -1) {
      return m;
    }
    settled = true;
    const [mine] = left.splice(at, 1);
    return { ...m, client_key: messageRowKey(mine!) };
  });
  return settled ? { messages, pending: left } : { messages: after, pending };
}

/** What an event says about a message, as far as knowing one's own message by it goes. */
interface EventLine {
  readonly mission_id?: string | null;
  readonly worker_id?: string | null;
  readonly actor_type?: string;
  readonly summary?: string;
}

/** What the daemon quotes of a message: its text, or the names of its files when it has none. */
function lineAbout(message: ChatMessage): string {
  const files = message.attachments ?? [];
  if (message.body !== "" || files.length === 0) {
    return message.body;
  }
  return `[attached ${files.length} ${files.length === 1 ? "file" : "files"}: ${files.map((f) => f.name).join(", ")}]`;
}

export interface SentEchoes {
  /** A message is being sent, so an event about it will come. Returns a function that says none will. */
  expect(message: ChatMessage): () => void;
  /** Whether the event is about a message sent from here. Each sent message answers for one event. */
  take(ev: EventLine | null): boolean;
}

/**
 * Knows the events that only report what this console sent itself. The answer to the send brings the
 * message, so such an event asks for no read, even from a daemon whose events carry no messages.
 */
export function createSentEchoes(now: () => number = () => Date.now()): SentEchoes {
  interface Waiting {
    readonly missionId: string;
    readonly workerId: string | null;
    readonly quote: string;
    readonly until: number;
  }
  let waiting: readonly Waiting[] = [];
  return {
    expect(message) {
      const entry: Waiting = {
        missionId: message.mission_id,
        workerId: message.room_worker_id,
        quote: `: ${Array.from(lineAbout(message)).slice(0, ECHO_QUOTE_CHARS).join("")}`,
        until: now() + ECHO_WAIT_MS,
      };
      waiting = [...waiting, entry];
      return () => {
        waiting = waiting.filter((w) => w !== entry);
      };
    },
    take(ev) {
      const summary = ev?.summary ?? "";
      if (!ev || ev.actor_type !== "operator" || !summary.startsWith("You -> ")) {
        return false;
      }
      waiting = waiting.filter((w) => w.until > now());
      const mine = waiting.find(
        (w) =>
          w.missionId === ev.mission_id &&
          w.workerId === (ev.worker_id ?? null) &&
          summary.endsWith(w.quote),
      );
      waiting = waiting.filter((w) => w !== mine);
      return mine !== undefined;
    },
  };
}
