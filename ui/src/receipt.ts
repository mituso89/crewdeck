const WORDS = ["One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine"];

export function decisionReceipt(label: string, key: string): string {
  return `You chose "${label}" on ${key}`;
}

export function noteReceipt(title: string): string {
  return `You acknowledged "${title}"`;
}

export function startAgainReceipt(from: string, key: string, created: boolean): string {
  return created ? `${key} starts from the saved work of ${from}` : `${key} already continues ${from}`;
}

export function movedReceipt(key: string): string {
  return `${key} is waiting on GitHub; open it from Moved tasks on the other computer`;
}

export function movedToReceipt(key: string, computer: string, newKey: string): string {
  return `${key} goes on at ${computer}, where it is ${newKey}`;
}

export function keptReceipt(key: string, computer: string): string {
  return `${key} is open again on ${computer}, with its crewmate stopped; ask the assistant to go on with it`;
}

export function openedReceipt(key: string, created: boolean): string {
  return created ? `${key} goes on with the moved work` : `${key} already goes on with the moved work`;
}

export function statusLine(running: number, projectName: string | null): string | null {
  if (running === 0) {
    return null;
  }
  const count = running < 10 ? (WORDS[running - 1] ?? String(running)) : String(running);
  const noun = running === 1 ? "worker" : "workers";
  const verb = running === 1 ? "is" : "are";
  const where = projectName ?? "your projects";
  return `${count} ${noun} ${verb} on ${where}.`;
}
