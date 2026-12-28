/** Chat timestamps: one date formatter is built per style and reused, because building one costs far more than formatting with it. */

const FORMATTER_TTL_MS = 60_000;

interface FormatterEntry {
  readonly formatter: Intl.DateTimeFormat;
  readonly builtAtMs: number;
}

const CLOCK_TIME: Intl.DateTimeFormatOptions = { hour: "numeric", minute: "2-digit" };

const FULL_DATE_TIME: Intl.DateTimeFormatOptions = {
  year: "numeric",
  month: "short",
  day: "numeric",
  hour: "numeric",
  minute: "2-digit",
  second: "2-digit",
};

const formatters = new Map<Intl.DateTimeFormatOptions, FormatterEntry>();

function formatterFor(options: Intl.DateTimeFormatOptions, nowMs: number): Intl.DateTimeFormat {
  const hit = formatters.get(options);
  // why: rebuild every minute so a system time zone or language change shows up without reloading the app
  if (hit && nowMs >= hit.builtAtMs && nowMs - hit.builtAtMs < FORMATTER_TTL_MS) {
    return hit.formatter;
  }
  const formatter = new Intl.DateTimeFormat([], options);
  formatters.set(options, { formatter, builtAtMs: nowMs });
  return formatter;
}

function formatUnixSecs(
  unixSecs: number,
  options: Intl.DateTimeFormatOptions,
  nowMs: number,
): string {
  if (!unixSecs || unixSecs <= 0) {
    return "";
  }
  const date = new Date(unixSecs * 1000);
  // why: a date formatter throws on an out-of-range date, and a blank label is better than a broken message row
  if (Number.isNaN(date.getTime())) {
    return "";
  }
  return formatterFor(options, nowMs).format(date);
}

/** Short clock time such as "3:07 PM"; empty for a missing or impossible timestamp. */
export function formatClockTime(unixSecs: number, nowMs: number = Date.now()): string {
  return formatUnixSecs(unixSecs, CLOCK_TIME, nowMs);
}

/** Full date and time to the second, for hover titles; empty for a missing or impossible timestamp. */
export function formatFullDateTime(unixSecs: number, nowMs: number = Date.now()): string {
  return formatUnixSecs(unixSecs, FULL_DATE_TIME, nowMs);
}
