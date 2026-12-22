export interface DeckState {
  ranked: string[];
  notes: ReadonlySet<string>;
  order: string[];
  index: number;
  seen: ReadonlySet<string>;
  leaving: string | null;
  aside: string[];
}

export type DeckAction =
  | { type: "sync"; ids: string[]; notes?: string[] }
  | { type: "leave"; id: string }
  | { type: "stay" }
  | { type: "answer"; id: string }
  | { type: "putAside"; id: string }
  | { type: "bringBack"; id: string }
  | { type: "show"; id: string }
  | { type: "next" }
  | { type: "prev" };

export const emptyDeck: DeckState = {
  ranked: [],
  notes: new Set(),
  order: [],
  index: -1,
  seen: new Set(),
  leaving: null,
  aside: [],
};

function withSeen(state: DeckState): DeckState {
  const shown = state.order[state.index];
  if (shown === undefined || state.seen.has(shown)) {
    return state;
  }
  const seen = new Set(state.seen);
  seen.add(shown);
  return { ...state, seen };
}

function nextIndex(state: DeckState, order: string[]): number {
  if (order.length === 0) {
    return -1;
  }
  const at = Math.min(Math.max(state.index, 0), order.length - 1);
  const needsAnswer = order.findIndex((id) => !state.notes.has(id));
  return needsAnswer !== -1 && state.notes.has(order[at]) ? needsAnswer : at;
}

function without(state: DeckState, id: string): DeckState {
  const order = state.order.filter((entry) => entry !== id);
  const shown = order.indexOf(state.order[state.index]);
  return { ...state, order, index: shown === -1 ? nextIndex(state, order) : shown };
}

function rankedOrder(state: DeckState, aside: string[]): string[] {
  const order = state.ranked.filter((id) => !aside.includes(id));
  const { leaving } = state;
  if (leaving !== null && state.order.includes(leaving) && !order.includes(leaving)) {
    const before = state.order.slice(0, state.order.indexOf(leaving)).filter((id) => order.includes(id));
    order.splice(before.length === 0 ? 0 : order.indexOf(before[before.length - 1]) + 1, 0, leaving);
  }
  return order;
}

export function deckReducer(state: DeckState, action: DeckAction): DeckState {
  switch (action.type) {
    case "sync": {
      const aside = state.aside.filter((id) => action.ids.includes(id));
      const synced = { ...state, ranked: action.ids, notes: new Set(action.notes), aside };
      const order = rankedOrder(synced, aside);
      const shown = order.indexOf(state.order[state.index]);
      return withSeen({ ...synced, order, index: shown === -1 ? nextIndex(synced, order) : shown });
    }
    case "leave": {
      if (!state.order.includes(action.id)) {
        return state;
      }
      return { ...state, leaving: action.id };
    }
    case "stay": {
      return state.leaving === null ? state : { ...state, leaving: null };
    }
    case "answer": {
      const ranked = state.ranked.filter((id) => id !== action.id);
      const aside = state.aside.filter((id) => id !== action.id);
      const leaving = state.leaving === action.id ? null : state.leaving;
      return withSeen({ ...without(state, action.id), ranked, aside, leaving });
    }
    case "putAside": {
      if (!state.order.includes(action.id) || state.leaving === action.id) {
        return state;
      }
      return withSeen({ ...without(state, action.id), aside: state.aside.concat(action.id) });
    }
    case "bringBack": {
      if (!state.aside.includes(action.id)) {
        return state;
      }
      const aside = state.aside.filter((id) => id !== action.id);
      const order = rankedOrder(state, aside);
      return withSeen({ ...state, order, aside, index: order.indexOf(action.id) });
    }
    case "show": {
      const index = state.order.indexOf(action.id);
      if (index === -1 || index === state.index) {
        return state;
      }
      return withSeen({ ...state, index });
    }
    case "next": {
      if (state.index < state.order.length - 1) {
        return withSeen({ ...state, index: state.index + 1 });
      }
      return state;
    }
    case "prev": {
      if (state.index > 0) {
        return withSeen({ ...state, index: state.index - 1 });
      }
      return state;
    }
  }
}

export function shownCardId(state: DeckState): string | null {
  return state.index === -1 ? null : (state.order[state.index] ?? null);
}

export function newCount(state: DeckState): number {
  return state.order.filter((id) => !state.seen.has(id)).length;
}

export function newAhead(state: DeckState): boolean {
  return state.order.some((id, at) => at > state.index && !state.seen.has(id));
}

export function newBehind(state: DeckState): boolean {
  return state.order.some((id, at) => at < state.index && !state.seen.has(id));
}
