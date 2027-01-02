import { invoke as tauriInvoke, type InvokeArgs } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import type {
  AddComputer,
  AddDirection,
  AddHook,
  AddProject,
  AddProjectCheck,
  AddProjectOn,
  AddServiceKey,
  AddedComputer,
  AddedHook,
  AgentKind,
  AgentStatusView,
  AllowAndRemember,
  AnswerCard,
  AttachmentContent,
  Card,
  CardSharing,
  ChangeComputer,
  ChangedComputer,
  ClipboardPicture,
  CodeHostView,
  ComputerMoveResult,
  ComputerMoveView,
  ComputerSignIns,
  ComputerView,
  Conversation,
  CopiesView,
  CoreAnswer,
  CoreCommand,
  CreateSchedule,
  Direction,
  DroppedFiles,
  FileDrag,
  Hook,
  InboxMessage,
  KeyboardView,
  LeavingProject,
  MergeFileDiff,
  MergeFiles,
  MergeReview,
  MessageSent,
  MessageTo,
  MoveResult,
  MoveRoute,
  MoveTask,
  MoveToComputer,
  MoveView,
  MoveWaitsForCopy,
  MovedTasks,
  NotificationsChanged,
  OpenMovedTask,
  OtherComputer,
  OtherConversation,
  PictureSupport,
  Project,
  ProjectCommand,
  RemoveProject,
  ReplaceServiceKey,
  SaveCodeHost,
  Schedule,
  SecondTarget,
  ServiceKey,
  SetAppSwitch,
  SetAssistantAgent,
  SetCheckMinutes,
  SetFinishMode,
  SetHookEnabled,
  SetKeyBindings,
  SetProjectAgent,
  SetProjectBuilderModel,
  SetProjectCare,
  SetProjectReviewerModel,
  SetReviewerAgent,
  SetSchedulePaused,
  SetShareCards,
  SetTicketSettings,
  SetWorkerLocation,
  SettingsView,
  ShareCard,
  SharedCard,
  Snapshot,
  StartupView,
  SteerTask,
  StoreChanged,
  SubmitText,
  TaskRecord,
  TaskStartedAgain,
  UpdateDirection,
  UpdateComputer,
  UpdatedComputer,
  UpdateView,
  WaitingMessage,
} from "@contract";

export function errorText(cause: unknown): string {
  if (cause instanceof Error && cause.message) {
    return cause.message;
  }
  if (typeof cause === "string" && cause) {
    return cause;
  }
  if (typeof cause === "object" && cause !== null && "message" in cause) {
    const { message } = cause;
    if (typeof message === "string" && message) {
      return message;
    }
  }
  return "Something went wrong.";
}

function invoke<T>(command: string, args?: InvokeArgs): Promise<T> {
  const pending = args === undefined ? tauriInvoke<T>(command) : tauriInvoke<T>(command, args);
  return pending.catch((cause: unknown) => {
    throw new Error(errorText(cause));
  });
}

type Answers = { [A in CoreAnswer as A["kind"]]: A["value"] };

function isAnswer<K extends keyof Answers>(
  answer: CoreAnswer,
  kind: K,
): answer is CoreAnswer & { kind: K; value: Answers[K] } {
  return answer.kind === kind;
}

type Send = (command: CoreCommand) => Promise<CoreAnswer>;

function requestsTo(send: Send) {
  async function ask<K extends keyof Answers>(kind: K, command: CoreCommand): Promise<Answers[K]> {
    const answer = await send(command);
    if (!isAnswer(answer, kind)) {
      throw new Error(`crewdeck answered ${command.kind} with ${answer.kind} instead of ${kind}.`);
    }
    return answer.value;
  }
  return {
    snapshot: (): Promise<Snapshot> => ask("snapshot", { kind: "snapshot" }),
    firstStart: (): Promise<boolean> => ask("firstStart", { kind: "firstStart" }),
    conversation: (): Promise<Conversation> => ask("conversation", { kind: "conversation" }),
    submitText: (input: SubmitText): Promise<InboxMessage> => ask("message", { kind: "submitText", input }),
    attachmentContent: (attachmentId: string): Promise<AttachmentContent> => ask("attachmentContent", { kind: "attachmentContent", input: { attachmentId } }),
    pictureSupport: (projectId: string): Promise<PictureSupport> => ask("pictureSupport", { kind: "pictureSupport", input: { projectId } }),
    answerCard: (input: AnswerCard): Promise<Card> => ask("card", { kind: "answerCard", input }),
    allowAndRemember: (input: AllowAndRemember): Promise<Card> => ask("card", { kind: "allowAndRemember", input }),
    rememberCommand: (input: ProjectCommand): Promise<SettingsView> => ask("settings", { kind: "rememberCommand", input }),
    forgetCommand: (input: ProjectCommand): Promise<SettingsView> => ask("settings", { kind: "forgetCommand", input }),
    addProjectCheck: (input: AddProjectCheck): Promise<SettingsView> => ask("settings", { kind: "addProjectCheck", input }),
    setCheckMinutes: (input: SetCheckMinutes): Promise<SettingsView> => ask("settings", { kind: "setCheckMinutes", input }),
    setSecondTarget: (input: SecondTarget): Promise<SettingsView> => ask("settings", { kind: "setSecondTarget", input }),
    removeSecondTarget: (projectId: string): Promise<SettingsView> => ask("settings", { kind: "removeSecondTarget", input: { projectId } }),
    setTicketSettings: (input: SetTicketSettings): Promise<SettingsView> => ask("settings", { kind: "setTicketSettings", input }),
    removeTicketSettings: (projectId: string): Promise<SettingsView> => ask("settings", { kind: "removeTicketSettings", input: { projectId } }),
    deleteProjectCheck: (checkId: string): Promise<SettingsView> => ask("settings", { kind: "deleteProjectCheck", input: { checkId } }),
    cleanCheckFolder: (projectId: string): Promise<boolean> => ask("checkFolderRemoved", { kind: "cleanCheckFolder", input: { projectId } }),
    mergeReview: (cardId: string): Promise<MergeReview | null> => ask("mergeReview", { kind: "mergeReview", input: { cardId } }),
    mergeFiles: (cardId: string): Promise<MergeFiles | null> => ask("mergeFiles", { kind: "mergeFiles", input: { cardId } }),
    mergeFileDiff: (cardId: string, index: number): Promise<MergeFileDiff> => ask("mergeFileDiff", { kind: "mergeFileDiff", input: { cardId, index } }),
    taskRecord: (taskId: string): Promise<TaskRecord> => ask("taskRecord", { kind: "taskRecord", input: { taskId } }),
    startTaskAgain: (taskId: string): Promise<TaskStartedAgain> => ask("taskStarted", { kind: "startTaskAgain", input: { taskId } }),
    movePreview: (taskId: string): Promise<MoveView> => ask("moveView", { kind: "movePreview", input: { taskId } }),
    moveTask: (input: MoveTask): Promise<MoveResult> => ask("moveResult", { kind: "moveTask", input }),
    movedTasks: (): Promise<MovedTasks> => ask("movedTasks", { kind: "movedTasks" }),
    openMovedTask: (input: OpenMovedTask): Promise<TaskStartedAgain> => ask("taskStarted", { kind: "openMovedTask", input }),
    steerTask: (input: SteerTask): Promise<InboxMessage> => ask("message", { kind: "steerTask", input }),
    schedules: (): Promise<Schedule[]> => ask("schedules", { kind: "schedules" }),
    createSchedule: (input: CreateSchedule): Promise<Schedule> => ask("schedule", { kind: "createSchedule", input }),
    setSchedulePaused: (input: SetSchedulePaused): Promise<Schedule> => ask("schedule", { kind: "setSchedulePaused", input }),
    deleteSchedule: async (scheduleId: string): Promise<void> => {
      await ask("schedules", { kind: "deleteSchedule", input: { scheduleId } });
    },
    directions: (): Promise<Direction[]> => ask("directions", { kind: "directions" }),
    addDirection: (input: AddDirection): Promise<Direction[]> => ask("directions", { kind: "addDirection", input }),
    updateDirection: (input: UpdateDirection): Promise<Direction[]> => ask("directions", { kind: "updateDirection", input }),
    deleteDirection: (directionId: string): Promise<Direction[]> => ask("directions", { kind: "deleteDirection", input: { directionId } }),
    codeHosts: (): Promise<CodeHostView[]> => ask("codeHosts", { kind: "codeHosts" }),
    saveCodeHost: (input: SaveCodeHost): Promise<CodeHostView[]> => ask("codeHosts", { kind: "saveCodeHost", input }),
    removeCodeHost: (codeHostId: string): Promise<CodeHostView[]> => ask("codeHosts", { kind: "removeCodeHost", input: { codeHostId } }),
    hooks: (): Promise<Hook[]> => ask("hooks", { kind: "hooks" }),
    addHook: (input: AddHook): Promise<AddedHook> => ask("addedHook", { kind: "addHook", input }),
    setHookEnabled: (input: SetHookEnabled): Promise<Hook[]> => ask("hooks", { kind: "setHookEnabled", input }),
    deleteHook: (hookId: string): Promise<Hook[]> => ask("hooks", { kind: "deleteHook", input: { hookId } }),
    serviceKeys: (): Promise<ServiceKey[]> => ask("serviceKeys", { kind: "serviceKeys" }),
    addServiceKey: (input: AddServiceKey): Promise<ServiceKey[]> => ask("serviceKeys", { kind: "addServiceKey", input }),
    replaceServiceKey: (input: ReplaceServiceKey): Promise<ServiceKey[]> => ask("serviceKeys", { kind: "replaceServiceKey", input }),
    deleteServiceKey: (serviceKeyId: string): Promise<ServiceKey[]> => ask("serviceKeys", { kind: "deleteServiceKey", input: { serviceKeyId } }),
    copies: (): Promise<CopiesView> => ask("copies", { kind: "copies" }),
    forgetCopy: (deviceId: string): Promise<CopiesView> => ask("copies", { kind: "forgetCopy", input: { deviceId } }),
    closeTakenOver: (): Promise<CopiesView> => ask("copies", { kind: "closeTakenOver" }),
    settings: (): Promise<SettingsView> => ask("settings", { kind: "settings" }),
    setAssistantAgent: (input: SetAssistantAgent): Promise<SettingsView> => ask("settings", { kind: "setAssistantAgent", input }),
    setReviewerAgent: (input: SetReviewerAgent): Promise<SettingsView> => ask("settings", { kind: "setReviewerAgent", input }),
    setAppSwitch: (input: SetAppSwitch): Promise<SettingsView> => ask("settings", { kind: "setAppSwitch", input }),
    removeAnthropicKey: (): Promise<SettingsView> => ask("settings", { kind: "removeAnthropicKey" }),
    leavingProject: (projectId: string): Promise<LeavingProject> => ask("leavingProject", { kind: "leavingProject", input: { projectId } }),
    addProject: (input: AddProject): Promise<SettingsView> => ask("settings", { kind: "addProject", input }),
    removeProject: (input: RemoveProject): Promise<SettingsView> => ask("settings", { kind: "removeProject", input }),
    setProjectAgent: (input: SetProjectAgent): Promise<SettingsView> => ask("settings", { kind: "setProjectAgent", input }),
    setProjectCare: (input: SetProjectCare): Promise<SettingsView> => ask("settings", { kind: "setProjectCare", input }),
    setProjectBuilderModel: (input: SetProjectBuilderModel): Promise<SettingsView> => ask("settings", { kind: "setProjectBuilderModel", input }),
    setProjectReviewerModel: (input: SetProjectReviewerModel): Promise<SettingsView> => ask("settings", { kind: "setProjectReviewerModel", input }),
    setProjectWorkerLocation: (input: SetWorkerLocation): Promise<SettingsView> => ask("settings", { kind: "setProjectWorkerLocation", input }),
    setProjectFinishMode: (input: SetFinishMode): Promise<SettingsView> => ask("settings", { kind: "setProjectFinishMode", input }),
    setShareCards: (input: SetShareCards): Promise<SettingsView> => ask("settings", { kind: "setShareCards", input }),
    cardSharing: (cardId: string): Promise<CardSharing> => ask("cardSharing", { kind: "cardSharing", input: { cardId } }),
    creatingLink: (): Promise<string | null> => ask("creatingLink", { kind: "creatingLink" }),
    shareCard: (input: ShareCard): Promise<SharedCard> => ask("sharedCard", { kind: "shareCard", input }),
    removeCardLink: (cardId: string): Promise<SettingsView> => ask("settings", { kind: "removeCardLink", input: { cardId } }),
    checkAgents: (): Promise<AgentStatusView[]> => ask("agentStatuses", { kind: "checkAgents" }),
    checkAgent: (agent: AgentKind): Promise<AgentStatusView> => ask("agentStatus", { kind: "checkAgent", input: { agent } }),
  };
}

export type CoreRequests = ReturnType<typeof requestsTo>;

export const {
  snapshot,
  firstStart,
  conversation,
  submitText,
  attachmentContent,
  pictureSupport,
  answerCard,
  allowAndRemember,
  rememberCommand,
  forgetCommand,
  addProjectCheck,
  setCheckMinutes,
  setSecondTarget,
  removeSecondTarget,
  setTicketSettings,
  removeTicketSettings,
  deleteProjectCheck,
  cleanCheckFolder,
  mergeReview,
  mergeFiles,
  mergeFileDiff,
  taskRecord,
  startTaskAgain,
  movePreview,
  moveTask,
  movedTasks,
  openMovedTask,
  steerTask,
  schedules,
  createSchedule,
  setSchedulePaused,
  deleteSchedule,
  directions,
  addDirection,
  updateDirection,
  deleteDirection,
  codeHosts,
  saveCodeHost,
  removeCodeHost,
  hooks,
  addHook,
  setHookEnabled,
  deleteHook,
  serviceKeys,
  addServiceKey,
  replaceServiceKey,
  deleteServiceKey,
  copies,
  forgetCopy,
  closeTakenOver,
  settings,
  setAssistantAgent,
  setReviewerAgent,
  setAppSwitch,
  removeAnthropicKey,
  leavingProject,
  addProject,
  removeProject,
  setProjectAgent,
  setProjectCare,
  setProjectBuilderModel,
  setProjectReviewerModel,
  setProjectWorkerLocation,
  setProjectFinishMode,
  setShareCards,
  cardSharing,
  creatingLink,
  shareCard,
  removeCardLink,
  checkAgents,
  checkAgent,
} = requestsTo((command) => invoke<CoreAnswer>("request", { command }));

export function requestsToComputer(computerId: string): CoreRequests {
  return requestsTo((command) => invoke<CoreAnswer>("request_on_computer", { computerId, command }));
}

export function startup(): Promise<StartupView> {
  return invoke<StartupView>("startup");
}

export function retryStartup(): Promise<StartupView> {
  return invoke<StartupView>("retry_startup");
}

export function clipboardPicture(): Promise<ClipboardPicture> {
  return invoke<ClipboardPicture>("clipboard_picture");
}

export function droppedFiles(): Promise<DroppedFiles> {
  return invoke<DroppedFiles>("dropped_files");
}

export function onFileDrag(handler: (drag: FileDrag) => void): Promise<() => void> {
  return listen<FileDrag>("file-drag", (event) => handler(event.payload));
}

export function computers(): Promise<ComputerView[]> {
  return invoke<ComputerView[]>("computers");
}

export function remoteAccessProblem(): Promise<string | null> {
  return invoke<string | null>("remote_access_problem");
}

export function computerSuggestions(): Promise<string[]> {
  return invoke<string[]>("computer_suggestions");
}

export function addComputer(input: AddComputer): Promise<AddedComputer> {
  return invoke<AddedComputer>("add_computer", { input });
}

export function updateComputer(input: UpdateComputer): Promise<UpdatedComputer> {
  return invoke<UpdatedComputer>("update_computer", { input });
}

export function checkComputer(computerId: string): Promise<ComputerView[]> {
  return invoke<ComputerView[]>("check_computer", { computerId });
}

export function removeComputer(computerId: string): Promise<ComputerView[]> {
  return invoke<ComputerView[]>("remove_computer", { computerId });
}

export function lookAtMove(route: MoveRoute): Promise<ComputerMoveView> {
  return invoke<ComputerMoveView>("look_at_move", { route });
}

export function moveToComputer(input: MoveToComputer): Promise<ComputerMoveResult> {
  return invoke<ComputerMoveResult>("move_to_computer", { input });
}

export function keepMovingTask(route: MoveRoute): Promise<void> {
  return invoke<void>("keep_moving_task", { route });
}

export function onMoveWaitsForCopy(handler: (event: MoveWaitsForCopy) => void): Promise<() => void> {
  return listen<MoveWaitsForCopy>("move-waits-for-copy", (event) => handler(event.payload));
}

export function setComputerCopy(computerId: string, on: boolean): Promise<ComputerView[]> {
  return invoke<ComputerView[]>("set_computer_copy", { computerId, on });
}

export function takeOverComputer(computerId: string): Promise<ComputerView[]> {
  return invoke<ComputerView[]>("take_over_computer", { computerId });
}

export function setTakenOverFolder(
  computerId: string,
  projectId: string,
  folder: string,
  leaveOut: boolean,
): Promise<ComputerView[]> {
  return invoke<ComputerView[]>("set_taken_over_folder", { computerId, projectId, folder, leaveOut });
}

export function cloneTakenOverProject(computerId: string, projectId: string, into: string): Promise<ComputerView[]> {
  return invoke<ComputerView[]>("clone_taken_over_project", { computerId, projectId, into });
}

export function otherComputers(): Promise<OtherComputer[]> {
  return invoke<OtherComputer[]>("other_computers");
}

export function otherConversations(): Promise<OtherConversation[]> {
  return invoke<OtherConversation[]>("other_conversations");
}

export function onOtherComputersChanged(handler: () => void): Promise<() => void> {
  return listen("other-computers-changed", () => handler());
}

export function sendToComputer(input: MessageTo): Promise<MessageSent> {
  return invoke<MessageSent>("send_to_computer", { input });
}

export function waitingMessages(): Promise<WaitingMessage[]> {
  return invoke<WaitingMessage[]>("waiting_messages");
}

export function cancelMessage(computerId: string, messageId: string): Promise<WaitingMessage[]> {
  return invoke<WaitingMessage[]>("cancel_message", { computerId, messageId });
}

export function onWaitingMessagesChanged(handler: () => void): Promise<() => void> {
  return listen("waiting-messages-changed", () => handler());
}

export function addProjectOn(input: AddProjectOn): Promise<Project> {
  return invoke<Project>("add_project_on", { input });
}

export function changeComputer(input: ChangeComputer): Promise<ChangedComputer> {
  return invoke<ChangedComputer>("change_computer", { input });
}

export function computerSignIns(computerId: string): Promise<ComputerSignIns> {
  return invoke<ComputerSignIns>("computer_sign_ins", { computerId });
}

export function onComputersChanged(handler: () => void): Promise<() => void> {
  return listen("computers-changed", () => handler());
}

export function checkNotifications(): Promise<void> {
  return invoke<void>("check_notifications");
}

export function keyboard(): Promise<KeyboardView> {
  return invoke<KeyboardView>("keyboard");
}

export function setKeyBindings(input: SetKeyBindings): Promise<KeyboardView> {
  return invoke<KeyboardView>("set_key_bindings", { input });
}

export function markKeyLearned(command: string): Promise<KeyboardView> {
  return invoke<KeyboardView>("mark_key_learned", { command });
}

export function markKeyShown(command: string): Promise<KeyboardView> {
  return invoke<KeyboardView>("mark_key_shown", { command });
}

export function chooseProjectFolder(): Promise<string | null> {
  return invoke<string | null>("choose_project_folder");
}

export function updateView(): Promise<UpdateView> {
  return invoke<UpdateView>("update_view");
}

export function checkForUpdate(): Promise<UpdateView> {
  return invoke<UpdateView>("check_for_update");
}

export function installUpdate(): Promise<UpdateView> {
  return invoke<UpdateView>("install_update");
}

export function onUpdateChanged(handler: (payload: UpdateView) => void): Promise<() => void> {
  return listen<UpdateView>("update-changed", (event) => handler(event.payload));
}

export function onStoreChanged(
  handler: (payload: StoreChanged) => void,
): Promise<() => void> {
  return listen<StoreChanged>("store-changed", (event) => handler(event.payload));
}

export function onNotificationsChanged(
  handler: (payload: NotificationsChanged) => void,
): Promise<() => void> {
  return listen<NotificationsChanged>("notifications-changed", (event) => handler(event.payload));
}
