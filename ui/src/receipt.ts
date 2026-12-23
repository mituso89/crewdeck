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
