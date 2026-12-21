export interface DeckState {
  order: string[];
  index: number;
  seen: ReadonlySet<string>;
  leaving: string | null;
  aside: string[];
}

export type DeckAction =
  | { type: "sync"; ids: string[] }
  | { type: "leave"; id: string }
  | { type: "stay" }
  | { type: "answer"; id: string }
  | { type: "putAside"; id: string }
  | { type: "bringBack"; id: string }
  | { type: "show"; id: string }
  | { type: "next" }
  | { type: "prev" };

export const emptyDeck: DeckState = { order: [], index: -1, seen: new Set(), leaving: null, aside: [] };

function withSeen(state: DeckState): DeckState {
  const shown = state.order[state.index];
  if (shown === undefined || state.seen.has(shown)) {
    return state;
  }
  const seen = new Set(state.seen);
  seen.add(shown);
  return { ...state, seen };
}

function clampIndex(index: number, length: number): number {
  if (length === 0) {
    return -1;
  }
  if (index === -1) {
    return 0;
  }
  return Math.min(index, length - 1);
}

export function deckReducer(state: DeckState, action: DeckAction): DeckState {
  switch (action.type) {
    case "sync": {
      const aside = state.aside.filter((id) => action.ids.includes(id));
      const fresh = action.ids.filter((id) => !state.order.includes(id) && !aside.includes(id));
      const order = state.order
        .filter((id) => id === state.leaving || action.ids.includes(id))
        .concat(fresh);
      return withSeen({ ...state, order, aside, index: clampIndex(state.index, order.length) });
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
      const order = state.order.filter((id) => id !== action.id);
      const aside = state.aside.filter((id) => id !== action.id);
      const leaving = state.leaving === action.id ? null : state.leaving;
      return withSeen({ ...state, order, aside, index: clampIndex(state.index, order.length), leaving });
    }
    case "putAside": {
      if (!state.order.includes(action.id) || state.leaving === action.id) {
        return state;
      }
      const order = state.order.filter((id) => id !== action.id);
      const aside = state.aside.concat(action.id);
      return withSeen({ ...state, order, aside, index: clampIndex(state.index, order.length) });
    }
    case "bringBack": {
      if (!state.aside.includes(action.id)) {
        return state;
      }
      const aside = state.aside.filter((id) => id !== action.id);
      const at = Math.max(state.index, 0);
      const order = [...state.order.slice(0, at), action.id, ...state.order.slice(at)];
      return withSeen({ ...state, order, aside, index: at });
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
