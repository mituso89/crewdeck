export function dragsFiles(event: { dataTransfer: DataTransfer | null }): boolean {
  return event.dataTransfer?.types.includes("Files") ?? false;
}

function takesText(target: EventTarget | null): boolean {
  return target instanceof HTMLTextAreaElement || target instanceof HTMLInputElement;
}

export function guardFileDrops(target: Window): () => void {
  const page = target.document.documentElement;
  const mark = (event: DragEvent) => {
    if (dragsFiles(event)) {
      page.dataset.fileDrag = "";
    }
  };
  const unmark = () => {
    delete page.dataset.fileDrag;
  };
  const left = (event: DragEvent) => {
    if (event.relatedTarget === null) {
      unmark();
    }
  };
  const over = (event: DragEvent) => {
    if (event.defaultPrevented || (!dragsFiles(event) && takesText(event.target))) {
      return;
    }
    event.preventDefault();
    if (event.dataTransfer) {
      event.dataTransfer.dropEffect = "none";
    }
  };
  const drop = (event: DragEvent) => {
    unmark();
    over(event);
  };
  target.addEventListener("dragenter", mark);
  target.addEventListener("dragleave", left);
  target.addEventListener("dragover", over);
  target.addEventListener("drop", drop);
  return () => {
    unmark();
    target.removeEventListener("dragenter", mark);
    target.removeEventListener("dragleave", left);
    target.removeEventListener("dragover", over);
    target.removeEventListener("drop", drop);
  };
}
