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

export function startup(): Promise<StartupView> {
  return invoke<StartupView>("startup");
}

export function retryStartup(): Promise<StartupView> {
  return invoke<StartupView>("retry_startup");
}

export function snapshot(): Promise<Snapshot> {
  return invoke<Snapshot>("snapshot");
}

export function firstStart(): Promise<boolean> {
  return invoke<boolean>("first_start");
}

export function conversation(): Promise<Conversation> {
  return invoke<Conversation>("conversation");
}

export function submitText(input: SubmitText): Promise<InboxMessage> {
  return invoke<InboxMessage>("submit_text", { input });
}

export function attachmentContent(attachmentId: string): Promise<AttachmentContent> {
  return invoke<AttachmentContent>("attachment_content", { attachmentId });
}

export function pictureSupport(projectId: string): Promise<PictureSupport> {
  return invoke<PictureSupport>("picture_support", { projectId });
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
  return invoke<Card>("answer_card", { input });
}

export function allowAndRemember(input: AllowAndRemember): Promise<Card> {
  return invoke<Card>("allow_and_remember", { input });
}

export function rememberCommand(input: ProjectCommand): Promise<SettingsView> {
  return invoke<SettingsView>("remember_command", { input });
}

export function forgetCommand(input: ProjectCommand): Promise<SettingsView> {
  return invoke<SettingsView>("forget_command", { input });
}

export function addProjectCheck(input: AddProjectCheck): Promise<SettingsView> {
  return invoke<SettingsView>("add_project_check", { input });
}

export function setCheckMinutes(input: SetCheckMinutes): Promise<SettingsView> {
  return invoke<SettingsView>("set_check_minutes", { input });
}

export function setSecondTarget(input: SecondTarget): Promise<SettingsView> {
  return invoke<SettingsView>("set_second_target", { input });
}

export function removeSecondTarget(projectId: string): Promise<SettingsView> {
  return invoke<SettingsView>("remove_second_target", { projectId });
}

export function deleteProjectCheck(checkId: string): Promise<SettingsView> {
  return invoke<SettingsView>("delete_project_check", { checkId });
}

export function cleanCheckFolder(projectId: string): Promise<boolean> {
  return invoke<boolean>("clean_check_folder", { projectId });
}

export function mergeReview(cardId: string): Promise<MergeReview | null> {
  return invoke<MergeReview | null>("merge_review", { cardId });
}

export function mergeFiles(cardId: string): Promise<MergeFiles | null> {
  return invoke<MergeFiles | null>("merge_files", { cardId });
}

export function mergeFileDiff(cardId: string, index: number): Promise<MergeFileDiff> {
  return invoke<MergeFileDiff>("merge_file_diff", { input: { cardId, index } });
}

export function taskRecord(taskId: string): Promise<TaskRecord> {
  return invoke<TaskRecord>("task_record", { taskId });
}

export function startTaskAgain(taskId: string): Promise<TaskStartedAgain> {
  return invoke<TaskStartedAgain>("start_task_again", { taskId });
}

export function movePreview(taskId: string): Promise<MoveView> {
  return invoke<MoveView>("move_preview", { taskId });
}

export function moveTask(input: MoveTask): Promise<MoveResult> {
  return invoke<MoveResult>("move_task", { input });
}

export function movedTasks(): Promise<MovedTasks> {
  return invoke<MovedTasks>("moved_tasks");
}

export function openMovedTask(input: OpenMovedTask): Promise<TaskStartedAgain> {
  return invoke<TaskStartedAgain>("open_moved_task", { input });
}

export function steerTask(input: SteerTask): Promise<InboxMessage> {
  return invoke<InboxMessage>("steer_task", { input });
}

export function schedules(): Promise<Schedule[]> {
  return invoke<Schedule[]>("schedules");
}

export function createSchedule(input: CreateSchedule): Promise<Schedule> {
  return invoke<Schedule>("create_schedule", { input });
}

export function setSchedulePaused(input: SetSchedulePaused): Promise<Schedule> {
  return invoke<Schedule>("set_schedule_paused", { input });
}

export function deleteSchedule(scheduleId: string): Promise<void> {
  return invoke<void>("delete_schedule", { scheduleId });
}

export function directions(): Promise<Direction[]> {
  return invoke<Direction[]>("directions");
}

export function addDirection(input: AddDirection): Promise<Direction[]> {
  return invoke<Direction[]>("add_direction", { input });
}

export function updateDirection(input: UpdateDirection): Promise<Direction[]> {
  return invoke<Direction[]>("update_direction", { input });
}

export function deleteDirection(directionId: string): Promise<Direction[]> {
  return invoke<Direction[]>("delete_direction", { directionId });
}

export function codeHosts(): Promise<CodeHostView[]> {
  return invoke<CodeHostView[]>("code_hosts");
}

export function saveCodeHost(input: SaveCodeHost): Promise<CodeHostView[]> {
  return invoke<CodeHostView[]>("save_code_host", { input });
}

export function removeCodeHost(codeHostId: string): Promise<CodeHostView[]> {
  return invoke<CodeHostView[]>("remove_code_host", { codeHostId });
}

export function hooks(): Promise<Hook[]> {
  return invoke<Hook[]>("hooks");
}

export function addHook(input: AddHook): Promise<AddedHook> {
  return invoke<AddedHook>("add_hook", { input });
}

export function setHookEnabled(input: SetHookEnabled): Promise<Hook[]> {
  return invoke<Hook[]>("set_hook_enabled", { input });
}

export function deleteHook(hookId: string): Promise<Hook[]> {
  return invoke<Hook[]>("delete_hook", { hookId });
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
  return invoke<ServiceKey[]>("service_keys");
}

export function addServiceKey(input: AddServiceKey): Promise<ServiceKey[]> {
  return invoke<ServiceKey[]>("add_service_key", { input });
}

export function replaceServiceKey(input: ReplaceServiceKey): Promise<ServiceKey[]> {
  return invoke<ServiceKey[]>("replace_service_key", { input });
}

export function deleteServiceKey(serviceKeyId: string): Promise<ServiceKey[]> {
  return invoke<ServiceKey[]>("delete_service_key", { serviceKeyId });
}

export function settings(): Promise<SettingsView> {
  return invoke<SettingsView>("settings");
}

export function setAssistantAgent(input: SetAssistantAgent): Promise<SettingsView> {
  return invoke<SettingsView>("set_assistant_agent", { input });
}

export function setReviewerAgent(input: SetReviewerAgent): Promise<SettingsView> {
  return invoke<SettingsView>("set_reviewer_agent", { input });
}

export function setAppSwitch(input: SetAppSwitch): Promise<SettingsView> {
  return invoke<SettingsView>("set_app_switch", { input });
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
  return invoke<SettingsView>("remove_anthropic_key");
}

export function addProject(input: AddProject): Promise<SettingsView> {
  return invoke<SettingsView>("add_project", { input });
}

export function removeProject(input: RemoveProject): Promise<SettingsView> {
  return invoke<SettingsView>("remove_project", { input });
}

export function setProjectAgent(input: SetProjectAgent): Promise<SettingsView> {
  return invoke<SettingsView>("set_project_agent", { input });
}

export function setProjectCare(input: SetProjectCare): Promise<SettingsView> {
  return invoke<SettingsView>("set_project_care", { input });
}

export function setProjectBuilderModel(input: SetProjectBuilderModel): Promise<SettingsView> {
  return invoke<SettingsView>("set_project_builder_model", { input });
}

export function setProjectReviewerModel(input: SetProjectReviewerModel): Promise<SettingsView> {
  return invoke<SettingsView>("set_project_reviewer_model", { input });
}

export function setProjectWorkerLocation(input: SetWorkerLocation): Promise<SettingsView> {
  return invoke<SettingsView>("set_project_worker_location", { input });
}

export function setProjectFinishMode(input: SetFinishMode): Promise<SettingsView> {
  return invoke<SettingsView>("set_project_finish_mode", { input });
}

export function setShareCards(input: SetShareCards): Promise<SettingsView> {
  return invoke<SettingsView>("set_share_cards", { input });
}

export function cardSharing(cardId: string): Promise<CardSharing> {
  return invoke<CardSharing>("card_sharing", { cardId });
}

export function creatingLink(): Promise<string | null> {
  return invoke<string | null>("creating_link");
}

export function shareCard(input: ShareCard): Promise<SharedCard> {
  return invoke<SharedCard>("share_card", { input });
}

export function removeCardLink(cardId: string): Promise<SettingsView> {
  return invoke<SettingsView>("remove_card_link", { cardId });
}

export function chooseProjectFolder(): Promise<string | null> {
  return invoke<string | null>("choose_project_folder");
}

export function checkAgents(): Promise<AgentStatusView[]> {
  return invoke<AgentStatusView[]>("check_agents");
}

export function checkAgent(agent: AgentKind): Promise<AgentStatusView> {
  return invoke<AgentStatusView>("check_agent", { agent });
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
