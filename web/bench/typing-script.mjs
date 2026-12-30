// why: both typing benchmarks, Chrome and WebKitGTK, must press the same keys against the same event storm to be comparable

/** The keystrokes of one run: bursts of typing, new lines that grow the box, and backspacing that shrinks it. */
export function typingScript() {
  const steps = [];
  const type = (text) => {
    for (const ch of text) {
      steps.push(ch === "\n" ? { newline: true } : { ch });
    }
  };
  const erase = (count) => {
    for (let i = 0; i < count; i += 1) {
      steps.push({ backspace: true });
    }
  };
  type("the quick brown fox jumps over the lazy dog while the fleet reports in");
  erase(24);
  type("and keeps going\nonto a second line of the draft\nthen a third one");
  erase(40);
  type("now the box has to shrink and grow again\n\nwith an empty line");
  erase(52);
  type("a last burst of words before the send");
  erase(30);
  return steps;
}

export function expectedDraft(steps) {
  let text = "";
  for (const step of steps) {
    if (step.backspace) {
      text = text.slice(0, -1);
    } else {
      text += step.newline ? "\n" : step.ch;
    }
  }
  return text;
}

/**
 * The live-event storm of one scenario: status reports from the open Captain, some of its crew and
 * every other Captain, with crew state changes for `workerMissions` only.
 * `mix` and `phases` replace the usual blend of events and the usual three busy phases.
 */
export function stormConfig(fleet, workerMissions, { durationMs, eventsPerSec, mix, phases }) {
  return {
    agents: [
      { mission_id: fleet.heavy.id, worker_id: null },
      ...fleet.heavyWorkerIds.slice(0, 14).map((id) => ({ mission_id: fleet.heavy.id, worker_id: id })),
      ...fleet.missions.slice(1).map((m) => ({ mission_id: m.id, worker_id: null })),
    ],
    missions: fleet.missions.map((m) => m.id),
    workerIds: fleet.heavyWorkerIds,
    workerMissions: workerMissions.map((m) => ({
      mission_id: m.id,
      worker_ids: fleet.workerIdsByMission[m.id] ?? [],
    })),
    startedAt: Math.floor(Date.now() / 1000) - 30,
    mix: mix ?? { agentState: 86, chat: 4, worker: 10 },
    ...(phases ? { phases } : {}),
    durationMs,
    eventsPerSec,
  };
}
