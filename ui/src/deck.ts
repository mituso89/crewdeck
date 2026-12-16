export interface DeckState {
  order: string[];
  index: number;
  seen: ReadonlySet<string>;
  leaving: string | null;
}

export type DeckAction =
  | { type: "sync"; ids: string[] }
  | { type: "leave"; id: string }
  | { type: "stay" }
  | { type: "answer"; id: string }
  | { type: "putAside"; id: string }
  | { type: "next" }
  | { type: "prev" };

export const emptyDeck: DeckState = { order: [], index: -1, seen: new Set(), leaving: null };

function withSeen(state: DeckState): DeckState {
  const shown = state.order[state.index];
  if (shown === undefined || state.seen.has(shown)) {
    return state;
  }
  const seen = new Set(state.seen);
  seen.add(shown);
  return { ...state, seen };
}

export function deckReducer(state: DeckState, action: DeckAction): DeckState {
  switch (action.type) {
    case "sync": {
      const fresh = action.ids.filter((id) => !state.order.includes(id));
      const order = state.order
        .filter((id) => id === state.leaving || action.ids.includes(id))
        .concat(fresh);
      let index = state.index;
      if (order.length === 0) {
        index = -1;
      } else if (index === -1) {
        index = 0;
      } else if (index >= order.length) {
        index = order.length - 1;
      }
      return withSeen({ ...state, order, index });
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
      let index = state.index;
      if (order.length === 0) {
        index = -1;
      } else if (index >= order.length) {
        index = order.length - 1;
      }
      const leaving = state.leaving === action.id ? null : state.leaving;
      return withSeen({ ...state, order, index, leaving });
    }
    case "putAside": {
      if (!state.order.includes(action.id)) {
        return state;
      }
      const order = state.order.filter((id) => id !== action.id).concat(action.id);
      return withSeen({ ...state, order });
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
