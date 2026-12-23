import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";

import type { KeyBinding, KeyboardView, SetKeyBindings } from "@contract";

import { type Bindings, effectiveBindings } from "./bindings";
import { commandSpec, isStaticCommandId, shortcutActs } from "./commands";
import { keyboard, markKeyLearned, markKeyShown, setKeyBindings } from "./ipc";
import { currentPlatform, formatChord, isTextField, type Platform } from "./keymap";

const TEACHING_MS = 6000;
export const HOLD_MS = 250;

export interface ShortcutsValue {
  platform: Platform;
  bindings: Bindings;
  overrides: KeyBinding[];
  loadError: string | null;
  hint: (id: string) => string | null;
  acts: (id: string) => boolean;
  clicked: (id: string, event: { detail: number }) => void;
  apply: (change: SetKeyBindings) => Promise<void>;
}

function hintFor(bindings: Bindings, platform: Platform) {
  return (id: string): string | null => {
    const keys = isStaticCommandId(id) ? bindings.get(id) : undefined;
    return keys ? formatChord(keys, platform) : null;
  };
}

const defaultPlatform = currentPlatform();
const defaultBindings = effectiveBindings([]);

export const defaultShortcuts: ShortcutsValue = {
  platform: defaultPlatform,
  bindings: defaultBindings,
  overrides: [],
  loadError: null,
  hint: hintFor(defaultBindings, defaultPlatform),
  acts: () => true,
  clicked: () => {},
  apply: (change) => setKeyBindings(change).then(() => undefined),
};

export const ShortcutsContext = createContext<ShortcutsValue>(defaultShortcuts);

export function useShortcuts(): ShortcutsValue {
  return useContext(ShortcutsContext);
}

export function KeyHint({ id }: { id: string }) {
  const { hint, acts } = useShortcuts();
  const text = acts(id) ? hint(id) : null;
  return text ? <span className="k hint">{text}</span> : null;
}

export function KeyTip({ id, name }: { id?: string; name?: string }) {
  const { hint } = useShortcuts();
  const keys = id ? hint(id) : null;
  if (!name && !keys) {
    return null;
  }
  return (
    <>
      {id && <KeyHint id={id} />}
      <span className="tip" aria-hidden="true">
        {name && <span>{name}</span>}
        {keys && <span className="tip-keys mono">{keys}</span>}
      </span>
    </>
  );
}

const ARIA_MODIFIERS: Record<string, string> = { Ctrl: "Control", Cmd: "Meta", Opt: "Alt" };

export function ariaKeys(keys: string | null): string | undefined {
  return keys
    ?.split("+")
    .map((part) => ARIA_MODIFIERS[part] ?? part)
    .join("+");
}

export function useKeysWhileHeld(platform: Platform) {
  useEffect(() => {
    const root = document.documentElement;
    const modifier = platform === "mac" ? "Meta" : "Control";
    let timer: number | undefined;
    const hide = () => {
      window.clearTimeout(timer);
      root.removeAttribute("data-keys");
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== modifier) {
        window.clearTimeout(timer);
      } else if (!event.repeat) {
        window.clearTimeout(timer);
        timer = window.setTimeout(() => root.setAttribute("data-keys", "held"), HOLD_MS);
      }
    };
    const onKeyUp = (event: KeyboardEvent) => {
      if (event.key === modifier) {
        hide();
      }
    };
    const onBlur = () => {
      if (!(document.activeElement instanceof HTMLIFrameElement)) {
        hide();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("keyup", onKeyUp, true);
    window.addEventListener("blur", onBlur);
    return () => {
      hide();
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("keyup", onKeyUp, true);
      window.removeEventListener("blur", onBlur);
    };
  }, [platform]);
}

function useTextFieldFocused(): boolean {
  const [focused, setFocused] = useState(() => isTextField(document.activeElement));
  useEffect(() => {
    const update = () => setFocused(isTextField(document.activeElement));
    const removals = new MutationObserver(update);
    removals.observe(document.body, { childList: true, subtree: true });
    document.addEventListener("focusin", update);
    document.addEventListener("focusout", update);
    update();
    return () => {
      removals.disconnect();
      document.removeEventListener("focusin", update);
      document.removeEventListener("focusout", update);
    };
  }, []);
  return focused;
}

export interface Teaching {
  id: string;
  keys: string;
  title: string;
}

export function useShortcutState(searchOpen: boolean) {
  const typing = useTextFieldFocused();
  const [platform] = useState(currentPlatform);
  const [overrides, setOverrides] = useState<KeyBinding[]>([]);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [teaching, setTeaching] = useState<Teaching | null>(null);
  const learned = useRef(new Set<string>());
  const settled = useRef<ReadonlySet<string> | null>(null);

  const accept = useCallback((view: KeyboardView) => {
    setOverrides(view.bindings);
    view.learned.forEach((id) => learned.current.add(id));
    settled.current = new Set([...(settled.current ?? []), ...view.learned, ...view.shown]);
  }, []);

  useEffect(() => {
    let live = true;
    keyboard()
      .then((view) => {
        if (live) {
          accept(view);
          setLoadError(null);
        }
      })
      .catch((cause: unknown) => {
        if (live) {
          setLoadError(cause instanceof Error ? cause.message : String(cause));
        }
      });
    return () => {
      live = false;
    };
  }, [accept]);

  useEffect(() => {
    if (!teaching) {
      return;
    }
    const timer = window.setTimeout(() => setTeaching(null), TEACHING_MS);
    return () => window.clearTimeout(timer);
  }, [teaching]);

  const bindings = useMemo(() => effectiveBindings(overrides), [overrides]);
  const hint = useMemo(() => hintFor(bindings, platform), [bindings, platform]);
  const acts = useCallback((id: string) => shortcutActs(id, { typing, searchOpen }), [typing, searchOpen]);

  const clicked = useCallback(
    (id: string, event: { detail: number }) => {
      if (event.detail === 0 || !settled.current || settled.current.has(id)) {
        return;
      }
      const keys = hint(id);
      if (keys === null) {
        return;
      }
      settled.current = new Set([...settled.current, id]);
      setTeaching({ id, keys, title: commandSpec(id)?.title ?? id });
      markKeyShown(id).then(accept, () => {});
    },
    [hint, accept],
  );

  const learn = useCallback(
    (id: string) => {
      setTeaching((current) => (current?.id === id ? null : current));
      if (learned.current.has(id)) {
        return;
      }
      learned.current.add(id);
      settled.current = settled.current && new Set([...settled.current, id]);
      markKeyLearned(id).then(accept, () => {});
    },
    [accept],
  );

  const apply = useCallback(
    (change: SetKeyBindings) =>
      setKeyBindings(change).then((view) => {
        accept(view);
        setLoadError(null);
      }),
    [accept],
  );

  const value = useMemo<ShortcutsValue>(
    () => ({ platform, bindings, overrides, loadError, hint, acts, clicked, apply }),
    [platform, bindings, overrides, loadError, hint, acts, clicked, apply],
  );

  return { value, teaching, learn, dismissTeaching: () => setTeaching(null) };
}

export function KeyTeaching({ teaching, onDismiss }: { teaching: Teaching; onDismiss: () => void }) {
  return (
    <div className="key-teach" role="status">
      <span className="key-teach-keys mono">{teaching.keys}</span>
      <span className="key-teach-title">{teaching.title}</span>
      <span className="key-teach-note">next time, press the key</span>
      <button type="button" className="key-teach-close" aria-label="Dismiss tip" onClick={onDismiss}>
        <svg width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" aria-hidden="true">
          <path d="m2 2 6 6M8 2 2 8" />
        </svg>
        <KeyTip name="Dismiss tip" />
      </button>
    </div>
  );
}
