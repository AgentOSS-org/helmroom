import {
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type CSSProperties,
  type KeyboardEvent,
} from "react";
import {
  HUB_PLATES,
  PLATE_COLORS,
  formatPlateAvatar,
  isPlateAvatar,
  moveGridFocus,
  parsePlateAvatar,
  searchPlates,
  type HubPlate,
  type PlateColor,
  type PlateColorId,
  type PlateId,
} from "../lib/hubPlates";
import { PLATE_IMAGE_MAX_SIZE, PLATE_TICKS, plateImages, plateInk } from "../lib/plateImages";
import "../styles/captain-edit.css";

/** Every built-in icon, for callers that pick one at random. */
export const AVATAR_OPTIONS: readonly HubPlate[] = HUB_PLATES;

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
  if (isPlateAvatar(trimmed)) {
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

/** Below this the corner ticks blur into the tile. */
const TICKS_MIN_SIZE = 28;

function HubPlateArt({
  plate,
  color,
  ticks,
}: {
  readonly plate: HubPlate;
  readonly color: PlateColor;
  readonly ticks: boolean;
}) {
  const [hubX, hubY] = plate.hub;
  return (
    <>
      <rect x="2" y="2" width="36" height="36" rx="9" fill={color.tile} />
      {color.edge && (
        <rect x="2.5" y="2.5" width="35" height="35" rx="8.5" stroke={color.edge} />
      )}
      {ticks && (
        <path
          d={PLATE_TICKS}
          stroke={color.tick}
          strokeWidth="1.8"
          strokeLinecap="round"
        />
      )}
      <g strokeLinecap="round" strokeLinejoin="round">
        {plate.art.map((shape, i) => {
          const paint = plateInk(shape.ink, color);
          return (
            <path
              key={i}
              d={shape.d}
              fill={shape.line ? "none" : paint}
              stroke={shape.pen > 0 ? paint : "none"}
              strokeWidth={shape.pen}
            />
          );
        })}
      </g>
      <circle cx={hubX} cy={hubY} r="3.6" fill={color.hub} />
      <circle cx={hubX} cy={hubY} r="1.4" fill={color.hubDot} />
    </>
  );
}

/** A built-in icon: drawn on the page at first, and shown as a picture from the moment that is ready. */
function PlatePortrait({
  avatarId,
  name,
  size,
  isCaptain,
  scaled,
}: {
  readonly avatarId: string;
  readonly name: string;
  readonly size: number;
  readonly isCaptain: boolean;
  readonly scaled: boolean;
}) {
  // why: the ticks come from the logo and mark command, so a Captain wears them and a crewmate does not
  const ticks = isCaptain && size >= TICKS_MIN_SIZE;
  const look = useMemo(() => ({ ...parsePlateAvatar(avatarId), size, ticks }), [avatarId, size, ticks]);
  const asPicture = !scaled && size <= PLATE_IMAGE_MAX_SIZE;
  const url = useSyncExternalStore(
    plateImages.subscribe,
    () => (asPicture ? plateImages.get(look) : null),
    () => null,
  );
  const missing = asPicture && url === null;
  useEffect(() => {
    if (missing) {
      plateImages.want(look);
    }
  }, [missing, look]);
  if (url !== null) {
    return (
      <img
        src={url}
        width={size}
        height={size}
        alt={name}
        decoding="sync"
        draggable={false}
        className="avatar-svg"
      />
    );
  }
  return (
    <svg
      width={size}
      height={size}
      viewBox="2 2 36 36"
      fill="none"
      role="img"
      aria-label={name}
      className="avatar-svg"
    >
      <HubPlateArt plate={look.plate} color={look.color} ticks={ticks} />
    </svg>
  );
}

export function AvatarPortrait({
  avatarId,
  name,
  size = 30,
  isCaptain = false,
  scaled = false,
}: {
  readonly avatarId?: string;
  readonly name: string;
  readonly size?: number;
  readonly isCaptain?: boolean;
  /** True where the page can be zoomed around the icon, which only a drawing survives without a blur. */
  readonly scaled?: boolean;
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
  return (
    <PlatePortrait
      avatarId={avatarId ?? name}
      name={name}
      size={size}
      isCaptain={isCaptain}
      scaled={scaled}
    />
  );
}

const PLATE_COLUMNS = 10;

/** Moves focus between the buttons inside a group, which share a single Tab stop. */
function focusByArrow(
  e: KeyboardEvent<HTMLElement>,
  sections: readonly number[],
  columns: number,
): void {
  const buttons = [...e.currentTarget.querySelectorAll<HTMLButtonElement>("button")];
  const from = buttons.findIndex((b) => b === e.target);
  if (from === -1) {
    return;
  }
  const to = moveGridFocus(sections, columns, from, e.key);
  if (to !== null) {
    e.preventDefault();
    buttons[to]?.focus();
  }
}

function PlatePicker({
  value,
  onChange,
  isCaptain,
}: {
  readonly value: string;
  readonly onChange: (nextValue: string) => void;
  readonly isCaptain: boolean;
}) {
  const parsed = isEmojiAvatar(value) ? null : parsePlateAvatar(value);
  const selected = parsed?.plate ?? null;
  const stored = parsed?.override ?? null;
  const [search, setSearch] = useState("");
  const [chosenPaint, setChosenPaint] = useState<PlateColorId | null>(stored);
  const [iconStop, setIconStop] = useState<string | null>(null);
  const [colorStop, setColorStop] = useState<string | null>(null);
  const gridRef = useRef<HTMLDivElement>(null);

  // why: an icon from a lower row would otherwise open out of sight; only the grid scrolls, never the dialog around it
  useLayoutEffect(() => {
    const grid = gridRef.current;
    const current = grid?.querySelector('[aria-pressed="true"]')?.closest(".avatar-picker-group");
    if (grid && current) {
      grid.scrollTop += current.getBoundingClientRect().top - grid.getBoundingClientRect().top;
    }
  }, []);

  // why: an icon already in the chosen color is stored without it, so the choice is remembered here and holds for the
  // next icon; if the value was changed from outside, that wins
  const paint =
    selected && formatPlateAvatar(selected.id, chosenPaint) !== formatPlateAvatar(selected.id, stored)
      ? stored
      : chosenPaint;
  const categories = useMemo(() => searchPlates(search), [search]);
  const shown = categories.flatMap((c) => c.icons);
  const gridStop =
    shown.find((p) => p.id === iconStop) ?? shown.find((p) => p.id === selected?.id) ?? shown[0];
  const swatchStop = colorStop ?? paint ?? "default";
  const paintLabel = PLATE_COLORS.find((c) => c.id === paint)?.label ?? "Default color";

  function choosePaint(next: PlateColorId | null) {
    setChosenPaint(next);
    if (selected) {
      onChange(formatPlateAvatar(selected.id, next));
    }
  }

  function chooseIcon(id: PlateId) {
    setChosenPaint(paint);
    onChange(formatPlateAvatar(id, paint));
  }

  function handleSearchKeyDown(e: KeyboardEvent<HTMLInputElement>) {
    if (e.key === "Enter") {
      // why: Enter in a form field would otherwise save the whole Captain
      e.preventDefault();
      const first = shown[0];
      if (search.trim() && first) {
        chooseIcon(first.id);
      }
    }
  }

  return (
    <>
      <div className="plate-picker-now">
        {selected ? (
          <span className="plate-picker-name">
            <strong>{selected.label}</strong> {selected.role}
          </span>
        ) : (
          <span className="plate-picker-name">Choose an icon</span>
        )}
        <span>{paintLabel}</span>
      </div>

      <div
        className="plate-swatches"
        role="group"
        aria-label="Icon color"
        onKeyDown={(e) => focusByArrow(e, [PLATE_COLORS.length + 1], PLATE_COLORS.length + 1)}
      >
        <button
          type="button"
          className="plate-swatch-default"
          aria-pressed={paint === null}
          tabIndex={swatchStop === "default" ? 0 : -1}
          title="Each icon in its own color"
          onFocus={() => setColorStop("default")}
          onClick={() => choosePaint(null)}
        >
          Default
        </button>
        {PLATE_COLORS.map((c) => {
          const isOwn = selected?.color === c.id;
          return (
            <button
              key={c.id}
              type="button"
              className="plate-swatch"
              style={{ background: c.tile, color: c.figure }}
              aria-pressed={paint === c.id}
              aria-label={isOwn ? `${c.label}, default for ${selected.label}` : c.label}
              tabIndex={swatchStop === c.id ? 0 : -1}
              title={c.label}
              onFocus={() => setColorStop(c.id)}
              onClick={() => choosePaint(c.id)}
            >
              {paint === c.id ? (
                <svg width="12" height="12" viewBox="0 0 12 12" fill="none" aria-hidden="true">
                  <path
                    d="M2.5 6.4L5 8.8L9.5 3.6"
                    stroke="currentColor"
                    strokeWidth="2"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                  />
                </svg>
              ) : (
                isOwn && <span className="plate-swatch-own" aria-hidden="true" />
              )}
            </button>
          );
        })}
      </div>

      <input
        type="search"
        aria-label="Search icons"
        className="avatar-picker-search"
        value={search}
        onChange={(e) => setSearch(e.target.value)}
        onKeyDown={handleSearchKeyDown}
        placeholder={`Search ${HUB_PLATES.length} icons (e.g. security, release, whale)`}
      />

      <div
        ref={gridRef}
        className="plate-grid-scroll"
        role="group"
        aria-label="Icons"
        onKeyDown={(e) =>
          focusByArrow(
            e,
            categories.map((c) => c.icons.length),
            PLATE_COLUMNS,
          )
        }
      >
        {categories.map((c) => (
          <div key={c.label} className="avatar-picker-group" role="group" aria-label={c.label}>
            <div className="plate-grid-label" aria-hidden="true">
              {c.label}
            </div>
            <div className="plate-grid">
              {c.icons.map((p) => (
                <button
                  key={p.id}
                  type="button"
                  className="plate-pick"
                  aria-pressed={p.id === selected?.id}
                  aria-label={`${p.label}. ${p.role}`}
                  title={`${p.label}: ${p.role}`}
                  tabIndex={p.id === gridStop?.id ? 0 : -1}
                  onFocus={() => setIconStop(p.id)}
                  onClick={() => chooseIcon(p.id)}
                >
                  <AvatarPortrait
                    avatarId={formatPlateAvatar(p.id, paint)}
                    name={p.label}
                    size={28}
                    isCaptain={isCaptain}
                  />
                </button>
              ))}
            </div>
          </div>
        ))}
        {categories.length === 0 && (
          <div className="avatar-picker-empty">
            No icon matches “{search.trim()}”. Try a job, such as security or docs.
          </div>
        )}
      </div>
    </>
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
  const [tab, setTab] = useState<"icons" | "emojis">(isEmojiAvatar(value) ? "emojis" : "icons");
  const [search, setSearch] = useState("");
  const [activeGroup, setActiveGroup] = useState<string>("all");
  const [customEmoji, setCustomEmoji] = useState("");
  const [customErr, setCustomErr] = useState<string | null>(null);

  const selectedGlyph = extractEmojiGlyph(value);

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

  function handleTabKeyDown(e: KeyboardEvent<HTMLElement>) {
    if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
      e.preventDefault();
      const next = tab === "icons" ? "emojis" : "icons";
      setTab(next);
      e.currentTarget.querySelectorAll("button")[next === "icons" ? 0 : 1]?.focus();
    }
  }

  function handleEmojiSearchKeyDown(e: KeyboardEvent<HTMLInputElement>) {
    if (e.key === "Enter") {
      e.preventDefault();
      const first = filteredGroups[0]?.items[0];
      if (search.trim() && first) {
        onChange(formatEmojiAvatarValue(first.emoji));
      }
    }
  }

  return (
    <div className="avatar-picker-panel" data-testid="avatar-picker">
      <div
        className="avatar-picker-tabs"
        role="tablist"
        aria-label="Icon style"
        onKeyDown={handleTabKeyDown}
      >
        {(["icons", "emojis"] as const).map((id) => (
          <button
            key={id}
            type="button"
            role="tab"
            aria-selected={tab === id}
            tabIndex={tab === id ? 0 : -1}
            className={`avatar-picker-tab ${tab === id ? "avatar-picker-tab-active" : ""}`}
            onClick={() => setTab(id)}
          >
            {id === "icons" ? "Icons" : "Emojis"}
          </button>
        ))}
      </div>

      {tab === "emojis" ? (
        <>
          <input
            type="search"
            aria-label="Search emojis"
            className="avatar-picker-search"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            onKeyDown={handleEmojiSearchKeyDown}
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
        <PlatePicker value={value} onChange={onChange} isCaptain={isCaptain} />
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
