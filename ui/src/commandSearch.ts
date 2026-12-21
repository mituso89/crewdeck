import { type Command, type CommandGroup, commandGroups } from "./commands";

export interface CommandResultGroup {
  group: CommandGroup;
  commands: Command[];
}

function atWordStart(text: string, at: number): boolean {
  return at === 0 || !/[\p{L}\p{N}]/u.test(text[at - 1]);
}

function substringScore(text: string, token: string, start: number, inside: number): number | null {
  let at = text.indexOf(token);
  let best: number | null = null;
  while (at !== -1) {
    if (atWordStart(text, at)) {
      return start;
    }
    best = inside;
    at = text.indexOf(token, at + 1);
  }
  return best;
}

function isSubsequence(text: string, token: string): boolean {
  let from = 0;
  for (const char of token) {
    const at = text.indexOf(char, from);
    if (at === -1) {
      return false;
    }
    from = at + 1;
  }
  return true;
}

function initials(text: string): string {
  return (text.match(/[\p{L}\p{N}]+/gu) ?? []).map((word) => word[0]).join("");
}

function tokenScore(command: Command, token: string): number | null {
  const name = command.name.toLowerCase();
  const keywords = command.keywords.join(" ").toLowerCase();
  const description = command.description.toLowerCase();
  const scores = [
    substringScore(name, token, 100, 60),
    substringScore(keywords, token, 50, 40),
    substringScore(description, token, 25, 20),
    token.length >= 2 && initials(name).startsWith(token) ? 45 : null,
    token.length >= 2 && isSubsequence(name, token) ? 10 : null,
  ].filter((score): score is number => score !== null);
  return scores.length === 0 ? null : Math.max(...scores);
}

export function matchScore(command: Command, query: string): number | null {
  const tokens = query.toLowerCase().split(/\s+/).filter(Boolean);
  let total = 0;
  for (const token of tokens) {
    const score = tokenScore(command, token);
    if (score === null) {
      return null;
    }
    total += score;
  }
  return total;
}

export function searchCommands(commands: Command[], query: string): CommandResultGroup[] {
  if (query.trim() === "") {
    return commandGroups
      .map((group) => ({ group, commands: commands.filter((command) => command.group === group) }))
      .filter((entry) => entry.commands.length > 0);
  }
  const ranked = commands
    .map((command, order) => ({ command, order, score: matchScore(command, query) }))
    .filter((entry): entry is { command: Command; order: number; score: number } => entry.score !== null)
    .sort((a, b) => {
      const enabled = Number(a.command.disabledReason !== null) - Number(b.command.disabledReason !== null);
      return enabled || b.score - a.score || a.order - b.order;
    });
  const groups: CommandResultGroup[] = [];
  for (const { command } of ranked) {
    const existing = groups.find((entry) => entry.group === command.group);
    if (existing) {
      existing.commands.push(command);
    } else {
      groups.push({ group: command.group, commands: [command] });
    }
  }
  return groups;
}

export function resultOrder(groups: CommandResultGroup[]): Command[] {
  return groups.flatMap((entry) => entry.commands);
}
