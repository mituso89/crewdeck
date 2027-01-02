import type { CoreAnswer, CoreCommand } from "@contract";

type CommandKind = CoreCommand["kind"];

const answerKinds: Record<CommandKind, CoreAnswer["kind"]> = {
  snapshot: "snapshot",
  firstStart: "firstStart",
  conversation: "conversation",
  submitText: "message",
  attachmentContent: "attachmentContent",
  pictureSupport: "pictureSupport",
  answerCard: "card",
  allowAndRemember: "card",
  taskRecord: "taskRecord",
  startTaskAgain: "taskStarted",
  steerTask: "message",
  movePreview: "moveView",
  moveTask: "moveResult",
  movedTasks: "movedTasks",
  openMovedTask: "taskStarted",
  directMove: "directMove",
  schedules: "schedules",
  createSchedule: "schedule",
  setSchedulePaused: "schedule",
  deleteSchedule: "schedules",
  directions: "directions",
  addDirection: "directions",
  updateDirection: "directions",
  deleteDirection: "directions",
  mergeReview: "mergeReview",
  mergeFiles: "mergeFiles",
  mergeFileDiff: "mergeFileDiff",
  cardSharing: "cardSharing",
  creatingLink: "creatingLink",
  shareCard: "sharedCard",
  removeCardLink: "settings",
  settings: "settings",
  setAppSwitch: "settings",
  setAssistantAgent: "settings",
  setReviewerAgent: "settings",
  removeAnthropicKey: "settings",
  addProject: "settings",
  placeProject: "project",
  leavingProject: "leavingProject",
  signIns: "signIns",
  removeProject: "settings",
  setProjectCare: "settings",
  setProjectReviewerModel: "settings",
  setProjectBuilderModel: "settings",
  setProjectAgent: "settings",
  setProjectWorkerLocation: "settings",
  setProjectFinishMode: "settings",
  setSecondTarget: "settings",
  removeSecondTarget: "settings",
  setTicketSettings: "settings",
  removeTicketSettings: "settings",
  setShareCards: "settings",
  rememberCommand: "settings",
  forgetCommand: "settings",
  addProjectCheck: "settings",
  setCheckMinutes: "settings",
  deleteProjectCheck: "settings",
  cleanCheckFolder: "checkFolderRemoved",
  checkAgents: "agentStatuses",
  checkAgent: "agentStatus",
  codeHosts: "codeHosts",
  saveCodeHost: "codeHosts",
  removeCodeHost: "codeHosts",
  hooks: "hooks",
  addHook: "addedHook",
  setHookEnabled: "hooks",
  deleteHook: "hooks",
  serviceKeys: "serviceKeys",
  addServiceKey: "serviceKeys",
  replaceServiceKey: "serviceKeys",
  deleteServiceKey: "serviceKeys",
  copies: "copies",
  forgetCopy: "copies",
  closeTakenOver: "copies",
  answerWithProof: "card",
  phones: "phones",
  addPhone: "phoneCode",
  letPhoneIn: "phones",
  removePhone: "phones",
  savePushKey: "phones",
  removePushKey: "phones",
  sendTestNotification: "phones",
  setCrewLimits: "settings",
  setMergeByItself: "settings",
  reminders: "reminders",
  createReminder: "reminders",
  deleteReminder: "reminders",
  setTicketWatch: "settings",
};

interface SentRequest {
  command: { kind: CommandKind; input?: unknown };
}

export function answering<Input>(answer: (name: string, input: Input) => unknown) {
  return async (name: string, sent?: unknown) => {
    if (name === "check_notifications") {
      return undefined;
    }
    if (name !== "request") {
      return answer(name, sent as Input);
    }
    const { kind, input } = (sent as SentRequest).command;
    return { kind: answerKinds[kind], value: await answer(kind, input as Input) };
  };
}

export function asked(kind: CommandKind, input?: unknown): [string, SentRequest] {
  return ["request", { command: input === undefined ? { kind } : { kind, input } }];
}

export function askedKind(call: unknown[]): string {
  const [name, sent] = call as [string, SentRequest | undefined];
  return name === "request" && sent ? sent.command.kind : name;
}
