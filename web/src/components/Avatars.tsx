import { useMemo, useState, type CSSProperties, type KeyboardEvent } from "react";
import "../styles/captain-edit.css";

export type AvatarKind =
  | "captain"
  | "navigator"
  | "astronaut"
  | "robot"
  | "fox"
  | "owl"
  | "cat"
  | "octopus"
  | "wizard"
  | "rocket"
  | "compass"
  | "bolt"
  | "crown"
  | "ghost"
  | "parrot"
  | "whale";

export interface AvatarOption {
  readonly id: string;
  readonly label: string;
  readonly kind: AvatarKind;
  readonly bg: string;
  readonly ring: string;
  readonly accent: string;
  readonly primary: string;
  readonly secondary: string;
}

export const AVATAR_OPTIONS: readonly AvatarOption[] = [
  {
    id: "nova",
    label: "Captain",
    kind: "captain",
    bg: "#261914",
    ring: "#f0652f",
    accent: "#ff8c5a",
    primary: "#f05a28",
    secondary: "#f3cdb8",
  },
  {
    id: "atlas",
    label: "Navigator",
    kind: "navigator",
    bg: "#13212c",
    ring: "#3b9eff",
    accent: "#7cc4ff",
    primary: "#2563eb",
    secondary: "#e3bfa6",
  },
  {
    id: "astro",
    label: "Astronaut",
    kind: "astronaut",
    bg: "#12212b",
    ring: "#38bdf8",
    accent: "#7dd3fc",
    primary: "#e2e8f0",
    secondary: "#0ea5e9",
  },
  {
    id: "bot",
    label: "Bot",
    kind: "robot",
    bg: "#112422",
    ring: "#2dd4bf",
    accent: "#5eead4",
    primary: "#14b8a6",
    secondary: "#0f172a",
  },
  {
    id: "fox",
    label: "Fox",
    kind: "fox",
    bg: "#261b12",
    ring: "#fb923c",
    accent: "#fdba74",
    primary: "#ea580c",
    secondary: "#fff7ed",
  },
  {
    id: "owl",
    label: "Owl",
    kind: "owl",
    bg: "#1c162b",
    ring: "#a78bfa",
    accent: "#fbbf24",
    primary: "#7c3aed",
    secondary: "#ede9fe",
  },
  {
    id: "cat",
    label: "Cat",
    kind: "cat",
    bg: "#271522",
    ring: "#f472b6",
    accent: "#f9a8d4",
    primary: "#ec4899",
    secondary: "#fdf2f8",
  },
  {
    id: "octo",
    label: "Octopus",
    kind: "octopus",
    bg: "#12241d",
    ring: "#34d399",
    accent: "#6ee7b7",
    primary: "#10b981",
    secondary: "#d1fae5",
  },
  {
    id: "wizard",
    label: "Wizard",
    kind: "wizard",
    bg: "#19172e",
    ring: "#818cf8",
    accent: "#fde047",
    primary: "#4f46e5",
    secondary: "#c7d2fe",
  },
  {
    id: "rocket",
    label: "Rocket",
    kind: "rocket",
    bg: "#271815",
    ring: "#f97316",
    accent: "#fde047",
    primary: "#f8fafc",
    secondary: "#ef4444",
  },
  {
    id: "compass",
    label: "Compass",
    kind: "compass",
    bg: "#252013",
    ring: "#f59e0b",
    accent: "#fcd34d",
    primary: "#f59e0b",
    secondary: "#ef4444",
  },
  {
    id: "bolt",
    label: "Spark",
    kind: "bolt",
    bg: "#272210",
    ring: "#eab308",
    accent: "#fef08a",
    primary: "#facc15",
    secondary: "#f97316",
  },
  {
    id: "crown",
    label: "Crown",
    kind: "crown",
    bg: "#261f12",
    ring: "#f59e0b",
    accent: "#fb7185",
    primary: "#fbbf24",
    secondary: "#f59e0b",
  },
  {
    id: "ghost",
    label: "Phantom",
    kind: "ghost",
    bg: "#1b1e28",
    ring: "#94a3b8",
    accent: "#38bdf8",
    primary: "#e2e8f0",
    secondary: "#1e293b",
  },
  {
    id: "parrot",
    label: "Parrot",
    kind: "parrot",
    bg: "#14241a",
    ring: "#4ade80",
    accent: "#fbbf24",
    primary: "#22c55e",
    secondary: "#ef4444",
  },
  {
    id: "whale",
    label: "Whale",
    kind: "whale",
    bg: "#121f2d",
    ring: "#60a5fa",
    accent: "#93c5fd",
    primary: "#3b82f6",
    secondary: "#dbeafe",
  },
];

const LEGACY_AVATAR_ALIASES: Record<string, string> = {
  mira: "astro",
  reid: "octo",
  sol: "rocket",
  wren: "cat",
  scout: "compass",
  quill: "fox",
  cipher: "bot",
  echo: "owl",
};

export interface EmojiAvatarItem {
  readonly emoji: string;
  readonly label: string;
  readonly keywords: string;
}

export interface EmojiAvatarGroup {
  readonly id: string;
  readonly label: string;
  readonly shortLabel: string;
  readonly items: readonly EmojiAvatarItem[];
}

export const EMOJI_AVATAR_GROUPS: readonly EmojiAvatarGroup[] = [
  {
    id: "leaders",
    label: "Leaders & Roles",
    shortLabel: "Leaders",
    items: [
      { emoji: "👑", label: "Crown", keywords: "king queen leader royal" },
      { emoji: "🧭", label: "Compass", keywords: "navigate guide direction" },
      { emoji: "⚓", label: "Anchor", keywords: "captain ship marine sea" },
      { emoji: "🏴‍☠️", label: "Pirate Flag", keywords: "pirate corsair skull captain" },
      { emoji: "🧙", label: "Wizard", keywords: "mage magic sorcerer" },
      { emoji: "🥷", label: "Ninja", keywords: "stealth covert ops" },
      { emoji: "🕵️", label: "Detective", keywords: "investigator audit scout" },
      { emoji: "👨‍🚀", label: "Astronaut", keywords: "space pilot mission" },
      { emoji: "🧑‍🚀", label: "Explorer", keywords: "astronaut crew orbit" },
      { emoji: "🤖", label: "Robot", keywords: "bot ai automaton agent" },
      { emoji: "🧠", label: "Brain", keywords: "think planner strategy" },
      { emoji: "🎩", label: "Top Hat", keywords: "chief executive lead" },
      { emoji: "🕶️", label: "Shades", keywords: "cool agent ops" },
    ],
  },
  {
    id: "engineering",
    label: "Engineering",
    shortLabel: "Engineering",
    items: [
      { emoji: "⚡", label: "Lightning", keywords: "bolt fast energy spark" },
      { emoji: "🔥", label: "Fire", keywords: "hot launch blaze" },
      { emoji: "🚀", label: "Rocket", keywords: "ship deploy launch" },
      { emoji: "⚙️", label: "Gear", keywords: "engine config system" },
      { emoji: "🛠️", label: "Tools", keywords: "build fix wrench hammer" },
      { emoji: "💻", label: "Laptop", keywords: "code dev programming" },
      { emoji: "🖥️", label: "Desktop", keywords: "terminal server monitor" },
      { emoji: "🔐", label: "Lock", keywords: "security auth crypto" },
      { emoji: "🧩", label: "Puzzle", keywords: "architecture module plugin" },
      { emoji: "📦", label: "Package", keywords: "release crate bundle" },
      { emoji: "🏗️", label: "Crane", keywords: "infra build construct" },
      { emoji: "📡", label: "Satellite Dish", keywords: "signal comms radio api" },
      { emoji: "🎯", label: "Target", keywords: "goal focus bullseye" },
      { emoji: "🛡️", label: "Shield", keywords: "defense guard blue team" },
      { emoji: "⚔️", label: "Crossed Swords", keywords: "red team battle arena" },
    ],
  },
  {
    id: "markets",
    label: "Markets & Ops",
    shortLabel: "Markets",
    items: [
      { emoji: "💎", label: "Diamond", keywords: "gem value quality" },
      { emoji: "🏆", label: "Trophy", keywords: "win champion prize" },
      { emoji: "📈", label: "Chart Up", keywords: "growth metrics stocks" },
      { emoji: "💹", label: "Market", keywords: "finance trading yen" },
      { emoji: "🏦", label: "Bank", keywords: "treasury vault finance" },
      { emoji: "🪙", label: "Coin", keywords: "budget cost token" },
      { emoji: "📊", label: "Bar Chart", keywords: "analytics report data" },
      { emoji: "💼", label: "Briefcase", keywords: "business work ops" },
      { emoji: "⚖️", label: "Scales", keywords: "balance policy review" },
      { emoji: "📣", label: "Megaphone", keywords: "launch announcement broadcast" },
    ],
  },
  {
    id: "animals",
    label: "Animals",
    shortLabel: "Animals",
    items: [
      { emoji: "🦁", label: "Lion", keywords: "king bold pride" },
      { emoji: "🐉", label: "Dragon", keywords: "myth fire power" },
      { emoji: "🦅", label: "Eagle", keywords: "hawk vision sharp" },
      { emoji: "🐺", label: "Wolf", keywords: "pack hunter alpha" },
      { emoji: "🦈", label: "Shark", keywords: "ocean fast apex" },
      { emoji: "🦊", label: "Fox", keywords: "clever quick agile" },
      { emoji: "🦉", label: "Owl", keywords: "wise night watch" },
      { emoji: "🐙", label: "Octopus", keywords: "multi parallel tentacles" },
      { emoji: "🦀", label: "Crab", keywords: "rust ferris systems" },
      { emoji: "🐝", label: "Bee", keywords: "worker hive swarm" },
      { emoji: "🦋", label: "Butterfly", keywords: "transform design polish" },
      { emoji: "🐢", label: "Turtle", keywords: "steady reliable shell" },
      { emoji: "🦄", label: "Unicorn", keywords: "magic rare startup" },
      { emoji: "👾", label: "Alien Invader", keywords: "arcade pixel game" },
      { emoji: "🐈‍⬛", label: "Black Cat", keywords: "cat feline stealth" },
      { emoji: "🦜", label: "Parrot", keywords: "captain ship bird" },
      { emoji: "🐳", label: "Whale", keywords: "ocean docker container" },
    ],
  },
  {
    id: "space",
    label: "Space & Science",
    shortLabel: "Space",
    items: [
      { emoji: "🛰️", label: "Satellite", keywords: "orbit relay telemetry" },
      { emoji: "🪐", label: "Ringed Planet", keywords: "saturn cosmos orbit" },
      { emoji: "🌌", label: "Galaxy", keywords: "milky way stars universe" },
      { emoji: "☄️", label: "Comet", keywords: "meteor streak fast" },
      { emoji: "🔭", label: "Telescope", keywords: "research observe explore" },
      { emoji: "🧪", label: "Test Tube", keywords: "lab qa experiment" },
      { emoji: "🧬", label: "DNA", keywords: "core genome evolve" },
      { emoji: "🔬", label: "Microscope", keywords: "inspect debug trace" },
      { emoji: "🧲", label: "Magnet", keywords: "pull attract focus" },
    ],
  },
  {
    id: "symbols",
    label: "Symbols",
    shortLabel: "Symbols",
    items: [
      { emoji: "🌟", label: "Glowing Star", keywords: "star bright featured" },
      { emoji: "✨", label: "Sparkles", keywords: "polish magic shine" },
      { emoji: "🌊", label: "Ocean Wave", keywords: "sea surf flow" },
      { emoji: "🌋", label: "Volcano", keywords: "eruption power forge" },
      { emoji: "🏔️", label: "Mountain", keywords: "peak summit climb" },
      { emoji: "☀️", label: "Sun", keywords: "daylight warm bright" },
      { emoji: "🌙", label: "Crescent Moon", keywords: "night watch quiet" },
      { emoji: "🍀", label: "Four Leaf Clover", keywords: "luck green fresh" },
      { emoji: "🔮", label: "Crystal Ball", keywords: "forecast predict vision" },
      { emoji: "🎭", label: "Masks", keywords: "persona role theater" },
    ],
  },
];

interface EmojiPalette {
  readonly ring: string;
  readonly darkBg: string;
  readonly lightBg: string;
}

const EMOJI_PALETTES: readonly EmojiPalette[] = [
  { ring: "#f0652f", darkBg: "#261914", lightBg: "#fff1eb" },
  { ring: "#3b9eff", darkBg: "#13212c", lightBg: "#edf6ff" },
  { ring: "#2dd4bf", darkBg: "#112422", lightBg: "#ecfdf8" },
  { ring: "#a78bfa", darkBg: "#1c162b", lightBg: "#f5f0ff" },
  { ring: "#f59e0b", darkBg: "#252013", lightBg: "#fffbeb" },
  { ring: "#f472b6", darkBg: "#271522", lightBg: "#fdf2f8" },
  { ring: "#34d399", darkBg: "#12241d", lightBg: "#ecfdf5" },
  { ring: "#60a5fa", darkBg: "#121f2d", lightBg: "#eff6ff" },
  { ring: "#fb923c", darkBg: "#261b12", lightBg: "#fff7ed" },
  { ring: "#818cf8", darkBg: "#19172e", lightBg: "#eef2ff" },
];

const EMOJI_PREFIX = "emoji:";
const KNOWN_ILLUSTRATED_IDS = new Set([
  ...AVATAR_OPTIONS.map((a) => a.id),
  ...Object.keys(LEGACY_AVATAR_ALIASES),
]);
const EMOJI_PICTOGRAPHIC_RE = /\p{Extended_Pictographic}/u;

export function extractEmojiGlyph(id: string | undefined): string | null {
  if (!id) {
    return null;
  }
  const trimmed = id.trim();
  if (!trimmed) {
    return null;
  }
  if (trimmed.startsWith(EMOJI_PREFIX)) {
    const rest = trimmed.slice(EMOJI_PREFIX.length).trim();
    return rest.length > 0 ? rest : null;
  }
  if (KNOWN_ILLUSTRATED_IDS.has(trimmed.toLowerCase())) {
    return null;
  }
  if (EMOJI_PICTOGRAPHIC_RE.test(trimmed)) {
    return trimmed;
  }
  return null;
}

export function isEmojiAvatar(id: string | undefined): boolean {
  return extractEmojiGlyph(id) !== null;
}

export function formatEmojiAvatarValue(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed.startsWith(EMOJI_PREFIX)) {
    const inner = trimmed.slice(EMOJI_PREFIX.length).trim();
    return inner ? `${EMOJI_PREFIX}${inner}` : "";
  }
  return trimmed ? `${EMOJI_PREFIX}${trimmed}` : "";
}

function pickEmojiPalette(glyph: string): EmojiPalette {
  let hash = 0;
  for (const ch of glyph) {
    hash = (hash * 31 + (ch.codePointAt(0) ?? 0)) % 9973;
  }
  return EMOJI_PALETTES[hash % EMOJI_PALETTES.length] ?? EMOJI_PALETTES[0]!;
}

function utf8ByteLength(value: string): number {
  return new TextEncoder().encode(value).length;
}

export function resolveAvatar(id: string | undefined): AvatarOption {
  const key = (id ?? "nova").trim().toLowerCase();
  const mapped = LEGACY_AVATAR_ALIASES[key] ?? key;
  const found = AVATAR_OPTIONS.find((a) => a.id === mapped);
  if (found) {
    return found;
  }
  const idx = key.split("").reduce((acc, ch) => acc + ch.charCodeAt(0), 0);
  return AVATAR_OPTIONS[idx % AVATAR_OPTIONS.length] ?? AVATAR_OPTIONS[0]!;
}

export function HelmroomLogo({ size = 28 }: { readonly size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 40 40"
      fill="none"
      aria-hidden="true"
      className="captain-logo-svg"
    >
      <rect x="2" y="2" width="36" height="36" rx="9" fill="#e85422" />
      <path
        d="M7.5 12.2V9.2C7.5 8.26 8.26 7.5 9.2 7.5H12.2"
        stroke="#14181f"
        strokeWidth="2.2"
        strokeLinecap="round"
      />
      <path
        d="M32.5 27.8V30.8C32.5 31.74 31.74 32.5 30.8 32.5H27.8"
        stroke="#14181f"
        strokeWidth="2.2"
        strokeLinecap="round"
      />
      <circle cx="20" cy="20" r="8.2" stroke="#ffffff" strokeWidth="2.6" />
      <line x1="20" y1="8.2" x2="20" y2="31.8" stroke="#ffffff" strokeWidth="2.4" strokeLinecap="round" />
      <line x1="9.8" y1="14.1" x2="30.2" y2="25.9" stroke="#ffffff" strokeWidth="2.4" strokeLinecap="round" />
      <line x1="30.2" y1="14.1" x2="9.8" y2="25.9" stroke="#ffffff" strokeWidth="2.4" strokeLinecap="round" />
      <circle cx="20" cy="20" r="3.6" fill="#14181f" />
      <circle cx="20" cy="20" r="1.4" fill="#ffffff" />
    </svg>
  );
}

export const CaptainLogo = HelmroomLogo;

function renderAvatarArtwork(opt: AvatarOption, isCaptain: boolean) {
  switch (opt.kind) {
    case "captain":
    case "navigator":
      return (
        <>
          <path d="M8 38C9 30.8 13.8 27.5 20 27.5C26.2 27.5 31 30.8 32 38" fill={opt.primary} />
          <circle cx="20" cy="21.5" r="6.6" fill={opt.secondary} />
          <circle cx="17.6" cy="21" r="1.1" fill="#14181f" />
          <circle cx="22.4" cy="21" r="1.1" fill="#14181f" />
          <path
            d="M18 24.2C19.2 25.1 20.8 25.1 22 24.2"
            stroke="#14181f"
            strokeWidth="1.3"
            strokeLinecap="round"
          />
          {isCaptain || opt.kind === "captain" ? (
            <>
              <path d="M11 14.8L20 9.6L29 14.8L27 17.8H13L11 14.8Z" fill={opt.primary} />
              <rect x="12.5" y="16.7" width="15" height="2" rx="1" fill="#111318" />
              <circle cx="20" cy="13.7" r="1.5" fill={opt.accent} />
            </>
          ) : (
            <>
              <path
                d="M13.2 17.8C13.6 13.6 16.5 11.6 20 11.6C23.5 11.6 26.4 13.6 26.8 17.8H13.2Z"
                fill={opt.primary}
              />
              <rect
                x="14.5"
                y="19.3"
                width="11"
                height="3.2"
                rx="1.6"
                fill={opt.accent}
                fillOpacity="0.38"
                stroke={opt.ring}
                strokeWidth="0.9"
              />
            </>
          )}
        </>
      );

    case "astronaut":
      return (
        <>
          <path d="M10 38C10.8 31.6 14.8 28.5 20 28.5C25.2 28.5 29.2 31.6 30 38" fill={opt.primary} />
          <rect x="15.5" y="30.5" width="9" height="4" rx="1.5" fill={opt.secondary} />
          <circle cx="20" cy="19.5" r="9.5" fill={opt.primary} />
          <rect x="13" y="14.5" width="14" height="9.2" rx="4.6" fill="#0f172a" />
          <path d="M15.8 16.8C17.2 15.8 19.6 15.6 21.8 16" stroke={opt.accent} strokeWidth="1.5" strokeLinecap="round" />
          <circle cx="17.2" cy="19.6" r="1.1" fill={opt.accent} />
          <circle cx="22.8" cy="19.6" r="1.1" fill={opt.accent} />
        </>
      );

    case "robot":
      return (
        <>
          <line x1="20" y1="8" x2="20" y2="12.5" stroke={opt.accent} strokeWidth="1.8" strokeLinecap="round" />
          <circle cx="20" cy="7.5" r="2" fill={opt.accent} />
          <rect x="10.5" y="12.5" width="19" height="16.5" rx="5.5" fill={opt.primary} />
          <rect x="13.5" y="16" width="13" height="7" rx="3" fill={opt.secondary} />
          <circle cx="17" cy="19.5" r="1.6" fill={opt.accent} />
          <circle cx="23" cy="19.5" r="1.6" fill={opt.accent} />
          <rect x="16" y="25.2" width="8" height="1.8" rx="0.9" fill={opt.secondary} />
          <rect x="7.5" y="17.5" width="2.5" height="6" rx="1.2" fill={opt.accent} />
          <rect x="30" y="17.5" width="2.5" height="6" rx="1.2" fill={opt.accent} />
        </>
      );

    case "fox":
      return (
        <>
          <path d="M10 10L16 15.5L11 21L10 10Z" fill={opt.primary} />
          <path d="M30 10L24 15.5L29 21L30 10Z" fill={opt.primary} />
          <path d="M11 19.5C11 14.5 15 13 20 13C25 13 29 14.5 29 19.5C29 25.5 24 30.5 20 31.5C16 30.5 11 25.5 11 19.5Z" fill={opt.primary} />
          <path d="M12.2 21.8L20 31.2L27.8 21.8L23.5 23.5L20 20.8L16.5 23.5L12.2 21.8Z" fill={opt.secondary} />
          <circle cx="16.5" cy="19.5" r="1.4" fill="#14181f" />
          <circle cx="23.5" cy="19.5" r="1.4" fill="#14181f" />
          <polygon points="20,25.5 18,23.2 22,23.2" fill="#14181f" />
        </>
      );

    case "owl":
      return (
        <>
          <path d="M11 13L15.5 15.5L12 19L11 13Z" fill={opt.primary} />
          <path d="M29 13L24.5 15.5L28 19L29 13Z" fill={opt.primary} />
          <ellipse cx="20" cy="22.5" rx="9.5" ry="10" fill={opt.primary} />
          <circle cx="16" cy="20" r="3.8" fill={opt.secondary} />
          <circle cx="24" cy="20" r="3.8" fill={opt.secondary} />
          <circle cx="16" cy="20" r="1.8" fill="#14181f" />
          <circle cx="24" cy="20" r="1.8" fill="#14181f" />
          <polygon points="20,25.5 17.8,22.2 22.2,22.2" fill={opt.accent} />
        </>
      );

    case "cat":
      return (
        <>
          <polygon points="11,10.5 17.5,14.5 12,20" fill={opt.primary} />
          <polygon points="29,10.5 22.5,14.5 28,20" fill={opt.primary} />
          <ellipse cx="20" cy="22.5" rx="9.2" ry="8.5" fill={opt.primary} />
          <circle cx="16.5" cy="21" r="1.5" fill="#14181f" />
          <circle cx="23.5" cy="21" r="1.5" fill="#14181f" />
          <polygon points="20,24.4 18.4,22.8 21.6,22.8" fill={opt.secondary} />
          <path d="M18 25.6C19 26.5 20 26.2 20 25.3C20 26.2 21 26.5 22 25.6" stroke={opt.secondary} strokeWidth="1.2" strokeLinecap="round" />
          <line x1="9" y1="22.5" x2="13.5" y2="23" stroke={opt.accent} strokeWidth="1.1" strokeLinecap="round" />
          <line x1="26.5" y1="23" x2="31" y2="22.5" stroke={opt.accent} strokeWidth="1.1" strokeLinecap="round" />
        </>
      );

    case "octopus":
      return (
        <>
          <circle cx="20" cy="17.5" r="8.5" fill={opt.primary} />
          <path d="M12.5 23.5C11 27.5 9.5 30 11.5 31.5" stroke={opt.primary} strokeWidth="3.2" strokeLinecap="round" />
          <path d="M16.8 24.5C16.2 28.5 15.8 31 17.2 32" stroke={opt.primary} strokeWidth="3.2" strokeLinecap="round" />
          <path d="M23.2 24.5C23.8 28.5 24.2 31 22.8 32" stroke={opt.primary} strokeWidth="3.2" strokeLinecap="round" />
          <path d="M27.5 23.5C29 27.5 30.5 30 28.5 31.5" stroke={opt.primary} strokeWidth="3.2" strokeLinecap="round" />
          <circle cx="16.8" cy="17.5" r="2.1" fill={opt.secondary} />
          <circle cx="23.2" cy="17.5" r="2.1" fill={opt.secondary} />
          <circle cx="17.1" cy="17.7" r="1" fill="#14181f" />
          <circle cx="23.5" cy="17.7" r="1" fill="#14181f" />
        </>
      );

    case "wizard":
      return (
        <>
          <path d="M20 6.5L28.5 22.5H11.5L20 6.5Z" fill={opt.primary} />
          <ellipse cx="20" cy="23.5" rx="12" ry="3.2" fill={opt.primary} stroke={opt.ring} strokeWidth="1" />
          <path d="M19.8 12.2L20.8 14.3L23.1 14.6L21.4 16.2L21.8 18.5L19.8 17.4L17.8 18.5L18.2 16.2L16.5 14.6L18.8 14.3L19.8 12.2Z" fill={opt.accent} />
          <circle cx="16.8" cy="29" r="1.4" fill={opt.accent} />
          <circle cx="23.2" cy="29" r="1.4" fill={opt.accent} />
        </>
      );

    case "rocket":
      return (
        <>
          <path d="M20 7.5C24.5 11.5 26 17.5 25.5 24.5H14.5C14 17.5 15.5 11.5 20 7.5Z" fill={opt.primary} />
          <path d="M14.5 20.5L9.5 26.5L14.8 25.5Z" fill={opt.secondary} />
          <path d="M25.5 20.5L30.5 26.5L25.2 25.5Z" fill={opt.secondary} />
          <circle cx="20" cy="17" r="3" fill="#0ea5e9" stroke="#1e293b" strokeWidth="1.2" />
          <path d="M17.2 25.5L20 32.5L22.8 25.5H17.2Z" fill={opt.accent} />
        </>
      );

    case "compass":
      return (
        <>
          <circle cx="20" cy="20" r="11" stroke={opt.primary} strokeWidth="2" fill="none" />
          <polygon points="20,10.5 23,20 20,21.5 17,20" fill={opt.secondary} />
          <polygon points="20,29.5 23,20 20,18.5 17,20" fill={opt.accent} />
          <circle cx="20" cy="20" r="2" fill="#14181f" />
        </>
      );

    case "bolt":
      return (
        <polygon
          points="22,7.5 11.5,21.5 19,21.5 17.2,32.5 28.5,18 20.8,18"
          fill={opt.primary}
          stroke={opt.accent}
          strokeWidth="1"
          strokeLinejoin="round"
        />
      );

    case "crown":
      return (
        <>
          <path
            d="M9.5 26.5L11.5 13.5L16.8 18.5L20 11.5L23.2 18.5L28.5 13.5L30.5 26.5H9.5Z"
            fill={opt.primary}
            stroke={opt.ring}
            strokeWidth="1"
            strokeLinejoin="round"
          />
          <rect x="10.5" y="27.5" width="19" height="3" rx="1.5" fill={opt.secondary} />
          <circle cx="20" cy="22" r="2" fill={opt.accent} />
        </>
      );

    case "ghost":
      return (
        <>
          <path
            d="M11.5 20.5C11.5 14 15.2 10 20 10C24.8 10 28.5 14 28.5 20.5V30.5L25.5 28L22.8 30.5L20 28L17.2 30.5L14.5 28L11.5 30.5V20.5Z"
            fill={opt.primary}
          />
          <circle cx="17" cy="19.5" r="1.8" fill={opt.secondary} />
          <circle cx="23" cy="19.5" r="1.8" fill={opt.secondary} />
          <circle cx="17.5" cy="19" r="0.6" fill={opt.accent} />
          <circle cx="23.5" cy="19" r="0.6" fill={opt.accent} />
        </>
      );

    case "parrot":
      return (
        <>
          <path d="M16 11C18 8.5 22 8.5 24 11.5" stroke={opt.secondary} strokeWidth="2.4" strokeLinecap="round" />
          <path d="M12.5 23C12.5 15.5 16 11.5 21 11.5C25.5 11.5 28 15 28 21.5V31.5H14.5C13.2 29 12.5 26.2 12.5 23Z" fill={opt.primary} />
          <path d="M24 18.5C27.5 18.5 29.5 20.5 28.5 24C26.5 23.5 24.8 22.8 24 21.5V18.5Z" fill={opt.accent} />
          <circle cx="21" cy="17.5" r="2.2" fill="#ffffff" />
          <circle cx="21.4" cy="17.5" r="1.1" fill="#14181f" />
          <path d="M14.5 23.5C16.5 22.5 19.2 23.8 19.5 28.5" stroke={opt.secondary} strokeWidth="2.4" strokeLinecap="round" />
        </>
      );

    case "whale":
      return (
        <>
          <path d="M19.5 13.5C19.5 10.5 17 9 15.5 10" stroke={opt.accent} strokeWidth="1.6" strokeLinecap="round" />
          <path d="M20.5 13.5C20.5 10.5 23 9 24.5 10" stroke={opt.accent} strokeWidth="1.6" strokeLinecap="round" />
          <path d="M9.5 24C9.5 17.5 14 14.5 20.5 14.5C26 14.5 29.5 18 29.5 23.5C29.5 27.5 26.5 29.5 20.5 29.5H13.5C10.8 29.5 9.5 27 9.5 24Z" fill={opt.primary} />
          <path d="M13 26.2H26.5C25.5 28.5 23 29.5 20.5 29.5H15C13.8 29.5 13.2 28 13 26.2Z" fill={opt.secondary} />
          <circle cx="24" cy="21" r="1.5" fill="#14181f" />
        </>
      );
  }
}

export function AvatarPortrait({
  avatarId,
  name,
  size = 30,
  isCaptain = false,
}: {
  readonly avatarId?: string;
  readonly name: string;
  readonly size?: number;
  readonly isCaptain?: boolean;
}) {
  const emoji = extractEmojiGlyph(avatarId);
  if (emoji) {
    const palette = pickEmojiPalette(emoji);
    const radius = Math.max(4, Math.round(size * 0.25));
    const fontSize = Math.max(9, Math.round(size * 0.56));
    const badgeStyle = {
      width: `${size}px`,
      height: `${size}px`,
      borderRadius: `${radius}px`,
      fontSize: `${fontSize}px`,
      "--emoji-ring": palette.ring,
      "--emoji-bg-dark": palette.darkBg,
      "--emoji-bg-light": palette.lightBg,
    } as CSSProperties;
    return (
      <span
        role="img"
        aria-label={name}
        className="avatar-svg avatar-emoji-badge"
        style={badgeStyle}
      >
        {emoji}
      </span>
    );
  }
  const opt = resolveAvatar(avatarId ?? name.toLowerCase());
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 40 40"
      fill="none"
      role="img"
      aria-label={name}
      className="avatar-svg"
    >
      <rect
        x="0.75"
        y="0.75"
        width="38.5"
        height="38.5"
        rx="10"
        fill={opt.bg}
        stroke={opt.ring}
        strokeWidth="1.5"
      />
      {renderAvatarArtwork(opt, isCaptain)}
    </svg>
  );
}

export function AvatarPicker({
  value,
  onChange,
  isCaptain = true,
}: {
  readonly value: string;
  readonly onChange: (nextValue: string) => void;
  readonly isCaptain?: boolean;
}) {
  const [tab, setTab] = useState<"emojis" | "illustrated">("emojis");
  const [search, setSearch] = useState("");
  const [activeGroup, setActiveGroup] = useState<string>("all");
  const [customEmoji, setCustomEmoji] = useState("");
  const [customErr, setCustomErr] = useState<string | null>(null);

  const selectedGlyph = extractEmojiGlyph(value);
  const selectedIllustratedId = selectedGlyph ? null : resolveAvatar(value).id;

  const filteredGroups = useMemo(() => {
    const q = search.trim().toLowerCase();
    return EMOJI_AVATAR_GROUPS.filter((g) => activeGroup === "all" || g.id === activeGroup)
      .map((g) => ({
        ...g,
        items: q
          ? g.items.filter(
              (item) =>
                item.emoji.includes(q) ||
                item.label.toLowerCase().includes(q) ||
                item.keywords.toLowerCase().includes(q) ||
                g.label.toLowerCase().includes(q),
            )
          : g.items,
      }))
      .filter((g) => g.items.length > 0);
  }, [activeGroup, search]);

  const customFormatted = formatEmojiAvatarValue(customEmoji);
  const customTooLong =
    customFormatted.length > 0 &&
    (Array.from(customFormatted).length > 32 || utf8ByteLength(customFormatted) > 64);

  function applyCustomEmoji() {
    const formatted = formatEmojiAvatarValue(customEmoji);
    if (!formatted) {
      return;
    }
    if (Array.from(formatted).length > 32 || utf8ByteLength(formatted) > 64) {
      setCustomErr("Custom emoji must be 32 characters or fewer.");
      return;
    }
    setCustomErr(null);
    onChange(formatted);
    setCustomEmoji("");
  }

  function handleCustomKeyDown(e: KeyboardEvent<HTMLInputElement>) {
    if (e.key === "Enter") {
      e.preventDefault();
      e.stopPropagation();
      applyCustomEmoji();
    }
  }

  return (
    <div className="avatar-picker-panel" data-testid="avatar-picker">
      <div className="avatar-picker-tabs" role="tablist" aria-label="Icon style">
        <button
          type="button"
          role="tab"
          aria-selected={tab === "emojis"}
          className={`avatar-picker-tab ${tab === "emojis" ? "avatar-picker-tab-active" : ""}`}
          onClick={() => setTab("emojis")}
        >
          Emojis
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === "illustrated"}
          className={`avatar-picker-tab ${tab === "illustrated" ? "avatar-picker-tab-active" : ""}`}
          onClick={() => setTab("illustrated")}
        >
          Illustrated
        </button>
      </div>

      {tab === "emojis" ? (
        <>
          <input
            type="search"
            aria-label="Search emojis"
            className="avatar-picker-search"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder="Search emojis (e.g. rocket, crab, crown)..."
          />

          <div className="avatar-picker-cats" role="group" aria-label="Emoji categories">
            <button
              type="button"
              className={`avatar-picker-cat ${activeGroup === "all" ? "avatar-picker-cat-active" : ""}`}
              onClick={() => setActiveGroup("all")}
            >
              All
            </button>
            {EMOJI_AVATAR_GROUPS.map((g) => (
              <button
                key={g.id}
                type="button"
                className={`avatar-picker-cat ${activeGroup === g.id ? "avatar-picker-cat-active" : ""}`}
                onClick={() => setActiveGroup(g.id)}
              >
                {g.shortLabel}
              </button>
            ))}
          </div>

          <div className="avatar-picker-emoji-scroll" role="listbox" aria-label="Emoji icons">
            {filteredGroups.length === 0 ? (
              <div className="avatar-picker-empty">
                No matching emoji. Paste any custom emoji below.
              </div>
            ) : (
              filteredGroups.map((group) => (
                <div key={group.id} className="avatar-picker-group">
                  <div className="avatar-picker-group-label">{group.label}</div>
                  <div className="avatar-picker-emoji-grid">
                    {group.items.map((item) => {
                      const encoded = formatEmojiAvatarValue(item.emoji);
                      const isSelected = selectedGlyph === item.emoji;
                      return (
                        <button
                          key={`${group.id}-${item.emoji}`}
                          type="button"
                          role="option"
                          aria-selected={isSelected}
                          aria-label={item.label}
                          title={item.label}
                          className={`avatar-emoji-pick ${isSelected ? "avatar-emoji-pick-active" : ""}`}
                          onClick={() => onChange(encoded)}
                        >
                          {item.emoji}
                        </button>
                      );
                    })}
                  </div>
                </div>
              ))
            )}
          </div>

          <div className="avatar-custom-bar">
            {customFormatted && !customTooLong && (
              <AvatarPortrait
                avatarId={customFormatted}
                name="Custom emoji preview"
                size={28}
                isCaptain={isCaptain}
              />
            )}
            <input
              type="text"
              aria-label="Custom emoji"
              className="avatar-custom-input"
              value={customEmoji}
              onChange={(e) => {
                setCustomEmoji(e.target.value);
                setCustomErr(null);
              }}
              onKeyDown={handleCustomKeyDown}
              placeholder="Custom emoji (paste or type any)..."
            />
            <button
              type="button"
              className="avatar-custom-apply"
              disabled={!customFormatted || customTooLong}
              onClick={applyCustomEmoji}
            >
              Use
            </button>
          </div>
          {(customErr || customTooLong) && (
            <div className="avatar-custom-hint">
              {customErr ?? "Custom emoji must be 32 characters or fewer."}
            </div>
          )}
        </>
      ) : (
        <div
          className="avatar-picker-illustrated-grid"
          role="listbox"
          aria-label="Illustrated avatars"
        >
          {AVATAR_OPTIONS.map((opt) => {
            const isSelected = selectedIllustratedId === opt.id;
            return (
              <button
                key={opt.id}
                type="button"
                role="option"
                aria-selected={isSelected}
                className={`avatar-illustrated-pick ${isSelected ? "avatar-illustrated-pick-active" : ""}`}
                onClick={() => onChange(opt.id)}
                title={opt.label}
              >
                <AvatarPortrait
                  avatarId={opt.id}
                  name={opt.label}
                  size={32}
                  isCaptain={isCaptain}
                />
                <span className="avatar-illustrated-label">{opt.label}</span>
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}

export function EditPencilIcon({ size = 12 }: { readonly size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      aria-hidden="true"
    >
      <path
        d="M11.6 2.4a1.6 1.6 0 0 1 2.26 2.26l-7.5 7.5-3.11.85.85-3.11 7.5-7.5Z"
        stroke="currentColor"
        strokeWidth="1.4"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        d="M9.9 4.1l2 2"
        stroke="currentColor"
        strokeWidth="1.4"
        strokeLinecap="round"
      />
    </svg>
  );
}

export function PanelLeftIcon({ size = 15 }: { readonly size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      aria-hidden="true"
    >
      <rect
        x="1.75"
        y="2.5"
        width="12.5"
        height="11"
        rx="2"
        stroke="currentColor"
        strokeWidth="1.35"
      />
      <line x1="6" y1="2.75" x2="6" y2="13.25" stroke="currentColor" strokeWidth="1.35" />
    </svg>
  );
}

export function PanelRightIcon({ size = 15 }: { readonly size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      aria-hidden="true"
    >
      <rect
        x="1.75"
        y="2.5"
        width="12.5"
        height="11"
        rx="2"
        stroke="currentColor"
        strokeWidth="1.35"
      />
      <line x1="10" y1="2.75" x2="10" y2="13.25" stroke="currentColor" strokeWidth="1.35" />
    </svg>
  );
}
