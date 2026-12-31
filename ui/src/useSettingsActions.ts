import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import type { AgentKind, AppSwitch, CareLevel, FinishMode, NotificationsChanged, Project, ProjectCheck, SecondTarget, SettingsView, SharedCard, WorkerLocation } from "@contract";

import {
  addProject,
  addProjectCheck,
  cardSharing,
  checkNotifications,
  chooseProjectFolder,
  cleanCheckFolder,
  deleteProjectCheck,
  errorText,
  forgetCommand,
  onNotificationsChanged,
  onStoreChanged,
  rememberCommand,
  removeAnthropicKey,
  removeCardLink,
  removeProject,
  removeSecondTarget,
  setAppSwitch,
  setAssistantAgent,
  setCheckMinutes,
  setProjectAgent,
  setProjectCare,
  setProjectBuilderModel,
  setProjectFinishMode,
  setProjectReviewerModel,
  setProjectWorkerLocation,
  setReviewerAgent,
  setSecondTarget,
  setShareCards,
  settings,
} from "./ipc";
import { clearProjectRemove, confirmProjectRemove, failProjectRemove, type ProjectSettingError, type SharedCardError } from "./settingsState";

export function useSettingsActions(onProjectAdded?: () => void) {
  const [loadedView, setView] = useState<SettingsView | null>(null);
  const [notificationChange, setNotificationChange] = useState<NotificationsChanged | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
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
        const next = await settings();
        if (before === applied.current) {
          setView(next);
        } else {
          readAgain.current = true;
        }
      }
    } catch (cause: unknown) {
      setActionError(errorText(cause));
    } finally {
      reading.current = false;
    }
  }, []);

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
    void Promise.all([follow(onNotificationsChanged(setNotificationChange)), follow(onStoreChanged(reload))])
      .then(checkNotifications)
      .catch(reportError)
      .then(reload);
    return () => {
      disposed = true;
      unlisten.forEach((off) => off());
    };
  }, [reload]);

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
    cardSharing(creatingLink).then(show, show);
    return () => {
      left = true;
    };
  }, [creatingLink, reload]);

  const view = useMemo(
    () =>
      loadedView && notificationChange ? { ...loadedView, notificationProblem: notificationChange.problem } : loadedView,
    [loadedView, notificationChange],
  );

  const applyView = useCallback((next: SettingsView) => {
    applied.current += 1;
    setView(next);
    setActionError(null);
  }, []);

  const reportActionError = useCallback((cause: unknown) => {
    setActionError(errorText(cause));
  }, []);

  const changeAssistantAgent = useCallback(
    (agent: AgentKind) => {
      setAssistantAgent({ agent }).then(applyView).catch(reportActionError);
    },
    [applyView, reportActionError],
  );

  const changeReviewerAgent = useCallback(
    (agent: AgentKind | null) => {
      setReviewerAgent({ agent }).then(applyView).catch(reportActionError);
    },
    [applyView, reportActionError],
  );

  const changeSwitch = useCallback(
    (name: AppSwitch, on: boolean) => {
      setAppSwitch({ switch: name, on }).then(applyView).catch(reportActionError);
    },
    [applyView, reportActionError],
  );

  const addProjectPath = useCallback(
    (path: string) => {
      const trimmed = path.trim();
      if (!trimmed) {
        return;
      }
      addProject({ path: trimmed })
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
    [applyView, onProjectAdded, reload],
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
      removeProject({ projectId: project.id })
        .then((next) => {
          applyView(next);
          setRemoveState(clearProjectRemove());
        })
        .catch((cause: unknown) => {
          setRemoveState((state) => failProjectRemove(state, project.id, errorText(cause)));
        });
    },
    [applyView],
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
      void applyProjectSetting(project, setProjectAgent({ projectId: project.id, agent }));
    },
    [applyProjectSetting],
  );

  const changeCare = useCallback(
    (project: Project, care: CareLevel) => {
      void applyProjectSetting(project, setProjectCare({ projectId: project.id, care }));
    },
    [applyProjectSetting],
  );

  const changeReviewerModel = useCallback(
    (project: Project, model: string | null) => {
      void applyProjectSetting(project, setProjectReviewerModel({ projectId: project.id, model }));
    },
    [applyProjectSetting],
  );

  const changeBuilderModel = useCallback(
    (project: Project, model: string | null) => {
      void applyProjectSetting(project, setProjectBuilderModel({ projectId: project.id, model }));
    },
    [applyProjectSetting],
  );

  const changeWorkerLocation = useCallback(
    (project: Project, location: string) => {
      void applyProjectSetting(
        project,
        setProjectWorkerLocation({ projectId: project.id, workerLocation: location as WorkerLocation }),
      );
    },
    [applyProjectSetting],
  );

  const changeFinishMode = useCallback(
    (project: Project, finishMode: FinishMode) => {
      applyProjectSetting(project, setProjectFinishMode({ projectId: project.id, finishMode }));
    },
    [applyProjectSetting],
  );

  const saveSecondTarget = useCallback(
    (project: Project, target: Omit<SecondTarget, "projectId">) =>
      applyProjectSetting(project, setSecondTarget({ ...target, projectId: project.id }), "secondTarget"),
    [applyProjectSetting],
  );

  const turnOffSecondTarget = useCallback(
    (project: Project) => applyProjectSetting(project, removeSecondTarget(project.id), "secondTarget"),
    [applyProjectSetting],
  );

  const changeShareCards = useCallback(
    (project: Project, on: boolean) => {
      void applyProjectSetting(project, setShareCards({ projectId: project.id, on }));
    },
    [applyProjectSetting],
  );

  const removeLink = useCallback(
    ({ cardId }: SharedCard) => {
      setRemovingLink(cardId);
      setLinkError(null);
      removeCardLink(cardId)
        .then(applyView)
        .catch((cause: unknown) => {
          setLinkError({ cardId, message: errorText(cause) });
          void reload();
        })
        .finally(() => setRemovingLink(null));
    },
    [applyView, reload],
  );

  const rememberProjectCommand = useCallback(
    (project: Project, command: string) =>
      applyProjectSetting(project, rememberCommand({ projectId: project.id, command })),
    [applyProjectSetting],
  );

  const forgetProjectCommand = useCallback(
    (project: Project, command: string) => {
      void applyProjectSetting(project, forgetCommand({ projectId: project.id, command }));
    },
    [applyProjectSetting],
  );

  const addCheck = useCallback(
    (project: Project, command: string, minutes: number) =>
      applyProjectSetting(project, addProjectCheck({ projectId: project.id, command, minutes })),
    [applyProjectSetting],
  );

  const changeCheckMinutes = useCallback(
    (project: Project, check: ProjectCheck, minutes: number) =>
      applyProjectSetting(project, setCheckMinutes({ checkId: check.id, minutes })),
    [applyProjectSetting],
  );

  const deleteCheck = useCallback(
    (project: Project, check: ProjectCheck) => {
      void applyProjectSetting(project, deleteProjectCheck(check.id));
    },
    [applyProjectSetting],
  );

  const cleanChecks = useCallback(async (project: Project): Promise<string | null> => {
    try {
      const removed = await cleanCheckFolder(project.id);
      setProjectSettingError(null);
      return removed ? "The check folder is removed. The next check makes a new one." : "There is no check folder yet.";
    } catch (cause: unknown) {
      setProjectSettingError({ projectId: project.id, message: errorText(cause) });
      return null;
    }
  }, []);

  const startRemoveProject = useCallback((project: Project) => {
    setRemoveState(confirmProjectRemove(project.id));
  }, []);

  const cancelRemoveProject = useCallback(() => {
    setRemoveState(clearProjectRemove());
  }, []);

  const removeKey = useCallback(() => {
    setKeyError(null);
    removeAnthropicKey()
      .then((next) => {
        applyView(next);
        setKeyError(null);
      })
      .catch((cause: unknown) => setKeyError(errorText(cause)));
  }, [applyView]);

  const copySignInCommand = useCallback((command: string) => {
    void navigator.clipboard.writeText(command);
  }, []);

  return {
    view,
    actionError,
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
