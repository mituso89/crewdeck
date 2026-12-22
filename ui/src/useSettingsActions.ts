import { useCallback, useEffect, useMemo, useState } from "react";

import type { AgentKind, AppSwitch, CareLevel, FinishMode, Project, SettingsView, WorkerLocation } from "@contract";

import {
  addProject,
  chooseProjectFolder,
  errorText,
  onNotificationsChanged,
  removeAnthropicKey,
  removeProject,
  setAgentModel,
  setAppSwitch,
  setProjectAgent,
  setProjectCare,
  setProjectFinishMode,
  setProjectReviewerModel,
  setProjectWorkerLocation,
  settings,
} from "./ipc";
import { clearProjectRemove, confirmProjectRemove, failProjectRemove, type ProjectSettingError } from "./settingsState";

export function useSettingsActions() {
  const [loadedView, setView] = useState<SettingsView | null>(null);
  const [notificationsUnavailable, setNotificationsUnavailable] = useState<boolean | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [newProjectPath, setNewProjectPath] = useState("");
  const [addProjectError, setAddProjectError] = useState<string | null>(null);
  const [removeState, setRemoveState] = useState(clearProjectRemove());
  const [projectSettingError, setProjectSettingError] = useState<ProjectSettingError | null>(null);
  const [keyError, setKeyError] = useState<string | null>(null);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    const reportError = (cause: unknown) => setActionError(errorText(cause));
    onNotificationsChanged(({ unavailable }) => setNotificationsUnavailable(unavailable))
      .then((off) => {
        if (disposed) {
          off();
        } else {
          unlisten = off;
        }
      })
      .catch(reportError)
      .then(settings)
      .then(setView)
      .catch(reportError);
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  const view = useMemo(
    () =>
      loadedView && notificationsUnavailable !== null ? { ...loadedView, notificationsUnavailable } : loadedView,
    [loadedView, notificationsUnavailable],
  );

  const applyView = useCallback((next: SettingsView) => {
    setView(next);
    setActionError(null);
  }, []);

  const reportActionError = useCallback((cause: unknown) => {
    setActionError(errorText(cause));
  }, []);

  const changeModel = useCallback(
    (agent: AgentKind, value: string) => {
      setAgentModel({ agent, model: value || null }).then(applyView).catch(reportActionError);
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
        })
        .catch((cause: unknown) => setAddProjectError(errorText(cause)));
    },
    [applyView],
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
    (project: Project, pending: Promise<SettingsView>) => {
      pending
        .then((next) => {
          applyView(next);
          setProjectSettingError(null);
        })
        .catch((cause: unknown) => {
          setProjectSettingError({ projectId: project.id, message: errorText(cause) });
        });
    },
    [applyView],
  );

  const changeProjectAgent = useCallback(
    (project: Project, agent: AgentKind) => {
      applyProjectSetting(project, setProjectAgent({ projectId: project.id, agent }));
    },
    [applyProjectSetting],
  );

  const changeCare = useCallback(
    (project: Project, care: CareLevel) => {
      applyProjectSetting(project, setProjectCare({ projectId: project.id, care }));
    },
    [applyProjectSetting],
  );

  const changeReviewerModel = useCallback(
    (project: Project, model: string | null) => {
      applyProjectSetting(project, setProjectReviewerModel({ projectId: project.id, model }));
    },
    [applyProjectSetting],
  );

  const changeWorkerLocation = useCallback(
    (project: Project, location: string) => {
      applyProjectSetting(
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

  const savedModels = useMemo(() => {
    const models: Partial<Record<AgentKind, string | null>> = {};
    for (const model of view?.agentModels ?? []) {
      models[model.agent] = model.model;
    }
    return models;
  }, [view]);

  return {
    view,
    actionError,
    newProjectPath,
    addProjectError,
    removeState,
    projectSettingError,
    keyError,
    savedModels,
    changeModel,
    changeSwitch,
    changeProjectAgent,
    changeWorkerLocation,
    changeFinishMode,
    addProjectPath,
    pickProjectFolder,
    confirmRemoveProject,
    changeCare,
    changeReviewerModel,
    startRemoveProject,
    cancelRemoveProject,
    removeKey,
    copySignInCommand,
    setNewProjectPath,
  };
}
