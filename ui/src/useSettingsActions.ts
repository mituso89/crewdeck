import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import type { AgentKind, AppSwitch, CareLevel, FinishMode, NotificationsChanged, Project, ProjectCheck, SecondTarget, SettingsView, SharedCard, WorkerLocation } from "@contract";

import { useCore } from "./core";
import { chooseProjectFolder, errorText } from "./ipc";
import { clearProjectRemove, confirmProjectRemove, failProjectRemove, type ProjectSettingError, type SharedCardError } from "./settingsState";

export function useSettingsActions(onProjectAdded?: () => void) {
  const core = useCore();
  const [loadedView, setView] = useState<SettingsView | null>(null);
  const [notificationChange, setNotificationChange] = useState<NotificationsChanged | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [readError, setReadError] = useState<string | null>(null);
  const [newProjectPath, setNewProjectPath] = useState("");
  const [addProjectError, setAddProjectError] = useState<string | null>(null);
  const [removeState, setRemoveState] = useState(clearProjectRemove());
  const [projectSettingError, setProjectSettingError] = useState<ProjectSettingError | null>(null);
  const [removingLink, setRemovingLink] = useState<string | null>(null);
  const [linkError, setLinkError] = useState<SharedCardError | null>(null);
  const [keyError, setKeyError] = useState<string | null>(null);

  const applied = useRef(0);

  const reading = useRef(false);
  const readAgain = useRef(false);

  const reload = useCallback(async () => {
    readAgain.current = true;
    if (reading.current) {
      return;
    }
    reading.current = true;
    try {
      while (readAgain.current) {
        readAgain.current = false;
        const before = applied.current;
        const next = await core.settings();
        if (before === applied.current) {
          setView(next);
          setReadError(null);
        } else {
          readAgain.current = true;
        }
      }
    } catch (cause: unknown) {
      setReadError(errorText(cause));
    } finally {
      reading.current = false;
    }
  }, [core]);

  useEffect(() => {
    let disposed = false;
    const unlisten: (() => void)[] = [];
    const reportError = (cause: unknown) => setActionError(errorText(cause));
    const follow = (listening: Promise<() => void>) =>
      listening
        .then((off) => {
          if (disposed) {
            off();
          } else {
            unlisten.push(off);
          }
        })
        .catch(reportError);
    void Promise.all([follow(core.onNotificationsChanged(setNotificationChange)), follow(core.onStoreChanged(reload))])
      .then(core.checkNotifications)
      .catch(reportError)
      .then(reload);
    return () => {
      disposed = true;
      unlisten.forEach((off) => off());
    };
  }, [reload, core]);

  const creatingLink = loadedView?.creatingLink ?? null;
  useEffect(() => {
    if (creatingLink === null) {
      return;
    }
    let left = false;
    const show = () => {
      if (!left) {
        void reload();
      }
    };
    core.cardSharing(creatingLink).then(show, show);
    return () => {
      left = true;
    };
  }, [creatingLink, reload, core]);

  const view = useMemo(
    () =>
      loadedView && notificationChange ? { ...loadedView, notificationProblem: notificationChange.problem } : loadedView,
    [loadedView, notificationChange],
  );

  const applyView = useCallback((next: SettingsView) => {
    applied.current += 1;
    setView(next);
    setActionError(null);
    setReadError(null);
  }, []);

  const reportActionError = useCallback((cause: unknown) => {
    setActionError(errorText(cause));
  }, []);

  const changeAssistantAgent = useCallback(
    (agent: AgentKind) => {
      core.setAssistantAgent({ agent }).then(applyView).catch(reportActionError);
    },
    [applyView, reportActionError, core],
  );

  const changeReviewerAgent = useCallback(
    (agent: AgentKind | null) => {
      core.setReviewerAgent({ agent }).then(applyView).catch(reportActionError);
    },
    [applyView, reportActionError, core],
  );

  const changeSwitch = useCallback(
    (name: AppSwitch, on: boolean) => {
      core.setAppSwitch({ switch: name, on }).then(applyView).catch(reportActionError);
    },
    [applyView, reportActionError, core],
  );

  const addProjectPath = useCallback(
    (path: string) => {
      const trimmed = path.trim();
      if (!trimmed) {
        return;
      }
      core.addProject({ path: trimmed })
        .then((next) => {
          applyView(next);
          setNewProjectPath("");
          setAddProjectError(null);
          onProjectAdded?.();
        })
        .catch((cause: unknown) => {
          setAddProjectError(errorText(cause));
          void reload();
        });
    },
    [applyView, onProjectAdded, reload, core],
  );

  const pickProjectFolder = useCallback(() => {
    chooseProjectFolder()
      .then((path) => {
        if (path) {
          addProjectPath(path);
        }
      })
      .catch((cause: unknown) => setAddProjectError(errorText(cause)));
  }, [addProjectPath]);

  const confirmRemoveProject = useCallback(
    (project: Project) => {
      core.removeProject({ projectId: project.id })
        .then((next) => {
          applyView(next);
          setRemoveState(clearProjectRemove());
        })
        .catch((cause: unknown) => {
          setRemoveState((state) => failProjectRemove(state, project.id, errorText(cause)));
        });
    },
    [applyView, core],
  );

  const applyProjectSetting = useCallback(
    (
      project: Project,
      pending: Promise<SettingsView>,
      setting?: ProjectSettingError["setting"],
    ): Promise<boolean> =>
      pending
        .then((next) => {
          applyView(next);
          setProjectSettingError(null);
          return true;
        })
        .catch((cause: unknown) => {
          setProjectSettingError({ projectId: project.id, setting, message: errorText(cause) });
          return false;
        }),
    [applyView],
  );

  const changeProjectAgent = useCallback(
    (project: Project, agent: AgentKind) => {
      void applyProjectSetting(project, core.setProjectAgent({ projectId: project.id, agent }));
    },
    [applyProjectSetting, core],
  );

  const changeCare = useCallback(
    (project: Project, care: CareLevel) => {
      void applyProjectSetting(project, core.setProjectCare({ projectId: project.id, care }));
    },
    [applyProjectSetting, core],
  );

  const changeReviewerModel = useCallback(
    (project: Project, model: string | null) => {
      void applyProjectSetting(project, core.setProjectReviewerModel({ projectId: project.id, model }));
    },
    [applyProjectSetting, core],
  );

  const changeBuilderModel = useCallback(
    (project: Project, model: string | null) => {
      void applyProjectSetting(project, core.setProjectBuilderModel({ projectId: project.id, model }));
    },
    [applyProjectSetting, core],
  );

  const changeWorkerLocation = useCallback(
    (project: Project, location: string) => {
      void applyProjectSetting(
        project,
        core.setProjectWorkerLocation({ projectId: project.id, workerLocation: location as WorkerLocation }),
      );
    },
    [applyProjectSetting, core],
  );

  const changeFinishMode = useCallback(
    (project: Project, finishMode: FinishMode) => {
      applyProjectSetting(project, core.setProjectFinishMode({ projectId: project.id, finishMode }));
    },
    [applyProjectSetting, core],
  );

  const saveSecondTarget = useCallback(
    (project: Project, target: Omit<SecondTarget, "projectId">) =>
      applyProjectSetting(project, core.setSecondTarget({ ...target, projectId: project.id }), "secondTarget"),
    [applyProjectSetting, core],
  );

  const turnOffSecondTarget = useCallback(
    (project: Project) => applyProjectSetting(project, core.removeSecondTarget(project.id), "secondTarget"),
    [applyProjectSetting, core],
  );

  const saveTickets = useCallback(
    (project: Project, address: string, sendComments: boolean) =>
      applyProjectSetting(project, core.setTicketSettings({ projectId: project.id, address, sendComments }), "tickets"),
    [applyProjectSetting, core],
  );

  const turnOffTickets = useCallback(
    (project: Project) => applyProjectSetting(project, core.removeTicketSettings(project.id), "tickets"),
    [applyProjectSetting, core],
  );

  const changeShareCards = useCallback(
    (project: Project, on: boolean) => {
      void applyProjectSetting(project, core.setShareCards({ projectId: project.id, on }));
    },
    [applyProjectSetting, core],
  );

  const removeLink = useCallback(
    ({ cardId }: SharedCard) => {
      setRemovingLink(cardId);
      setLinkError(null);
      core.removeCardLink(cardId)
        .then(applyView)
        .catch((cause: unknown) => {
          setLinkError({ cardId, message: errorText(cause) });
          void reload();
        })
        .finally(() => setRemovingLink(null));
    },
    [applyView, reload, core],
  );

  const rememberProjectCommand = useCallback(
    (project: Project, command: string) =>
      applyProjectSetting(project, core.rememberCommand({ projectId: project.id, command })),
    [applyProjectSetting, core],
  );

  const forgetProjectCommand = useCallback(
    (project: Project, command: string) => {
      void applyProjectSetting(project, core.forgetCommand({ projectId: project.id, command }));
    },
    [applyProjectSetting, core],
  );

  const addCheck = useCallback(
    (project: Project, command: string, minutes: number) =>
      applyProjectSetting(project, core.addProjectCheck({ projectId: project.id, command, minutes })),
    [applyProjectSetting, core],
  );

  const changeCheckMinutes = useCallback(
    (project: Project, check: ProjectCheck, minutes: number) =>
      applyProjectSetting(project, core.setCheckMinutes({ checkId: check.id, minutes })),
    [applyProjectSetting, core],
  );

  const deleteCheck = useCallback(
    (project: Project, check: ProjectCheck) => {
      void applyProjectSetting(project, core.deleteProjectCheck(check.id));
    },
    [applyProjectSetting, core],
  );

  const cleanChecks = useCallback(async (project: Project): Promise<string | null> => {
    try {
      const removed = await core.cleanCheckFolder(project.id);
      setProjectSettingError(null);
      return removed ? "The check folder is removed. The next check makes a new one." : "There is no check folder yet.";
    } catch (cause: unknown) {
      setProjectSettingError({ projectId: project.id, message: errorText(cause) });
      return null;
    }
  }, [core]);

  const startRemoveProject = useCallback((project: Project) => {
    setRemoveState(confirmProjectRemove(project.id));
  }, []);

  const cancelRemoveProject = useCallback(() => {
    setRemoveState(clearProjectRemove());
  }, []);

  const removeKey = useCallback(() => {
    setKeyError(null);
    core.removeAnthropicKey()
      .then((next) => {
        applyView(next);
        setKeyError(null);
      })
      .catch((cause: unknown) => setKeyError(errorText(cause)));
  }, [applyView, core]);

  const copySignInCommand = useCallback((command: string) => {
    void navigator.clipboard.writeText(command);
  }, []);

  return {
    view,
    actionError: actionError ?? readError,
    newProjectPath,
    addProjectError,
    removeState,
    projectSettingError,
    keyError,
    reload,
    changeAssistantAgent,
    changeReviewerAgent,
    changeSwitch,
    changeProjectAgent,
    changeWorkerLocation,
    changeFinishMode,
    saveSecondTarget,
    turnOffSecondTarget,
    saveTickets,
    turnOffTickets,
    changeShareCards,
    removingLink,
    linkError,
    removeLink,
    addProjectPath,
    pickProjectFolder,
    confirmRemoveProject,
    changeCare,
    changeReviewerModel,
    changeBuilderModel,
    rememberProjectCommand,
    forgetProjectCommand,
    addCheck,
    changeCheckMinutes,
    deleteCheck,
    cleanChecks,
    startRemoveProject,
    cancelRemoveProject,
    removeKey,
    copySignInCommand,
    setNewProjectPath,
  };
}
