use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crewdeck_acp::{AcpRuntime, AgentProfile};
use crewdeck_assistant::on_heap;
use crewdeck_crew::CrewSupervisor;
use crewdeck_forge::Forge;
use crewdeck_store::{Error as StoreError, Reader, Store};
use crewdeck_types::{
    AddProject, AgentKind, AppSwitch, CardId, CommandError, CoreAnswer, CoreCommand, DeviceId,
    DirectMoveAnswer, DirectMoveStep, KeyState, Keys, NotificationProblem, RequestId, SetAppSwitch,
    SettingsView, TaskId, UpdateView,
};
use tokio::sync::watch;

use crate::agent_checks::{check_agent, check_agents, picture_support};
use crate::copies::CopySource;
use crate::legacy_key::{LegacyKey, LegacyKeyState};
use crate::numbered::RunningRequests;
use crate::runs_on::project_folder;
use crate::{
    AgentChecks, AgentProfiles, CodeHosts, Hooks, RemoteAccess, SecretStore, ServiceKeys,
    TaskMover, add_project_check, answer_card, attachment_content, card_sharing,
    clean_check_folder, command_error, conversation, create_schedule, crew_models,
    delete_project_check, delete_schedule, merge_file_diff, merge_files, merge_review, open_forge,
    read, remove_card_link, remove_second_target, remove_ticket_settings, schedules,
    set_builder_model, set_care, set_check_minutes, set_reviewer_agent, set_reviewer_model,
    set_schedule_paused, set_second_target, set_ticket_settings, settle_assistant_agent,
    share_card, snapshot, start_task_again, steer_task, submit_text, task_record,
};

const NOT_YET: &str = "this version of crewdeck cannot do this yet";

pub type Crew = CrewSupervisor<AcpRuntime>;

pub trait Host: Send + Sync {
    fn notification_problem(&self) -> Option<NotificationProblem>;
    fn follow_assistant_setting(&self, retry_if_down: bool);
    fn update(&self, _start: bool) -> Option<UpdateView> {
        None
    }
}

pub struct CoreParts {
    pub store: Arc<Store>,
    pub data_dir: PathBuf,
    pub device_id: DeviceId,
    pub check_root: PathBuf,
    pub secrets: Arc<dyn SecretStore>,
    pub service_secrets: Arc<dyn SecretStore>,
    pub profiles: AgentProfiles,
    pub check_profiles: HashMap<AgentKind, AgentProfile>,
    pub inside_wsl: bool,
    pub remote_access: RemoteAccess,
    pub host: Arc<dyn Host>,
}

pub struct Core {
    pub store: Arc<Store>,
    pub data_dir: PathBuf,
    pub device_id: DeviceId,
    pub copies: Arc<CopySource>,
    pub check_root: PathBuf,
    pub secrets: Arc<dyn SecretStore>,
    pub service_keys: Arc<ServiceKeys>,
    pub code_hosts: CodeHosts,
    pub hooks: Hooks,
    pub forge: Forge,
    pub mover: TaskMover,
    pub profiles: AgentProfiles,
    pub check_profiles: HashMap<AgentKind, AgentProfile>,
    pub checks: AgentChecks,
    pub inside_wsl: bool,
    pub remote_access: RemoteAccess,
    pub host: Arc<dyn Host>,
    legacy_key: LegacyKey,
    crew: watch::Sender<Option<Crew>>,
    run: RequestId,
    pub(crate) running: Arc<RunningRequests>,
}

pub(crate) enum Look {
    Conversation,
    Snapshot,
    Card(CardId),
    TaskRecord(TaskId),
    Schedules,
    Directions,
    Settings,
    CodeHosts,
    Hooks,
    ServiceKeys,
    Copies,
    Phones,
    Reminders,
}

pub(crate) enum Outcome {
    Answer(Box<CoreAnswer>),
    Look(Look),
}

impl Look {
    pub(crate) fn after(command: &CoreCommand) -> Option<Self> {
        match command {
            CoreCommand::Snapshot
            | CoreCommand::FirstStart
            | CoreCommand::Conversation
            | CoreCommand::AttachmentContent { .. }
            | CoreCommand::PictureSupport { .. }
            | CoreCommand::TaskRecord { .. }
            | CoreCommand::MovePreview { .. }
            | CoreCommand::MovedTasks
            | CoreCommand::DirectMove(_)
            | CoreCommand::Schedules
            | CoreCommand::Directions
            | CoreCommand::MergeReview { .. }
            | CoreCommand::MergeFiles { .. }
            | CoreCommand::MergeFileDiff(_)
            | CoreCommand::CardSharing { .. }
            | CoreCommand::CreatingLink
            | CoreCommand::Settings
            | CoreCommand::LeavingProject { .. }
            | CoreCommand::SignIns
            | CoreCommand::CheckAgents
            | CoreCommand::CheckAgent { .. }
            | CoreCommand::CodeHosts
            | CoreCommand::Hooks
            | CoreCommand::ServiceKeys
            | CoreCommand::Copies
            | CoreCommand::Phones
            | CoreCommand::Reminders => None,
            CoreCommand::SubmitText(_) => Some(Self::Conversation),
            CoreCommand::StartTaskAgain { .. } | CoreCommand::OpenMovedTask(_) => {
                Some(Self::Snapshot)
            }
            CoreCommand::AnswerCard(input) => Some(Self::Card(input.card_id)),
            CoreCommand::AnswerWithProof(input) => Some(Self::Card(input.answer.card_id)),
            CoreCommand::AllowAndRemember(input) => Some(Self::Card(input.card_id)),
            CoreCommand::SteerTask(input) => Some(Self::TaskRecord(input.task_id)),
            CoreCommand::MoveTask(input) => Some(Self::TaskRecord(input.task_id)),
            CoreCommand::CreateSchedule(_)
            | CoreCommand::SetSchedulePaused(_)
            | CoreCommand::DeleteSchedule { .. } => Some(Self::Schedules),
            CoreCommand::AddDirection(_)
            | CoreCommand::UpdateDirection(_)
            | CoreCommand::DeleteDirection { .. } => Some(Self::Directions),
            CoreCommand::ShareCard(_)
            | CoreCommand::RemoveCardLink { .. }
            | CoreCommand::SetAppSwitch(_)
            | CoreCommand::SetAssistantAgent(_)
            | CoreCommand::SetReviewerAgent(_)
            | CoreCommand::RemoveAnthropicKey
            | CoreCommand::AddProject(_)
            | CoreCommand::PlaceProject(_)
            | CoreCommand::RemoveProject(_)
            | CoreCommand::SetProjectCare(_)
            | CoreCommand::SetProjectReviewerModel(_)
            | CoreCommand::SetProjectBuilderModel(_)
            | CoreCommand::SetProjectAgent(_)
            | CoreCommand::SetProjectWorkerLocation(_)
            | CoreCommand::SetProjectFinishMode(_)
            | CoreCommand::SetSecondTarget(_)
            | CoreCommand::RemoveSecondTarget { .. }
            | CoreCommand::SetTicketSettings(_)
            | CoreCommand::RemoveTicketSettings { .. }
            | CoreCommand::SetShareCards(_)
            | CoreCommand::RememberCommand(_)
            | CoreCommand::ForgetCommand(_)
            | CoreCommand::AddProjectCheck(_)
            | CoreCommand::SetCheckMinutes(_)
            | CoreCommand::DeleteProjectCheck { .. }
            | CoreCommand::CleanCheckFolder { .. }
            | CoreCommand::SetCrewLimits(_)
            | CoreCommand::SetMergeByItself(_)
            | CoreCommand::SetTicketWatch(_) => Some(Self::Settings),
            CoreCommand::SaveCodeHost(_) | CoreCommand::RemoveCodeHost { .. } => {
                Some(Self::CodeHosts)
            }
            CoreCommand::AddHook(_)
            | CoreCommand::SetHookEnabled(_)
            | CoreCommand::DeleteHook { .. } => Some(Self::Hooks),
            CoreCommand::AddServiceKey(_)
            | CoreCommand::ReplaceServiceKey(_)
            | CoreCommand::DeleteServiceKey { .. } => Some(Self::ServiceKeys),
            CoreCommand::ForgetCopy { .. } | CoreCommand::CloseTakenOver => Some(Self::Copies),
            CoreCommand::AddPhone
            | CoreCommand::LetPhoneIn(_)
            | CoreCommand::RemovePhone { .. }
            | CoreCommand::SavePushKey(_)
            | CoreCommand::RemovePushKey { .. }
            | CoreCommand::SendTestNotification { .. } => Some(Self::Phones),
            CoreCommand::CreateReminder(_) | CoreCommand::DeleteReminder { .. } => {
                Some(Self::Reminders)
            }
        }
    }
}

const fn needs_remote_access(command: &CoreCommand) -> bool {
    matches!(
        command,
        CoreCommand::MovePreview { .. }
            | CoreCommand::MoveTask(_)
            | CoreCommand::MovedTasks
            | CoreCommand::OpenMovedTask(_)
            | CoreCommand::AddPhone
            | CoreCommand::LetPhoneIn(_)
            | CoreCommand::SendTestNotification { .. }
            | CoreCommand::SetAppSwitch(SetAppSwitch {
                switch: AppSwitch::LetComputersIn,
                on: true,
            })
    )
}

pub(crate) fn refused(error: impl std::fmt::Display) -> CommandError {
    CommandError {
        message: error.to_string(),
    }
}

fn stored<T>(result: Result<T, StoreError>) -> Result<T, CommandError> {
    result.map_err(|error| command_error(&error))
}

impl Core {
    #[must_use]
    pub fn new(parts: CoreParts) -> Self {
        let CoreParts {
            store,
            data_dir,
            device_id,
            check_root,
            secrets,
            service_secrets,
            profiles,
            check_profiles,
            inside_wsl,
            remote_access,
            host,
        } = parts;
        let service_keys = Arc::new(ServiceKeys::new(Arc::clone(&store), service_secrets));
        let mover = TaskMover::new(Arc::clone(&store), &data_dir);
        mover.clear_parcels();
        Self {
            code_hosts: CodeHosts::new(Arc::clone(&store), Arc::clone(&service_keys)),
            hooks: Hooks::new(Arc::clone(&store), Arc::clone(&service_keys), &data_dir),
            forge: open_forge(Arc::clone(&store), &data_dir),
            mover,
            service_keys,
            copies: CopySource::start(Arc::clone(&store), &data_dir, device_id),
            device_id,
            store,
            data_dir,
            check_root,
            secrets,
            profiles,
            check_profiles,
            checks: AgentChecks::default(),
            inside_wsl,
            remote_access,
            host,
            legacy_key: LegacyKey::default(),
            crew: watch::Sender::new(None),
            run: RequestId::new(),
            running: Arc::default(),
        }
    }

    pub(crate) fn mark(&self, changes: u64, wanted: u64) -> String {
        format!("{}-{changes}-{wanted}", self.run)
    }

    pub fn set_crew(&self, crew: Option<Crew>) {
        self.crew.send_replace(crew);
    }

    pub async fn answer(&self, command: CoreCommand) -> Result<CoreAnswer, CommandError> {
        match on_heap(|| self.act(command)).await? {
            Outcome::Answer(answer) => Ok(*answer),
            Outcome::Look(look) => self.look(look).await,
        }
    }

    pub(crate) async fn look(&self, look: Look) -> Result<CoreAnswer, CommandError> {
        let store = &self.store;
        Ok(match look {
            Look::Conversation => CoreAnswer::Conversation(conversation(store).await?),
            Look::Snapshot => CoreAnswer::Snapshot(snapshot(store).await?),
            Look::Card(id) => {
                let card = read(store, move |reader| reader.card(id)).await?;
                CoreAnswer::Card(card.ok_or_else(|| refused(format!("card {id} not found")))?)
            }
            Look::TaskRecord(id) => CoreAnswer::TaskRecord(task_record(store, id).await?),
            Look::Schedules => CoreAnswer::Schedules(schedules(store).await?),
            Look::Directions => {
                CoreAnswer::Directions(read(store, |reader| reader.directions()).await?)
            }
            Look::Settings => CoreAnswer::Settings(self.settings().await?),
            Look::CodeHosts => CoreAnswer::CodeHosts(self.code_hosts.list().await?),
            Look::Hooks => CoreAnswer::Hooks(self.hooks.list().await?),
            Look::ServiceKeys => CoreAnswer::ServiceKeys(self.service_keys.list().await?),
            Look::Copies => CoreAnswer::Copies(self.copies.view().await?),
            Look::Phones | Look::Reminders => return Err(refused(NOT_YET)),
        })
    }

    async fn settle_move(
        &self,
        id: TaskId,
        commit: String,
    ) -> Result<DirectMoveAnswer, CommandError> {
        let crew = self.crew.borrow().clone();
        let step = DirectMoveStep::Settle {
            id,
            commit: commit.clone(),
        };
        let answer = self.mover.direct(crew, step).await?;
        self.copies.refuse_arrival_when_stopped()?;
        if answer == DirectMoveAnswer::NotOpened {
            self.copies
                .refuse_arrival_when_set_aside(id, commit)
                .await?;
        }
        Ok(answer)
    }

    async fn direct_move(&self, step: DirectMoveStep) -> Result<DirectMoveAnswer, CommandError> {
        let crew = self.crew.borrow().clone();
        let answer = match step {
            DirectMoveStep::Open { .. } => {
                let _stopping = self.copies.hold_stopping().await;
                self.copies.refuse_arrival_when_stopped()?;
                self.mover.direct(crew, step).await?
            }
            DirectMoveStep::Settle { id, commit } => self.settle_move(id, commit).await?,
            DirectMoveStep::WaitForCopy { id, commit } => {
                if let Err(error) = self.copies.wait_for_copy().await {
                    eprintln!(
                        "crewdeck: a moved task did not wait for the copy: {}",
                        error.message
                    );
                }
                return self.settle_move(id, commit).await;
            }
            step => {
                self.copies.refuse_when_stopped()?;
                return self.mover.direct(crew, step).await;
            }
        };
        let is_opened = matches!(answer, DirectMoveAnswer::Opened { .. });
        if is_opened && matches!(self.copies.copy_is_behind().await, Ok(true)) {
            return Ok(DirectMoveAnswer::CopyIsBehind);
        }
        Ok(answer)
    }

    pub(crate) async fn act(&self, command: CoreCommand) -> Result<Outcome, CommandError> {
        if Look::after(&command).is_some() {
            self.copies.refuse_when_stopped()?;
        }
        let store = &self.store;
        let writer = store.writer();
        if needs_remote_access(&command) {
            self.remote_access.require().await?;
        }
        let answer = match command {
            CoreCommand::Copies => return Ok(Outcome::Look(Look::Copies)),
            CoreCommand::ForgetCopy { device_id } => {
                self.copies.forget_holder(device_id).await?;
                return Ok(Outcome::Look(Look::Copies));
            }
            CoreCommand::CloseTakenOver => {
                self.copies.close_report()?;
                return Ok(Outcome::Look(Look::Copies));
            }
            CoreCommand::Snapshot => return Ok(Outcome::Look(Look::Snapshot)),
            CoreCommand::Conversation => return Ok(Outcome::Look(Look::Conversation)),
            CoreCommand::Schedules => return Ok(Outcome::Look(Look::Schedules)),
            CoreCommand::Directions => return Ok(Outcome::Look(Look::Directions)),
            CoreCommand::CodeHosts => return Ok(Outcome::Look(Look::CodeHosts)),
            CoreCommand::Hooks => return Ok(Outcome::Look(Look::Hooks)),
            CoreCommand::ServiceKeys => return Ok(Outcome::Look(Look::ServiceKeys)),
            CoreCommand::Settings => return Ok(Outcome::Look(Look::Settings)),
            CoreCommand::TaskRecord { task_id } => {
                return Ok(Outcome::Look(Look::TaskRecord(task_id)));
            }
            CoreCommand::FirstStart => {
                CoreAnswer::FirstStart(read(store, Reader::no_project_yet).await?)
            }
            CoreCommand::SubmitText(input) => CoreAnswer::Message(submit_text(store, input).await?),
            CoreCommand::AttachmentContent { attachment_id } => {
                CoreAnswer::AttachmentContent(attachment_content(store, attachment_id).await?)
            }
            CoreCommand::PictureSupport { project_id } => CoreAnswer::PictureSupport(
                self.checks
                    .unless_quit(on_heap(|| picture_support(self, project_id)))
                    .await??,
            ),
            CoreCommand::AnswerCard(input) => CoreAnswer::Card(answer_card(store, input).await?),
            CoreCommand::AllowAndRemember(input) => {
                CoreAnswer::Card(stored(writer.allow_and_remember(input.card_id).await)?)
            }
            CoreCommand::StartTaskAgain { task_id } => {
                CoreAnswer::TaskStarted(start_task_again(store, &self.data_dir, task_id).await?)
            }
            CoreCommand::SteerTask(input) => CoreAnswer::Message(steer_task(store, input).await?),
            CoreCommand::MovePreview { task_id } => {
                CoreAnswer::MoveView(self.mover.preview(task_id).await?)
            }
            CoreCommand::MoveTask(input) => {
                let crew = self.crew.borrow().clone();
                CoreAnswer::MoveResult(self.mover.move_task(crew, &input).await?)
            }
            CoreCommand::MovedTasks => CoreAnswer::MovedTasks(self.mover.moved_tasks().await?),
            CoreCommand::DirectMove(step) => CoreAnswer::DirectMove(self.direct_move(step).await?),
            CoreCommand::OpenMovedTask(input) => {
                CoreAnswer::TaskStarted(self.mover.open(input).await?)
            }
            CoreCommand::CreateSchedule(input) => {
                CoreAnswer::Schedule(create_schedule(store, input).await?)
            }
            CoreCommand::SetSchedulePaused(input) => {
                CoreAnswer::Schedule(set_schedule_paused(store, input).await?)
            }
            CoreCommand::DeleteSchedule { schedule_id } => {
                delete_schedule(store, schedule_id).await?;
                return Ok(Outcome::Look(Look::Schedules));
            }
            CoreCommand::AddDirection(input) => {
                stored(writer.add_direction(input.project_id, &input.text).await)?;
                return Ok(Outcome::Look(Look::Directions));
            }
            CoreCommand::UpdateDirection(input) => {
                let changed = writer
                    .update_direction(input.direction_id, input.project_id, &input.text)
                    .await;
                stored(changed)?;
                return Ok(Outcome::Look(Look::Directions));
            }
            CoreCommand::DeleteDirection { direction_id } => {
                stored(writer.delete_direction(direction_id).await)?;
                return Ok(Outcome::Look(Look::Directions));
            }
            CoreCommand::MergeReview { card_id } => {
                CoreAnswer::MergeReview(merge_review(store, card_id).await?)
            }
            CoreCommand::MergeFiles { card_id } => {
                CoreAnswer::MergeFiles(merge_files(store, card_id).await?)
            }
            CoreCommand::MergeFileDiff(input) => {
                CoreAnswer::MergeFileDiff(merge_file_diff(store, input).await?)
            }
            CoreCommand::CardSharing { card_id } => {
                CoreAnswer::CardSharing(card_sharing(&self.forge, card_id).await?)
            }
            CoreCommand::CreatingLink => CoreAnswer::CreatingLink(self.forge.creating_link()),
            CoreCommand::ShareCard(input) => {
                CoreAnswer::SharedCard(share_card(&self.forge, input).await?)
            }
            CoreCommand::CheckAgents => {
                let check = on_heap(|| check_agents(self));
                let statuses = self.checks.unless_quit(check).await?;
                self.settle_assistant(true).await?;
                CoreAnswer::AgentStatuses(statuses)
            }
            CoreCommand::CheckAgent { agent } => {
                let check = on_heap(|| check_agent(self, agent));
                let status = self.checks.unless_quit(check).await?;
                self.settle_assistant(true).await?;
                CoreAnswer::AgentStatus(status)
            }
            CoreCommand::CleanCheckFolder { project_id } => CoreAnswer::CheckFolderRemoved(
                clean_check_folder(store, &self.data_dir, project_id).await?,
            ),
            CoreCommand::SaveCodeHost(input) => {
                self.code_hosts.save(input).await?;
                return Ok(Outcome::Look(Look::CodeHosts));
            }
            CoreCommand::RemoveCodeHost { code_host_id } => {
                self.code_hosts.remove(code_host_id).await?;
                return Ok(Outcome::Look(Look::CodeHosts));
            }
            CoreCommand::AddHook(input) => CoreAnswer::AddedHook(self.hooks.add(input).await?),
            CoreCommand::SetHookEnabled(input) => {
                CoreAnswer::Hooks(self.hooks.set_enabled(input).await?)
            }
            CoreCommand::DeleteHook { hook_id } => {
                CoreAnswer::Hooks(self.hooks.delete(hook_id).await?)
            }
            CoreCommand::AddServiceKey(input) => {
                self.service_keys.add(input).await?;
                return Ok(Outcome::Look(Look::ServiceKeys));
            }
            CoreCommand::ReplaceServiceKey(input) => {
                self.service_keys.replace(input).await?;
                return Ok(Outcome::Look(Look::ServiceKeys));
            }
            CoreCommand::DeleteServiceKey { service_key_id } => {
                self.service_keys.delete(service_key_id).await?;
                return Ok(Outcome::Look(Look::ServiceKeys));
            }
            CoreCommand::RemoveCardLink { card_id } => {
                remove_card_link(&self.forge, card_id).await?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::SetAppSwitch(input) => {
                self.set_app_switch(input).await?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::SetAssistantAgent(input) => {
                crate::set_assistant_agent(store, input.agent).await?;
                self.host.follow_assistant_setting(false);
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::SetReviewerAgent(input) => {
                set_reviewer_agent(store, input.agent).await?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::RemoveAnthropicKey => {
                self.remove_anthropic_key().await?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::AddProject(input) => {
                self.settle_assistant(false).await?;
                self.add_project(input).await?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::PlaceProject(input) => {
                self.settle_assistant(false).await?;
                CoreAnswer::Project(self.place_project(*input).await?)
            }
            CoreCommand::LeavingProject { project_id } => CoreAnswer::LeavingProject(
                read(store, move |reader| reader.leaving_project(project_id)).await?,
            ),
            CoreCommand::SignIns => CoreAnswer::SignIns(on_heap(|| self.sign_ins()).await?),
            CoreCommand::RemoveProject(input) => {
                self.hooks.remove_project(input.project_id).await?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::SetProjectCare(input) => {
                set_care(store, input.project_id, input.care).await?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::SetProjectReviewerModel(input) => {
                set_reviewer_model(store, input.project_id, input.model).await?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::SetProjectBuilderModel(input) => {
                set_builder_model(store, input.project_id, input.model).await?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::SetProjectAgent(input) => {
                let changed = writer
                    .set_project_crew_agent(input.project_id, input.agent)
                    .await;
                stored(changed)?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::SetProjectWorkerLocation(input) => {
                let changed = writer
                    .set_project_worker_location(input.project_id, input.worker_location)
                    .await;
                stored(changed)?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::SetProjectFinishMode(input) => {
                let changed = writer
                    .set_project_finish_mode(input.project_id, input.finish_mode)
                    .await;
                stored(changed)?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::SetSecondTarget(input) => {
                set_second_target(store, &self.data_dir, input).await?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::RemoveSecondTarget { project_id } => {
                remove_second_target(store, project_id).await?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::SetTicketSettings(input) => {
                let keys = Keys::new(Arc::<ServiceKeys>::clone(&self.service_keys));
                set_ticket_settings(store, keys, input).await?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::RemoveTicketSettings { project_id } => {
                remove_ticket_settings(store, project_id).await?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::SetShareCards(input) => {
                let changed = writer
                    .set_project_share_cards(input.project_id, input.on)
                    .await;
                stored(changed)?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::RememberCommand(input) => {
                stored(
                    writer
                        .remember_command(input.project_id, input.command)
                        .await,
                )?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::ForgetCommand(input) => {
                stored(writer.forget_command(input.project_id, input.command).await)?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::AddProjectCheck(input) => {
                add_project_check(store, input).await?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::SetCheckMinutes(input) => {
                set_check_minutes(store, input).await?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::DeleteProjectCheck { check_id } => {
                delete_project_check(store, check_id).await?;
                return Ok(Outcome::Look(Look::Settings));
            }
            CoreCommand::AnswerWithProof(_)
            | CoreCommand::Phones
            | CoreCommand::AddPhone
            | CoreCommand::LetPhoneIn(_)
            | CoreCommand::RemovePhone { .. }
            | CoreCommand::SavePushKey(_)
            | CoreCommand::RemovePushKey { .. }
            | CoreCommand::SendTestNotification { .. }
            | CoreCommand::SetCrewLimits(_)
            | CoreCommand::SetMergeByItself(_)
            | CoreCommand::Reminders
            | CoreCommand::CreateReminder(_)
            | CoreCommand::DeleteReminder { .. }
            | CoreCommand::SetTicketWatch(_) => return Err(refused(NOT_YET)),
        };
        Ok(Outcome::Answer(Box::new(answer)))
    }

    async fn settle_assistant(&self, retry_if_down: bool) -> Result<(), CommandError> {
        self.checks
            .unless_quit(settle_assistant_agent(&self.store, &self.profiles))
            .await??;
        self.host.follow_assistant_setting(retry_if_down);
        Ok(())
    }

    async fn set_app_switch(&self, input: SetAppSwitch) -> Result<(), CommandError> {
        let writer = self.store.writer();
        stored(match input.switch {
            AppSwitch::NotifyCards => writer.set_notify_cards(input.on).await,
            AppSwitch::StayAwake => writer.set_stay_awake(input.on).await,
            AppSwitch::LetComputersIn => writer.set_let_computers_in(input.on).await,
            AppSwitch::HideTitlesOnPhones => return Err(refused(NOT_YET)),
        })
    }

    async fn add_project(&self, input: AddProject) -> Result<(), CommandError> {
        let (name, path) = project_folder(Path::new(&input.path)).await?;
        stored(self.store.writer().create_project(name, path).await)?;
        Ok(())
    }

    async fn remove_anthropic_key(&self) -> Result<(), CommandError> {
        self.legacy_key
            .remove(Arc::clone(&self.secrets))
            .await
            .map_err(refused)
    }

    async fn settings(&self) -> Result<SettingsView, CommandError> {
        let creating_link = self.forge.creating_link();
        let (
            stored,
            projects,
            remembered_commands,
            project_checks,
            second_targets,
            ticket_settings,
            shared_cards,
        ) = read(&self.store, |reader| {
            Ok((
                reader.settings()?,
                reader.projects()?,
                reader.remembered_commands()?,
                reader.project_checks()?,
                reader.second_targets()?,
                reader.ticket_settings()?,
                reader.shared_cards()?,
            ))
        })
        .await?;
        let anthropic_key = match self.legacy_key.state(Arc::clone(&self.secrets)).await {
            LegacyKeyState::Saved => Some(KeyState::Saved),
            LegacyKeyState::Missing => None,
            LegacyKeyState::Unavailable => stored
                .claude_api_key_was_chosen
                .then_some(KeyState::Unavailable),
        };
        Ok(SettingsView {
            anthropic_key,
            projects,
            remembered_commands,
            project_checks,
            second_targets,
            ticket_settings,
            shared_cards,
            creating_link,
            crew_models: crew_models(),
            assistant_agent: stored.assistant_agent,
            reviewer_agent: stored.reviewer_agent,
            notify_cards: stored.notify_cards,
            stay_awake: stored.stay_awake,
            let_computers_in: stored.let_computers_in,
            notification_problem: self.host.notification_problem(),
            inside_wsl: self.inside_wsl,
        })
    }
}

#[cfg(test)]
mod tests {
    use crewdeck_types::{
        AnswerCard, AnswerWithProof, AttachmentId, CardId, CoreCommand, MergeFileRequest,
        PhoneProof, PhoneRequest, ProjectId, SteerTask, SubmitText, TaskId,
    };

    use super::Look;

    #[test]
    fn what_a_phone_only_reads_changes_nothing_and_what_it_acts_on_does() {
        let card_id = CardId::new();
        let task_id = TaskId::new();
        let answer = AnswerCard {
            card_id,
            option_id: None,
            note: None,
        };
        let text = "go on".to_owned();
        for command in [
            CoreCommand::Snapshot,
            CoreCommand::Conversation,
            CoreCommand::TaskRecord { task_id },
            CoreCommand::AttachmentContent {
                attachment_id: AttachmentId::new(),
            },
            CoreCommand::MergeReview { card_id },
            CoreCommand::MergeFiles { card_id },
            CoreCommand::MergeFileDiff(MergeFileRequest { card_id, index: 0 }),
            CoreCommand::AnswerCard(answer.clone()),
            CoreCommand::SubmitText(SubmitText {
                project_id: ProjectId::new(),
                text: text.clone(),
                attachments: Vec::new(),
            }),
            CoreCommand::SteerTask(SteerTask { task_id, text }),
            CoreCommand::AnswerWithProof(AnswerWithProof {
                answer,
                proof: PhoneProof {
                    signed_at_ms: 1,
                    signature: "c2lnbmVk".to_owned(),
                },
            }),
        ] {
            let only_reads = PhoneRequest::of(&command) == Some(PhoneRequest::Reads);
            assert_eq!(only_reads, Look::after(&command).is_none(), "{command:?}");
        }
    }
}
