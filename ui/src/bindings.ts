import type { KeyBinding, SetKeyBindings } from "@contract";

import { commandSpec, commandSpecs, isStaticCommandId, shortcutActs, type StaticCommandId } from "./commands";
import { formatChord, type Platform } from "./keymap";

export type Bindings = ReadonlyMap<StaticCommandId, string>;

export function effectiveBindings(overrides: KeyBinding[]): Map<StaticCommandId, string> {
  const overridden = new Map<string, string | null>();
  for (const binding of overrides) {
    if (isStaticCommandId(binding.command)) {
      overridden.set(binding.command, binding.keys ?? null);
    }
  }
  const result = new Map<StaticCommandId, string>();
  const taken = new Set<string>();
  const claim = (id: StaticCommandId, keys: string | null | undefined) => {
    if (keys && !taken.has(keys) && !result.has(id)) {
      result.set(id, keys);
      taken.add(keys);
    }
  };
  for (const spec of commandSpecs) {
    claim(spec.id, overridden.get(spec.id));
  }
  for (const spec of commandSpecs) {
    if (!overridden.has(spec.id)) {
      claim(spec.id, spec.defaultKeys);
    }
  }
  return result;
}

export function commandForChord(bindings: Bindings, chord: string): StaticCommandId | null {
  for (const [id, keys] of bindings) {
    if (keys === chord) {
      return id;
    }
  }
  return null;
}

export interface BindingPlan {
  change: SetKeyBindings;
  conflict: StaticCommandId | null;
}

function holderOf(bindings: Bindings, chord: string | null, except: StaticCommandId): StaticCommandId | null {
  if (chord === null) {
    return null;
  }
  const holder = commandForChord(bindings, chord);
  return holder === except ? null : holder;
}

export function planBind(bindings: Bindings, id: StaticCommandId, chord: string): BindingPlan {
  const conflict = holderOf(bindings, chord, id);
  const released: KeyBinding[] = conflict ? [{ command: conflict, keys: null }] : [];
  if (commandSpec(id)?.defaultKeys === chord) {
    return { change: { bindings: released, reset: [id] }, conflict };
  }
  return { change: { bindings: [...released, { command: id, keys: chord }], reset: [] }, conflict };
}

export function planClear(id: StaticCommandId): BindingPlan {
  if (commandSpec(id)?.defaultKeys === null) {
    return { change: { bindings: [], reset: [id] }, conflict: null };
  }
  return { change: { bindings: [{ command: id, keys: null }], reset: [] }, conflict: null };
}

export function planReset(bindings: Bindings, id: StaticCommandId): BindingPlan {
  const conflict = holderOf(bindings, commandSpec(id)?.defaultKeys ?? null, id);
  return {
    change: { bindings: conflict ? [{ command: conflict, keys: null }] : [], reset: [id] },
    conflict,
  };
}

export function planResetAll(overrides: KeyBinding[]): BindingPlan {
  return { change: { bindings: [], reset: overrides.map((binding) => binding.command) }, conflict: null };
}

export function isChanged(overrides: KeyBinding[], id: StaticCommandId): boolean {
  return overrides.some((binding) => binding.command === id);
}

function nextDigitChord(chord: string): string | null {
  const digit = /^(.*\+)([0-8])$/.exec(chord);
  return digit ? `${digit[1]}${Number(digit[2]) + 1}` : null;
}

export function typingSentence(bindings: Bindings, platform: Platform): string {
  const chords = commandSpecs
    .filter((spec) => shortcutActs(spec.id, { typing: true, searchOpen: false }))
    .flatMap((spec) => bindings.get(spec.id) ?? []);
  const runs: string[][] = [];
  for (const chord of chords) {
    const run = runs.at(-1);
    if (run && nextDigitChord(run[run.length - 1]) === chord) {
      run.push(chord);
    } else {
      runs.push([chord]);
    }
  }
  const names = runs.flatMap((run) => {
    const shown = run.map((chord) => formatChord(chord, platform));
    return shown.length > 2 ? [`${shown[0]} to ${shown[shown.length - 1]}`] : shown;
  });
  if (names.length === 0) {
    return "While you type in a text field, no shortcuts work.";
  }
  const list = names.length === 1 ? names[0] : `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;
  return `While you type in a text field, only ${list} ${chords.length === 1 ? "works as a shortcut" : "work as shortcuts"}.`;
}
