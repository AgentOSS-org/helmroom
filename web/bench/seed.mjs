// why: fills a simulated daemon with a heavy fleet through its public HTTP API, so every run measures the same data

/** Small seeded generator so every run produces identical names and message text. */
function makeRng(seed) {
  let s = seed >>> 0;
  return () => {
    s = (s + 0x6d2b79f5) >>> 0;
    let t = s;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const WORDS =
  "fleet captain crewmate latency render batch queue stream token window scroll anchor cache merge review deploy branch commit daemon socket event frame parse markdown table column worker mission prompt reply context budget".split(
    " ",
  );
const AVATARS = ["nova", "atlas", "scout", "quill", "cipher", "echo", "wren"];

function sentence(rng, words) {
  const out = [];
  for (let i = 0; i < words; i += 1) {
    out.push(WORDS[Math.floor(rng() * WORDS.length)]);
  }
  return out.join(" ");
}

/** Builds Markdown of roughly `targetBytes` that mixes every block kind the chat renders. */
export function buildMarkdown(rng, targetBytes) {
  const parts = [];
  let size = 0;
  let section = 0;
  while (size < targetBytes) {
    section += 1;
    const block = [
      `## Section ${section}: ${sentence(rng, 5)}`,
      "",
      `${sentence(rng, 28)} with \`inline_code_${section}\` and **bold ${sentence(rng, 2)}** plus *emphasis* and a [link](https://example.com/doc/${section}).`,
      "",
      ...Array.from({ length: 6 }, (_, i) => `- item ${i + 1}: ${sentence(rng, 10)} \`flag-${i}\``),
      "",
      "| Agent | Phase | Tokens | Notes |",
      "| :--- | :---: | ---: | :--- |",
      ...Array.from(
        { length: 8 },
        (_, i) =>
          `| agent-${section}-${i} | ${i % 2 === 0 ? "thinking" : "tool"} | ${Math.floor(rng() * 90000)} | ${sentence(rng, 9)} |`,
      ),
      "",
      "```ts",
      ...Array.from(
        { length: 14 },
        (_, i) => `export const value${section}_${i} = compute(${i}, "${sentence(rng, 4)}");`,
      ),
      "```",
      "",
      `> ${sentence(rng, 18)}`,
      "",
      ...Array.from({ length: 4 }, (_, i) => `${i + 1}. ${sentence(rng, 12)}`),
      "",
    ].join("\n");
    parts.push(block);
    size += block.length + 1;
  }
  return parts.join("\n");
}

async function api(baseUrl, method, path, body) {
  const res = await fetch(`${baseUrl}${path}`, {
    method,
    headers: { "X-Helmroom-Protocol": "1", "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await res.text();
  if (!res.ok) {
    throw new Error(`${method} ${path} failed with ${res.status}: ${text.slice(0, 300)}`);
  }
  return text.length > 0 ? JSON.parse(text) : null;
}

async function inBatches(items, size, fn) {
  const out = [];
  for (let i = 0; i < items.length; i += size) {
    out.push(...(await Promise.all(items.slice(i, i + size).map(fn))));
  }
  return out;
}

export function sendChat(baseUrl, missionId, body, targetWorkerId = null) {
  return api(baseUrl, "POST", "/v1/chat", {
    mission_id: missionId,
    target_worker_id: targetWorkerId,
    body,
  });
}

/**
 * Creates `captains` Captains and at least `workers` crewmates, one heavy room holding
 * `heavyMessages` messages (several of them large Markdown), and a few messages elsewhere.
 */
export async function seedFleet(baseUrl, opts = {}) {
  const captains = opts.captains ?? 25;
  const workerTarget = opts.workers ?? 520;
  const heavyMessages = opts.heavyMessages ?? 230;
  const largeBytes = opts.largeBytes ?? [220_000, 260_000, 240_000, 1_000_000];
  const titleWords = opts.titleWords ?? 5;
  const rng = makeRng(0x5eed);

  const missions = [];
  for (let i = 0; i < captains; i += 1) {
    const name = `Cap${String(i + 1).padStart(2, "0")}`;
    missions.push(
      await api(baseUrl, "POST", "/v1/missions", {
        captain_name: name,
        captain_avatar: AVATARS[i % AVATARS.length],
        project_id: null,
        title: `${name} ${sentence(rng, 3)}`,
        goal: sentence(rng, 12),
        captain_provider: "claude",
        captain_model: null,
        captain_reasoning: null,
        repo_path: "",
        target_branch: "",
      }),
    );
  }
  const heavy = missions[0];

  // why: the heavy Captain gets a deep, wide crew so the right rail and sidebar counts are exercised at scale
  const heavyCrew = Math.min(140, Math.floor(workerTarget / 4));
  const perLight = Math.ceil((workerTarget - heavyCrew) / Math.max(1, captains - 1));
  const workers = [];
  for (const [idx, mission] of missions.entries()) {
    const count = idx === 0 ? heavyCrew : perLight;
    const roots = Math.max(1, Math.ceil(count / 5));
    const spawn = (n, parent) =>
      api(baseUrl, "POST", "/v1/workers", {
        mission_id: mission.id,
        parent_worker_id: parent,
        name: `${mission.captain_name}-W${String(n + 1).padStart(3, "0")}`,
        avatar: AVATARS[n % AVATARS.length],
        title: sentence(rng, titleWords),
        prompt: sentence(rng, 60),
      });
    const top = await inBatches(
      Array.from({ length: roots }, (_, n) => n),
      8,
      (n) => spawn(n, null),
    );
    workers.push(...top);
    let made = top.length;
    let parents = top;
    while (made < count && parents.length > 0) {
      const jobs = [];
      for (const parent of parents) {
        for (let c = 0; c < 2 && made + jobs.length < count; c += 1) {
          jobs.push({ n: made + jobs.length, parent: parent.id });
        }
      }
      const next = await inBatches(jobs, 8, (job) => spawn(job.n, job.parent));
      workers.push(...next);
      made += next.length;
      parents = next;
    }
  }

  // why: a share of stopped crewmates fills the "Past crew" sections that large fleets always have
  const toStop = workers.filter((_, i) => i % 9 === 4);
  await inBatches(toStop, 8, (w) =>
    api(baseUrl, "POST", `/v1/workers/${encodeURIComponent(w.id)}/stop`).catch(() => null),
  );

  for (let i = 0; i < heavyMessages; i += 1) {
    await sendChat(baseUrl, heavy.id, `Status ${i + 1}: ${sentence(rng, 16)} \`step-${i}\``);
  }
  for (const bytes of largeBytes) {
    await sendChat(baseUrl, heavy.id, buildMarkdown(rng, bytes));
    await sendChat(baseUrl, heavy.id, `Follow-up after a large report: ${sentence(rng, 12)}`);
  }
  for (const mission of missions.slice(1)) {
    for (let i = 0; i < 6; i += 1) {
      await sendChat(baseUrl, mission.id, `Note ${i + 1} for ${mission.captain_name}: ${sentence(rng, 14)}`);
    }
  }

  return {
    missions: missions.map((m) => ({ id: m.id, name: m.captain_name })),
    heavy: { id: heavy.id, name: heavy.captain_name },
    heavyWorkerIds: workers.filter((w) => w.mission_id === heavy.id).map((w) => w.id),
    workerIdsByMission: Object.fromEntries(
      missions.map((m) => [m.id, workers.filter((w) => w.mission_id === m.id).map((w) => w.id)]),
    ),
    stoppedWorkerIds: toStop.map((w) => w.id),
    workerCount: workers.length,
    stoppedCount: toStop.length,
  };
}
