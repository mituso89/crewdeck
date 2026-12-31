import { invoke as tauriInvoke, type InvokeArgs } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import type {
  AddComputer,
  AddDirection,
  AddHook,
  AddProject,
  AddProjectCheck,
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
  ClipboardPicture,
  CodeHostView,
  ComputerView,
  DroppedFiles,
  FileDrag,
  Conversation,
  CoreAnswer,
  CoreCommand,
  CreateSchedule,
  Direction,
  Hook,
  InboxMessage,
  KeyboardView,
  MergeFileDiff,
  MergeFiles,
  MergeReview,
  MoveResult,
  MoveTask,
  MoveView,
  MovedTasks,
  NotificationsChanged,
  OpenMovedTask,
  PictureSupport,
  ProjectCommand,
  RemoveProject,
  ReplaceServiceKey,
  SaveCodeHost,
  Schedule,
  ServiceKey,
  SetAppSwitch,
  SetCheckMinutes,
  SecondTarget,
  SetFinishMode,
  SetHookEnabled,
  SetAssistantAgent,
  SetKeyBindings,
  SetProjectAgent,
  SetProjectCare,
  SetProjectBuilderModel,
  SetProjectReviewerModel,
  SetReviewerAgent,
  SetSchedulePaused,
  SetShareCards,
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
  UpdateView,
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

async function ask<K extends keyof Answers>(kind: K, command: CoreCommand): Promise<Answers[K]> {
  const answer = await invoke<CoreAnswer>("request", { command });
  if (!isAnswer(answer, kind)) {
    throw new Error(`crewdeck answered ${command.kind} with ${answer.kind} instead of ${kind}.`);
  }
  return answer.value;
}

export function startup(): Promise<StartupView> {
  return invoke<StartupView>("startup");
}

export function retryStartup(): Promise<StartupView> {
  return invoke<StartupView>("retry_startup");
}

export function snapshot(): Promise<Snapshot> {
  return ask("snapshot", { kind: "snapshot" });
}

export function firstStart(): Promise<boolean> {
  return ask("firstStart", { kind: "firstStart" });
}

export function conversation(): Promise<Conversation> {
  return ask("conversation", { kind: "conversation" });
}

export function submitText(input: SubmitText): Promise<InboxMessage> {
  return ask("message", { kind: "submitText", input });
}

export function attachmentContent(attachmentId: string): Promise<AttachmentContent> {
  return ask("attachmentContent", { kind: "attachmentContent", input: { attachmentId } });
}

export function pictureSupport(projectId: string): Promise<PictureSupport> {
  return ask("pictureSupport", { kind: "pictureSupport", input: { projectId } });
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

export function answerCard(input: AnswerCard): Promise<Card> {
  return ask("card", { kind: "answerCard", input });
}

export function allowAndRemember(input: AllowAndRemember): Promise<Card> {
  return ask("card", { kind: "allowAndRemember", input });
}

export function rememberCommand(input: ProjectCommand): Promise<SettingsView> {
  return ask("settings", { kind: "rememberCommand", input });
}

export function forgetCommand(input: ProjectCommand): Promise<SettingsView> {
  return ask("settings", { kind: "forgetCommand", input });
}

export function addProjectCheck(input: AddProjectCheck): Promise<SettingsView> {
  return ask("settings", { kind: "addProjectCheck", input });
}

export function setCheckMinutes(input: SetCheckMinutes): Promise<SettingsView> {
  return ask("settings", { kind: "setCheckMinutes", input });
}

export function setSecondTarget(input: SecondTarget): Promise<SettingsView> {
  return ask("settings", { kind: "setSecondTarget", input });
}

export function removeSecondTarget(projectId: string): Promise<SettingsView> {
  return ask("settings", { kind: "removeSecondTarget", input: { projectId } });
}

export function deleteProjectCheck(checkId: string): Promise<SettingsView> {
  return ask("settings", { kind: "deleteProjectCheck", input: { checkId } });
}

export function cleanCheckFolder(projectId: string): Promise<boolean> {
  return ask("checkFolderRemoved", { kind: "cleanCheckFolder", input: { projectId } });
}

export function mergeReview(cardId: string): Promise<MergeReview | null> {
  return ask("mergeReview", { kind: "mergeReview", input: { cardId } });
}

export function mergeFiles(cardId: string): Promise<MergeFiles | null> {
  return ask("mergeFiles", { kind: "mergeFiles", input: { cardId } });
}

export function mergeFileDiff(cardId: string, index: number): Promise<MergeFileDiff> {
  return ask("mergeFileDiff", { kind: "mergeFileDiff", input: { cardId, index } });
}

export function taskRecord(taskId: string): Promise<TaskRecord> {
  return ask("taskRecord", { kind: "taskRecord", input: { taskId } });
}

export function startTaskAgain(taskId: string): Promise<TaskStartedAgain> {
  return ask("taskStarted", { kind: "startTaskAgain", input: { taskId } });
}

export function movePreview(taskId: string): Promise<MoveView> {
  return ask("moveView", { kind: "movePreview", input: { taskId } });
}

export function moveTask(input: MoveTask): Promise<MoveResult> {
  return ask("moveResult", { kind: "moveTask", input });
}

export function movedTasks(): Promise<MovedTasks> {
  return ask("movedTasks", { kind: "movedTasks" });
}

export function openMovedTask(input: OpenMovedTask): Promise<TaskStartedAgain> {
  return ask("taskStarted", { kind: "openMovedTask", input });
}

export function steerTask(input: SteerTask): Promise<InboxMessage> {
  return ask("message", { kind: "steerTask", input });
}

export function schedules(): Promise<Schedule[]> {
  return ask("schedules", { kind: "schedules" });
}

export function createSchedule(input: CreateSchedule): Promise<Schedule> {
  return ask("schedule", { kind: "createSchedule", input });
}

export function setSchedulePaused(input: SetSchedulePaused): Promise<Schedule> {
  return ask("schedule", { kind: "setSchedulePaused", input });
}

export async function deleteSchedule(scheduleId: string): Promise<void> {
  await ask("schedules", { kind: "deleteSchedule", input: { scheduleId } });
}

export function directions(): Promise<Direction[]> {
  return ask("directions", { kind: "directions" });
}

export function addDirection(input: AddDirection): Promise<Direction[]> {
  return ask("directions", { kind: "addDirection", input });
}

export function updateDirection(input: UpdateDirection): Promise<Direction[]> {
  return ask("directions", { kind: "updateDirection", input });
}

export function deleteDirection(directionId: string): Promise<Direction[]> {
  return ask("directions", { kind: "deleteDirection", input: { directionId } });
}

export function codeHosts(): Promise<CodeHostView[]> {
  return ask("codeHosts", { kind: "codeHosts" });
}

export function saveCodeHost(input: SaveCodeHost): Promise<CodeHostView[]> {
  return ask("codeHosts", { kind: "saveCodeHost", input });
}

export function removeCodeHost(codeHostId: string): Promise<CodeHostView[]> {
  return ask("codeHosts", { kind: "removeCodeHost", input: { codeHostId } });
}

export function hooks(): Promise<Hook[]> {
  return ask("hooks", { kind: "hooks" });
}

export function addHook(input: AddHook): Promise<AddedHook> {
  return ask("addedHook", { kind: "addHook", input });
}

export function setHookEnabled(input: SetHookEnabled): Promise<Hook[]> {
  return ask("hooks", { kind: "setHookEnabled", input });
}

export function deleteHook(hookId: string): Promise<Hook[]> {
  return ask("hooks", { kind: "deleteHook", input: { hookId } });
}

export function computers(): Promise<ComputerView[]> {
  return invoke<ComputerView[]>("computers");
}

export function computerSuggestions(): Promise<string[]> {
  return invoke<string[]>("computer_suggestions");
}

export function addComputer(input: AddComputer): Promise<AddedComputer> {
  return invoke<AddedComputer>("add_computer", { input });
}

export function checkComputer(computerId: string): Promise<ComputerView[]> {
  return invoke<ComputerView[]>("check_computer", { computerId });
}

export function removeComputer(computerId: string): Promise<ComputerView[]> {
  return invoke<ComputerView[]>("remove_computer", { computerId });
}

export function onComputersChanged(handler: () => void): Promise<() => void> {
  return listen("computers-changed", () => handler());
}

export function serviceKeys(): Promise<ServiceKey[]> {
  return ask("serviceKeys", { kind: "serviceKeys" });
}

export function addServiceKey(input: AddServiceKey): Promise<ServiceKey[]> {
  return ask("serviceKeys", { kind: "addServiceKey", input });
}

export function replaceServiceKey(input: ReplaceServiceKey): Promise<ServiceKey[]> {
  return ask("serviceKeys", { kind: "replaceServiceKey", input });
}

export function deleteServiceKey(serviceKeyId: string): Promise<ServiceKey[]> {
  return ask("serviceKeys", { kind: "deleteServiceKey", input: { serviceKeyId } });
}

export function checkNotifications(): Promise<void> {
  return invoke<void>("check_notifications");
}

export function settings(): Promise<SettingsView> {
  return ask("settings", { kind: "settings" });
}

export function setAssistantAgent(input: SetAssistantAgent): Promise<SettingsView> {
  return ask("settings", { kind: "setAssistantAgent", input });
}

export function setReviewerAgent(input: SetReviewerAgent): Promise<SettingsView> {
  return ask("settings", { kind: "setReviewerAgent", input });
}

export function setAppSwitch(input: SetAppSwitch): Promise<SettingsView> {
  return ask("settings", { kind: "setAppSwitch", input });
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

export function removeAnthropicKey(): Promise<SettingsView> {
  return ask("settings", { kind: "removeAnthropicKey" });
}

export function addProject(input: AddProject): Promise<SettingsView> {
  return ask("settings", { kind: "addProject", input });
}

export function removeProject(input: RemoveProject): Promise<SettingsView> {
  return ask("settings", { kind: "removeProject", input });
}

export function setProjectAgent(input: SetProjectAgent): Promise<SettingsView> {
  return ask("settings", { kind: "setProjectAgent", input });
}

export function setProjectCare(input: SetProjectCare): Promise<SettingsView> {
  return ask("settings", { kind: "setProjectCare", input });
}

export function setProjectBuilderModel(input: SetProjectBuilderModel): Promise<SettingsView> {
  return ask("settings", { kind: "setProjectBuilderModel", input });
}

export function setProjectReviewerModel(input: SetProjectReviewerModel): Promise<SettingsView> {
  return ask("settings", { kind: "setProjectReviewerModel", input });
}

export function setProjectWorkerLocation(input: SetWorkerLocation): Promise<SettingsView> {
  return ask("settings", { kind: "setProjectWorkerLocation", input });
}

export function setProjectFinishMode(input: SetFinishMode): Promise<SettingsView> {
  return ask("settings", { kind: "setProjectFinishMode", input });
}

export function setShareCards(input: SetShareCards): Promise<SettingsView> {
  return ask("settings", { kind: "setShareCards", input });
}

export function cardSharing(cardId: string): Promise<CardSharing> {
  return ask("cardSharing", { kind: "cardSharing", input: { cardId } });
}

export function creatingLink(): Promise<string | null> {
  return ask("creatingLink", { kind: "creatingLink" });
}

export function shareCard(input: ShareCard): Promise<SharedCard> {
  return ask("sharedCard", { kind: "shareCard", input });
}

export function removeCardLink(cardId: string): Promise<SettingsView> {
  return ask("settings", { kind: "removeCardLink", input: { cardId } });
}

export function chooseProjectFolder(): Promise<string | null> {
  return invoke<string | null>("choose_project_folder");
}

export function checkAgents(): Promise<AgentStatusView[]> {
  return ask("agentStatuses", { kind: "checkAgents" });
}

export function checkAgent(agent: AgentKind): Promise<AgentStatusView> {
  return ask("agentStatus", { kind: "checkAgent", input: { agent } });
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
