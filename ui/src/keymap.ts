export type Platform = "mac" | "other";

export interface ChordEvent {
  key: string;
  code?: string;
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
}

function platformName(): string {
  if (typeof navigator === "undefined") {
    return "";
  }
  const nav = navigator as Navigator & { userAgentData?: { platform?: string } };
  return nav.userAgentData?.platform || nav.platform || nav.userAgent || "";
}

export function currentPlatform(): Platform {
  return /mac|iphone|ipad/i.test(platformName()) ? "mac" : "other";
}

export function runsOnWindows(): boolean {
  return /^win/i.test(platformName());
}

const CODE_NAMES: Record<string, string> = {
  BracketLeft: "[",
  BracketRight: "]",
  Comma: ",",
  Period: ".",
  Slash: "/",
  Semicolon: ";",
  Quote: "'",
  Backslash: "\\",
  Backquote: "`",
  Minus: "-",
  Equal: "=",
  Enter: "Enter",
  NumpadEnter: "Enter",
  Space: "Space",
  Tab: "Tab",
  Escape: "Escape",
  Backspace: "Backspace",
  Delete: "Delete",
  ArrowUp: "Up",
  ArrowDown: "Down",
  ArrowLeft: "Left",
  ArrowRight: "Right",
  Home: "Home",
  End: "End",
  PageUp: "PageUp",
  PageDown: "PageDown",
};

const KEY_NAMES: Record<string, string> = {
  "!": "1",
  "@": "2",
  "#": "3",
  $: "4",
  "%": "5",
  "^": "6",
  "&": "7",
  "*": "8",
  "(": "9",
  ")": "0",
  "{": "[",
  "}": "]",
  "<": ",",
  ">": ".",
  "?": "/",
  ":": ";",
  '"': "'",
  "|": "\\",
  "~": "`",
  _: "-",
  "+": "=",
  " ": "Space",
  ArrowUp: "Up",
  ArrowDown: "Down",
  ArrowLeft: "Left",
  ArrowRight: "Right",
};

const NAMED_KEYS = new Set([
  "Enter",
  "Tab",
  "Escape",
  "Backspace",
  "Delete",
  "Home",
  "End",
  "PageUp",
  "PageDown",
]);

const PLAIN_SYMBOLS = new Set(["[", "]", ",", ".", "/", ";", "'", "\\", "`", "-", "="]);

function keyName(event: ChordEvent): string | null {
  if (/^[a-z]$/i.test(event.key)) {
    return event.key.toUpperCase();
  }
  const code = event.code ?? "";
  const letter = /^Key([A-Z])$/.exec(code);
  if (letter) {
    return letter[1];
  }
  const digit = /^(?:Digit|Numpad)([0-9])$/.exec(code);
  if (digit) {
    return digit[1];
  }
  if (/^F([1-9]|1[0-9]|2[0-4])$/.test(code)) {
    return code;
  }
  if (CODE_NAMES[code]) {
    return CODE_NAMES[code];
  }
  if (/^[0-9]$/.test(event.key) || PLAIN_SYMBOLS.has(event.key)) {
    return event.key;
  }
  if (KEY_NAMES[event.key]) {
    return KEY_NAMES[event.key];
  }
  if (/^F([1-9]|1[0-9]|2[0-4])$/.test(event.key) || NAMED_KEYS.has(event.key)) {
    return event.key;
  }
  return null;
}

export function chordFromEvent(event: ChordEvent, platform: Platform): string | null {
  const key = keyName(event);
  if (key === null) {
    return null;
  }
  const parts: string[] = [];
  if (platform === "mac") {
    if (event.metaKey) {
      parts.push("Mod");
    }
    if (event.ctrlKey) {
      parts.push("Ctrl");
    }
  } else if (event.ctrlKey || event.metaKey) {
    parts.push("Mod");
  }
  if (event.altKey) {
    parts.push("Alt");
  }
  if (event.shiftKey) {
    parts.push("Shift");
  }
  parts.push(key);
  return parts.join("+");
}

function chordParts(chord: string): { modifiers: string[]; key: string } {
  const parts = chord.split("+");
  return { modifiers: parts.slice(0, -1), key: parts[parts.length - 1] };
}

function modifierName(modifier: string, platform: Platform): string {
  if (modifier === "Mod") {
    return platform === "mac" ? "Cmd" : "Ctrl";
  }
  if (modifier === "Alt") {
    return platform === "mac" ? "Opt" : "Alt";
  }
  return modifier;
}

export function formatChord(chord: string, platform: Platform): string {
  const { modifiers, key } = chordParts(chord);
  return [...modifiers.map((modifier) => modifierName(modifier, platform)), key === "Escape" ? "Esc" : key].join(
    "+",
  );
}

const EDITING_KEYS = new Set(["A", "C", "V", "X", "Z", "Y"]);
const MAC_SYSTEM_KEYS = new Set(["Q", "W", "H", "M", "Tab", "Space"]);

export function chordProblem(chord: string, platform: Platform): string | null {
  const { modifiers, key } = chordParts(chord);
  const hasMod = modifiers.includes("Mod");
  const hasCommandModifier = hasMod || modifiers.includes("Ctrl") || modifiers.includes("Alt");
  const shown = formatChord(chord, platform);
  if (key === "Escape") {
    return "Esc always closes what is shown, so it cannot be recorded.";
  }
  if (!hasCommandModifier && !/^F[0-9]+$/.test(key)) {
    const words = platform === "mac" ? "Cmd, Ctrl or Opt" : "Ctrl or Alt";
    return `Add ${words}: ${shown} alone is for typing.`;
  }
  if (hasMod && !modifiers.includes("Alt") && EDITING_KEYS.has(key)) {
    return `${shown} is kept for editing text.`;
  }
  if (platform === "mac" && hasMod && modifiers.length === 1 && MAC_SYSTEM_KEYS.has(key)) {
    return `${shown} belongs to macOS.`;
  }
  return null;
}

export function isTextField(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) {
    return false;
  }
  if (target.isContentEditable || target instanceof HTMLTextAreaElement || target instanceof HTMLSelectElement) {
    return true;
  }
  if (target instanceof HTMLInputElement) {
    return !["button", "checkbox", "radio", "range", "submit", "reset", "color", "file", "image"].includes(
      target.type,
    );
  }
  return false;
}
