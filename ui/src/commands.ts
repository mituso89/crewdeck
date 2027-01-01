import type { Card, TaskSummary, TaskState } from "@contract";

import type { DeckView } from "./DeckViews";
import { cardAcceptsNote } from "./cardKeys";
import { decisionOptions } from "./options";
import { coversDeck, type Overlay } from "./overlay";

export const commandIds = [
  "search.open",
  "input.focus",
  "card.reply",
  "board.toggle",
  "schedules.toggle",
  "tasks.toggle",
  "activity.toggle",
  "settings.open",
  "settings.close",
  "deck.stack",
  "deck.list",
  "deck.conversation",
  "card.next",
  "card.previous",
  "card.maximize",
  "card.putAside",
  "card.choose.1",
  "card.choose.2",
  "card.choose.3",
  "card.choose.4",
  "card.choose.5",
  "card.choose.6",
  "card.choose.7",
  "card.choose.8",
  "card.choose.9",
] as const;

export type StaticCommandId = (typeof commandIds)[number];

export type CommandId = StaticCommandId | `task.open:${string}`;

export type CommandGroup = "window" | "cards" | "tasks";

export const commandGroups: CommandGroup[] = ["window", "cards", "tasks"];

export function commandGroupLabel(group: CommandGroup): string {
  switch (group) {
    case "window":
      return "Window";
    case "cards":
      return "Cards";
    case "tasks":
      return "Tasks";
  }
}

export interface CommandSpec {
  id: StaticCommandId;
  title: string;
  group: CommandGroup;
  defaultKeys: string | null;
  whileTyping: boolean;
}

const choiceKeys = [1, 2, 3, 4, 5, 6, 7, 8, 9] as const;

export const commandSpecs: CommandSpec[] = [
  { id: "search.open", title: "Search commands", group: "window", defaultKeys: "Mod+K", whileTyping: true },
  { id: "input.focus", title: "Write to the assistant", group: "window", defaultKeys: "Mod+L", whileTyping: true },
  { id: "board.toggle", title: "Open or close the task board", group: "window", defaultKeys: "Mod+B", whileTyping: false },
  {
    id: "schedules.toggle",
    title: "Open or close schedules",
    group: "window",
    defaultKeys: null,
    whileTyping: false,
  },
  { id: "tasks.toggle", title: "Unfold or fold the Tasks dock", group: "window", defaultKeys: null, whileTyping: false },
  {
    id: "activity.toggle",
    title: "Unfold or fold the Activity dock",
    group: "window",
    defaultKeys: null,
    whileTyping: false,
  },
  { id: "settings.open", title: "Open settings", group: "window", defaultKeys: "Mod+,", whileTyping: false },
  { id: "settings.close", title: "Close settings", group: "window", defaultKeys: null, whileTyping: false },
  { id: "deck.list", title: "View cards as a list", group: "cards", defaultKeys: "Alt+1", whileTyping: false },
  {
    id: "deck.stack",
    title: "View cards one at a time",
    group: "cards",
    defaultKeys: "Alt+2",
    whileTyping: false,
  },
  {
    id: "deck.conversation",
    title: "View the conversation",
    group: "cards",
    defaultKeys: "Alt+3",
    whileTyping: false,
  },
  { id: "card.next", title: "Next card", group: "cards", defaultKeys: "Mod+Shift+]", whileTyping: false },
  { id: "card.previous", title: "Previous card", group: "cards", defaultKeys: "Mod+Shift+[", whileTyping: false },
  { id: "card.reply", title: "Write a note on the card", group: "cards", defaultKeys: "Mod+E", whileTyping: true },
  { id: "card.putAside", title: "Put the card aside", group: "cards", defaultKeys: "Mod+D", whileTyping: false },
  {
    id: "card.maximize",
    title: "Maximize or restore the card",
    group: "cards",
    defaultKeys: "Mod+I",
    whileTyping: false,
  },
  ...choiceKeys.map(
    (key): CommandSpec => ({
      id: `card.choose.${key}`,
      title: `Answer with choice ${key}`,
      group: "cards",
      defaultKeys: `Mod+${key}`,
      whileTyping: true,
    }),
  ),
];

export function commandSpec(id: string): CommandSpec | undefined {
  return commandSpecs.find((spec) => spec.id === id);
}

export interface KeyPlace {
  typing: boolean;
  searchOpen: boolean;
}

export function shortcutActs(id: string, { typing, searchOpen }: KeyPlace): boolean {
  if (searchOpen && id !== "search.open") {
    return false;
  }
  return !typing || commandSpec(id)?.whileTyping === true;
}

export interface Command {
  id: CommandId;
  name: string;
  description: string;
  group: CommandGroup;
  keywords: string[];
  disabledReason: string | null;
  keys: string | null;
  run: () => void;
}

export interface CommandState {
  settingsOpen: boolean;
  hasProject: boolean;
  overlay: Overlay;
  view: DeckView;
  shownCard: Card | null;
  confirming: boolean;
  away: string | null;
  index: number;
  total: number;
  tasks: TaskSummary[];
  keyOfTask: (task: TaskSummary) => string;
  keyHint: (id: StaticCommandId) => string | null;
}

export interface CommandActions {
  closeSettings: () => void;
  openSettings: () => void;
  focusInput: () => void;
  focusReply: () => void;
  setOverlay: (overlay: Overlay) => void;
  showDeck: (view: DeckView) => void;
  page: (direction: 1 | -1) => void;
  setMaximized: (maximized: boolean) => void;
  putAside: (cardId: string) => void;
  answerKey: (key: number) => void;
  openRecord: (taskId: string) => void;
}

function taskStateText(state: TaskState): string {
  switch (state) {
    case "waiting":
      return "Waiting on you";
    case "running":
      return "Working";
    case "queued":
      return "Queued";
    case "done":
      return "Done";
    case "failed":
      return "Failed";
    case "cancelled":
      return "Cancelled";
  }
}

function cardChoices(card: Card): Array<{ key: number; label: string }> {
  if (card.shape.kind === "note") {
    return [{ key: 1, label: "Got it" }];
  }
  return decisionOptions(card.shape.options, card.purpose)
    .map((option) => ({ key: option.key, label: option.label }))
    .filter((choice) => choice.key >= 1 && choice.key <= 9)
    .sort((a, b) => a.key - b.key);
}

export function buildCommands(state: CommandState, actions: CommandActions): Command[] {
  const home = (run: () => void) => () => {
    if (state.settingsOpen) {
      actions.closeSettings();
    }
    run();
  };
  const deckInView = !state.settingsOpen && !coversDeck(state.overlay);
  const maximized = deckInView && state.overlay === "maximized" && state.view === "stack";
  const cardOnScreen = deckInView && state.view === "stack" && state.shownCard !== null;
  const overlayOpen = (target: Overlay) => !state.settingsOpen && state.overlay === target;
  const commands: Array<Omit<Command, "keys">> = [];

  commands.push({
    id: "input.focus",
    name: "Write to the assistant",
    description: "Move the cursor to the message box",
    group: "window",
    keywords: ["input", "message", "type", "focus"],
    disabledReason: state.hasProject ? null : "Add a project in settings first",
    run: home(actions.focusInput),
  });
  commands.push({
    id: "board.toggle",
    name: overlayOpen("board") ? "Close the task board" : "Open the task board",
    description: "Every task, grouped by state",
    group: "window",
    keywords: ["board", "tasks", "overview"],
    disabledReason: null,
    run: home(() => actions.setOverlay(overlayOpen("board") ? "none" : "board")),
  });
  commands.push({
    id: "schedules.toggle",
    name: overlayOpen("schedules") ? "Close schedules" : "Open schedules",
    description: "Recurring tasks for the assistant: create, pause or delete",
    group: "window",
    keywords: ["schedules", "recurring", "repeat", "timer", "every", "daily", "weekly", "cron"],
    disabledReason: null,
    run: home(() => actions.setOverlay(overlayOpen("schedules") ? "none" : "schedules")),
  });
  commands.push({
    id: "tasks.toggle",
    name: overlayOpen("tasks") ? "Fold the Tasks dock" : "Unfold the Tasks dock",
    description: "Waiting and working tasks at the right edge",
    group: "window",
    keywords: ["dock", "tasks", "list"],
    disabledReason: null,
    run: home(() => actions.setOverlay(overlayOpen("tasks") ? "none" : "tasks")),
  });
  commands.push({
    id: "activity.toggle",
    name: overlayOpen("activity") ? "Fold the Activity dock" : "Unfold the Activity dock",
    description: "Recent crew events at the left edge",
    group: "window",
    keywords: ["dock", "activity", "events", "log"],
    disabledReason: null,
    run: home(() => actions.setOverlay(overlayOpen("activity") ? "none" : "activity")),
  });
  if (state.settingsOpen) {
    commands.push({
      id: "settings.close",
      name: "Close settings",
      description: "Return to the home view",
      group: "window",
      keywords: ["settings", "back", "home"],
      disabledReason: null,
      run: actions.closeSettings,
    });
  } else {
    commands.push({
      id: "settings.open",
      name: "Open settings",
      description: "Projects, agents and crew actions",
      group: "window",
      keywords: ["settings", "preferences", "options", "projects", "agents"],
      disabledReason: null,
      run: actions.openSettings,
    });
  }

  const views: Array<{ id: CommandId; view: DeckView; name: string; description: string; keywords: string[] }> = [
    {
      id: "deck.stack",
      view: "stack",
      name: "View cards one at a time",
      description: "The card stack with its pager",
      keywords: ["stack", "deck", "view"],
    },
    {
      id: "deck.list",
      view: "list",
      name: "View cards as a list",
      description: "Waiting and put-aside cards in rows",
      keywords: ["list", "deck", "view"],
    },
    {
      id: "deck.conversation",
      view: "conversation",
      name: "View the conversation",
      description: "Your messages and the assistant's replies",
      keywords: ["conversation", "chat", "thread", "deck", "view"],
    },
  ];
  for (const entry of views) {
    if (deckInView && state.view === entry.view) {
      continue;
    }
    commands.push({
      id: entry.id,
      name: entry.name,
      description: entry.description,
      group: "cards",
      keywords: entry.keywords,
      disabledReason: null,
      run: home(() => actions.showDeck(entry.view)),
    });
  }

  const pageReason = (direction: 1 | -1): string | null => {
    if (state.total === 0) {
      return "No cards are waiting";
    }
    if (direction === 1 && state.index >= state.total - 1) {
      return "This is the last card";
    }
    if (direction === -1 && state.index <= 0) {
      return "This is the first card";
    }
    return null;
  };
  commands.push({
    id: "card.next",
    name: "Next card",
    description: "Move one card forward in the stack",
    group: "cards",
    keywords: ["forward", "page"],
    disabledReason: pageReason(1),
    run: home(() => actions.page(1)),
  });
  commands.push({
    id: "card.previous",
    name: "Previous card",
    description: "Move one card back in the stack",
    group: "cards",
    keywords: ["back", "page"],
    disabledReason: pageReason(-1),
    run: home(() => actions.page(-1)),
  });

  const shown = state.shownCard;
  const noCard = shown === null ? "No card to act on" : null;
  commands.push({
    id: "card.maximize",
    name: maximized ? "Restore the card" : "Maximize the card",
    description: maximized
      ? "Return the card to its usual size"
      : shown
        ? `Give “${shown.title}” the whole window`
        : "Give the shown card the whole window",
    group: "cards",
    keywords: ["maximize", "restore", "full", "expand", "size"],
    disabledReason: noCard,
    run: home(() => actions.setMaximized(!maximized)),
  });
  commands.push({
    id: "card.putAside",
    name: "Put the card aside",
    description: shown ? `Keep “${shown.title}” in the card list for later` : "Keep the shown card for later",
    group: "cards",
    keywords: ["aside", "later", "hide", "defer"],
    disabledReason: noCard,
    run: home(() => {
      if (shown) {
        actions.putAside(shown.id);
      }
    }),
  });
  commands.push({
    id: "card.reply",
    name: "Write a note on the card",
    description: shown ? `Add words to your answer on “${shown.title}”` : "Add words to your answer on the shown card",
    group: "cards",
    keywords: ["reply", "note", "anything to add", "comment"],
    disabledReason: noCard ?? (state.away !== null ? `${state.away} is out of reach` : shown && cardAcceptsNote(shown) ? null : "This card takes no note"),
    run: home(actions.focusReply),
  });
  if (shown) {
    for (const choice of cardChoices(shown)) {
      commands.push({
        id: `card.choose.${choice.key}` as CommandId,
        name: `Answer “${choice.label}”`,
        description: `Choice ${choice.key} on “${shown.title}”`,
        group: "cards",
        keywords: ["answer", "choose", "option", "reply"],
        disabledReason: !cardOnScreen
          ? "Bring the card into view to answer"
          : state.away !== null
            ? `${state.away} is out of reach`
            : state.confirming
            ? "Confirm the Discard or go back first"
            : null,
        run: () => actions.answerKey(choice.key),
      });
    }
  }

  for (const task of state.tasks) {
    const key = state.keyOfTask(task);
    commands.push({
      id: `task.open:${task.id}`,
      name: task.title,
      description: `${key} · ${taskStateText(task.state)}`,
      group: "tasks",
      keywords: [key, "task", "record", "open"],
      disabledReason: null,
      run: home(() => actions.openRecord(task.id)),
    });
  }

  return commands.map((command) => ({
    ...command,
    keys: isStaticCommandId(command.id) ? state.keyHint(command.id) : null,
  }));
}

export function isStaticCommandId(id: string): id is StaticCommandId {
  return (commandIds as readonly string[]).includes(id);
}
