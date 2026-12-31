// why: Hub Plates are the console's icon set. Every icon is the Helmroom logo's enamel tile carrying one figure, and
// every figure turns on or looks out from the wheel's hub, drawn exactly once.
import { HUB_PLATE_ART, type PlateShape } from "./hubPlateArt";

export type PlateId = keyof typeof HUB_PLATE_ART;

export type PlateColorId =
  | "signal"
  | "port"
  | "brass"
  | "bone"
  | "starboard"
  | "seaglass"
  | "ensign"
  | "navy"
  | "plum"
  | "graphite";

export interface PlateColor {
  readonly id: PlateColorId;
  readonly label: string;
  readonly tile: string;
  readonly figure: string;
  readonly support: string;
  readonly hub: string;
  readonly hubDot: string;
  readonly tick: string;
  /** Drawn just inside a tile that would otherwise melt into the dark or the light sidebar. */
  readonly edge: string | null;
}

/** Light enamels (brass, bone) carry a dark figure; the other eight carry a white one. */
export const PLATE_COLORS: readonly PlateColor[] = [
  { id: "signal", label: "Signal", tile: "#e85422", figure: "#ffffff", support: "#f29c7f", hub: "#14181f", hubDot: "#ffffff", tick: "#14181f", edge: null },
  { id: "port", label: "Port red", tile: "#b4322f", figure: "#ffffff", support: "#d48886", hub: "#14181f", hubDot: "#ffffff", tick: "#6d2222", edge: null },
  { id: "brass", label: "Brass", tile: "#e5a83b", figure: "#14181f", support: "#7d602d", hub: "#ffffff", hubDot: "#14181f", tick: "#a06d14", edge: null },
  { id: "bone", label: "Chart bone", tile: "#ece3d0", figure: "#14181f", support: "#73716d", hub: "#e85422", hubDot: "#ffffff", tick: "#b0a48a", edge: "#cdc1a8" },
  { id: "starboard", label: "Starboard", tile: "#2c7a55", figure: "#ffffff", support: "#85b29c", hub: "#14181f", hubDot: "#ffffff", tick: "#1e4c38", edge: null },
  { id: "seaglass", label: "Sea glass", tile: "#1d828a", figure: "#ffffff", support: "#7cb7bb", hub: "#14181f", hubDot: "#ffffff", tick: "#155157", edge: null },
  { id: "ensign", label: "Ensign blue", tile: "#2f66b5", figure: "#ffffff", support: "#86a6d4", hub: "#14181f", hubDot: "#ffffff", tick: "#204170", edge: null },
  { id: "navy", label: "Night navy", tile: "#35467a", figure: "#ffffff", support: "#8a94b2", hub: "#14181f", hubDot: "#ffffff", tick: "#232e4e", edge: "#4a5c94" },
  { id: "plum", label: "Dusk plum", tile: "#80497a", figure: "#ffffff", support: "#b595b2", hub: "#14181f", hubDot: "#ffffff", tick: "#4f304e", edge: null },
  { id: "graphite", label: "Graphite", tile: "#2a303b", figure: "#ffffff", support: "#83878d", hub: "#e85422", hubDot: "#ffffff", tick: "#5a6475", edge: "#475061" },
];

export interface HubPlate {
  readonly id: PlateId;
  readonly label: string;
  /** The kinds of work it suits; shown in the picker and searched. */
  readonly role: string;
  readonly color: PlateColorId;
  readonly hub: readonly [x: number, y: number];
  readonly art: readonly PlateShape[];
}

export interface PlateCategory {
  readonly label: string;
  readonly icons: readonly HubPlate[];
}

function plate(
  id: PlateId,
  label: string,
  role: string,
  color: PlateColorId,
  hub: readonly [number, number],
): HubPlate {
  return { id, label, role, color, hub, art: HUB_PLATE_ART[id] };
}

/** Each category holds ten icons in the ten enamels, so every picker row shows each color once. */
export const PLATE_CATEGORIES: readonly PlateCategory[] = [
  {
    label: "Helm & Command",
    icons: [
      plate("nova", "Captain", "Lead, generalist", "signal", [20, 14.6]),
      plate("atlas", "Sextant", "Navigation, strategy", "ensign", [20, 11.6]),
      plate("compass", "Compass", "Direction, product", "brass", [20, 20]),
      plate("crown", "Naval crown", "Owner, priority", "bone", [20, 20.6]),
      plate("telegraph", "Telegraph", "Orchestration", "navy", [18.6, 22.4]),
      plate("dividers", "Dividers", "Planning, roadmap", "starboard", [20, 12.6]),
      plate("chart", "Sea chart", "Scoping, specs", "seaglass", [25, 17.4]),
      plate("pennant", "Pennant", "Milestones, launch", "port", [21, 16.4]),
      plate("chevrons", "Chevrons", "Staff, standards", "graphite", [20, 11]),
      plate("star", "Pole star", "Vision, priorities", "plum", [20, 20]),
    ],
  },
  {
    label: "Build & Engineering",
    icons: [
      plate("gear", "Gear", "Backend, services", "ensign", [20, 20]),
      plate("propeller", "Propeller", "Infrastructure", "seaglass", [20, 20.6]),
      plate("wrench", "Wrench", "Tooling, DX", "brass", [13.4, 26.6]),
      plate("crane", "Crane", "CI, builds", "signal", [15.4, 14.2]),
      plate("valve", "Valve", "API, pipelines", "port", [20, 24.4]),
      plate("piston", "Piston", "Runtime, perf", "bone", [20, 26.8]),
      plate("porthole", "Porthole", "Frontend, UI", "plum", [20, 18.4]),
      plate("hammer", "Mallet", "Refactors, fixes", "graphite", [24.7, 15.3]),
      plate("block", "Block", "Migrations, lifting", "navy", [20, 16.6]),
      plate("plug", "Shore power", "Integrations", "starboard", [20.6, 19.4]),
    ],
  },
  {
    label: "Data & Systems",
    icons: [
      plate("tank", "Ballast tank", "Database, storage", "navy", [20, 21.8]),
      plate("container", "Container", "Sandbox, Docker", "starboard", [20, 21.6]),
      plate("network", "Mesh", "Distributed, sync", "ensign", [19.4, 20.8]),
      plate("chip", "Chip", "Models, inference", "graphite", [20, 20]),
      plate("gauge", "Gauge", "Metrics, load", "signal", [20, 25]),
      plate("cloud", "Cloud bank", "Cloud, hosting", "seaglass", [20.6, 21]),
      plate("chest", "Sea chest", "Billing, finance", "brass", [20, 19.8]),
      plate("funnel", "Funnel", "ETL, ingestion", "plum", [20, 18.2]),
      plate("switch", "Breaker", "Flags, config", "port", [26, 20]),
      plate("branch", "Tributary", "Git, merges", "bone", [26.6, 13]),
    ],
  },
  {
    label: "Signals & Release",
    icons: [
      plate("rocket", "Rocket", "Release, CD", "signal", [22.6, 17.4]),
      plate("bolt", "Spark", "Events, queues", "brass", [20, 20]),
      plate("horn", "Loudhailer", "Comms, growth", "seaglass", [23.4, 18.6]),
      plate("bell", "Ship’s bell", "Alerts, on-call", "bone", [20, 28]),
      plate("dish", "Uplink", "Networking, sync", "navy", [27.6, 12.4]),
      plate("radar", "Radar", "Monitoring, analytics", "starboard", [19, 21]),
      plate("flare", "Flare", "Incidents, hotfix", "port", [23, 15.6]),
      plate("semaphore", "Semaphore", "Handoffs, relays", "ensign", [20, 12.4]),
      plate("bottle", "Bottle post", "Email, inbox", "plum", [17.2, 22.8]),
      plate("headset", "Headset", "Calls, voice", "graphite", [28, 23.6]),
    ],
  },
  {
    label: "Security & Watch",
    icons: [
      plate("lighthouse", "Lighthouse", "Observability", "port", [18, 12.2]),
      plate("shield", "Shield", "Security", "ensign", [20, 18.6]),
      plate("lock", "Padlock", "Secrets, auth", "brass", [20, 22.8]),
      plate("key", "Key", "Access, identity", "starboard", [25.6, 14.4]),
      plate("lantern", "Lantern", "Debugging, triage", "graphite", [20, 21.8]),
      plate("clock", "Chronometer", "Schedules, cron", "seaglass", [20, 21.4]),
      plate("periscope", "Periscope", "Audit, recon", "navy", [25.6, 13.6]),
      plate("hourglass", "Hourglass", "Timeouts, waits", "bone", [20, 20]),
      plate("eye", "Lookout", "Vision, watch", "plum", [20, 20.6]),
      plate("cannon", "Cannon", "Load, chaos tests", "signal", [17.4, 24.8]),
    ],
  },
  {
    label: "Craft & Discovery",
    icons: [
      plate("nib", "Nib", "Design, brand", "signal", [20.8, 19.2]),
      plate("logbook", "Logbook", "Docs, writing", "ensign", [20, 21]),
      plate("reel", "Film reel", "Motion, video", "port", [20, 19]),
      plate("flask", "Flask", "Research, science", "plum", [20, 24.8]),
      plate("loupe", "Loupe", "Search, retrieval", "bone", [22.4, 17]),
      plate("spyglass", "Spyglass", "Discovery, market", "brass", [25.4, 14.6]),
      plate("caliper", "Caliper", "QA, testing", "starboard", [27, 16.2]),
      plate("palette", "Palette", "Themes, visuals", "graphite", [14.8, 23.2]),
      plate("camera", "Camera", "Screenshots, media", "navy", [20, 21.6]),
      plate("bulb", "Bulb", "Ideas, proposals", "seaglass", [20, 17]),
    ],
  },
  {
    label: "Fleet & Sea Marks",
    icons: [
      plate("anchor", "Anchor", "Platform, core", "graphite", [20, 11.8]),
      plate("sloop", "Sloop", "Side projects", "seaglass", [22.8, 19.2]),
      plate("sub", "Submarine", "Background jobs", "brass", [24.6, 23.8]),
      plate("buoy", "Channel buoy", "Guardrails, policy", "navy", [23.1, 12.1]),
      plate("lifebuoy", "Lifebuoy", "Support, rescue", "bone", [20, 10.8]),
      plate("hook", "Hook", "Webhooks, triggers", "port", [25, 12.2]),
      plate("steamer", "Steamer", "Logistics, delivery", "starboard", [20.4, 26.8]),
      plate("kite", "Kite", "Experiments, trials", "plum", [24.4, 15.6]),
      plate("sunrise", "First light", "Standups, briefings", "signal", [20, 18.6]),
      plate("iceberg", "Iceberg", "Tech debt, risk", "ensign", [20, 26]),
    ],
  },
  {
    label: "Crew & Creatures",
    icons: [
      plate("bot", "Deckhand", "Agents, automation", "graphite", [20, 20.4]),
      plate("astro", "Diver", "Deep work, spikes", "seaglass", [20, 17.4]),
      plate("wizard", "Wizard", "Prompting, R&D", "navy", [21.2, 20.6]),
      plate("ghost", "Phantom", "Stealth, red team", "bone", [23.8, 18]),
      plate("fox", "Fox", "Frontier, prototypes", "signal", [20, 28]),
      plate("owl", "Owl", "Night watch, review", "plum", [15.4, 18.6]),
      plate("cat", "Ship’s cat", "Housekeeping, chores", "brass", [20, 23]),
      plate("parrot", "Parrot", "Voice, chat", "port", [19.8, 15]),
      plate("whale", "Whale", "Data, big loads", "ensign", [14, 22]),
      plate("octo", "Octopus", "Multitask, integrations", "starboard", [20, 16.4]),
    ],
  },];

export const HUB_PLATES: readonly HubPlate[] = PLATE_CATEGORIES.flatMap((c) => c.icons);

const PLATE_BY_ID = new Map<string, HubPlate>(HUB_PLATES.map((p) => [p.id, p]));
const COLOR_BY_ID = new Map<string, PlateColor>(PLATE_COLORS.map((c) => [c.id, c]));

/** The sixteen icons that came first, in their original order. An unknown name still lands on the same one. */
export const ORIGINAL_PLATE_IDS: readonly PlateId[] = [
  "nova",
  "atlas",
  "astro",
  "bot",
  "fox",
  "owl",
  "cat",
  "octo",
  "wizard",
  "rocket",
  "compass",
  "bolt",
  "crown",
  "ghost",
  "parrot",
  "whale",
];

const PLATE_ALIASES: ReadonlyMap<string, PlateId> = new Map<string, PlateId>([
  ["mira", "astro"],
  ["reid", "octo"],
  ["sol", "rocket"],
  ["wren", "cat"],
  ["scout", "compass"],
  ["quill", "fox"],
  ["cipher", "bot"],
  ["echo", "owl"],
  // why: the daemon stores "orb" for a crewmate spawned without an icon
  ["orb", "bot"],
]);

export interface ParsedPlate {
  readonly plate: HubPlate;
  /** The color to paint: the chosen one, or the icon's own. */
  readonly color: PlateColor;
  /** Set only when the stored value names a color other than the icon's own. */
  readonly override: PlateColorId | null;
}

function findPlate(id: string): HubPlate | undefined {
  return PLATE_BY_ID.get(PLATE_ALIASES.get(id) ?? id);
}

function fallbackPlate(key: string): HubPlate {
  let sum = 0;
  for (let i = 0; i < key.length; i += 1) {
    sum += key.charCodeAt(i);
  }
  const id = ORIGINAL_PLATE_IDS[sum % ORIGINAL_PLATE_IDS.length] ?? "nova";
  return PLATE_BY_ID.get(id) ?? HUB_PLATES[0]!;
}

function painted(p: HubPlate, override: PlateColorId | null): ParsedPlate {
  const color = COLOR_BY_ID.get(override ?? p.color) ?? PLATE_COLORS[0]!;
  return { plate: p, color, override: override === p.color ? null : override };
}

/** Reads "rocket" or "rocket@navy". An unknown color keeps the icon; an unknown icon gets a steady stand-in. */
export function parsePlateAvatar(raw: string | undefined): ParsedPlate {
  const key = (raw ?? "nova").trim().toLowerCase();
  const at = key.indexOf("@");
  const known = findPlate(at === -1 ? key : key.slice(0, at));
  if (!known) {
    return painted(fallbackPlate(key), null);
  }
  const color = at === -1 ? undefined : COLOR_BY_ID.get(key.slice(at + 1));
  return painted(known, color?.id ?? null);
}

export function isPlateAvatar(raw: string): boolean {
  return findPlate(raw.trim().toLowerCase().split("@", 1)[0] ?? "") !== undefined;
}

/** The value to store: the bare id in the icon's own color, "id@color" in any other. */
export function formatPlateAvatar(id: PlateId, color: PlateColorId | null): string {
  return color === null || PLATE_BY_ID.get(id)?.color === color ? id : `${id}@${color}`;
}

/** Keeps the icons matching every typed word, and drops categories left empty. */
export function searchPlates(query: string): readonly PlateCategory[] {
  const words = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (words.length === 0) {
    return PLATE_CATEGORIES;
  }
  return PLATE_CATEGORIES.map((c) => ({
    label: c.label,
    icons: c.icons.filter((p) => {
      const text = `${p.id} ${p.label} ${p.role} ${c.label}`.toLowerCase();
      return words.every((w) => text.includes(w));
    }),
  })).filter((c) => c.icons.length > 0);
}

/**
 * Where an arrow, Home or End key moves focus in a grid whose sections each start a new row.
 * Returns null for any other key, and stays put at the edges.
 */
export function moveGridFocus(
  sections: readonly number[],
  columns: number,
  index: number,
  key: string,
): number | null {
  const total = sections.reduce((sum, n) => sum + n, 0);
  if (total === 0) {
    return null;
  }
  switch (key) {
    case "ArrowRight":
      return Math.min(index + 1, total - 1);
    case "ArrowLeft":
      return Math.max(index - 1, 0);
    case "Home":
      return 0;
    case "End":
      return total - 1;
    case "ArrowUp":
    case "ArrowDown":
      break;
    default:
      return null;
  }
  const rows: { readonly start: number; readonly length: number }[] = [];
  let start = 0;
  for (const size of sections) {
    for (let done = 0; done < size; done += columns) {
      rows.push({ start: start + done, length: Math.min(columns, size - done) });
    }
    start += size;
  }
  const row = rows.findIndex((r) => index >= r.start && index < r.start + r.length);
  const from = rows[row];
  const to = rows[row + (key === "ArrowDown" ? 1 : -1)];
  return from && to ? to.start + Math.min(index - from.start, to.length - 1) : index;
}
