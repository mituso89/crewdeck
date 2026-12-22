import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import type { AgentKind, CareLevel, Project, SettingsView, WorkerLocation } from "@contract";

import {
  addProject,
  chooseProjectFolder,
  errorText,
  removeAnthropicKey,
  removeProject,
  setAgentModel,
  setAssistantAgent,
  setProjectAgent,
  setProjectCare,
  setProjectReviewerModel,
  setProjectWorkerLocation,
  setReviewerAgent,
  settings,
} from "./ipc";
import { clearProjectRemove, confirmProjectRemove, failProjectRemove, type ProjectSettingError } from "./settingsState";

export function useSettingsActions() {
  const [view, setView] = useState<SettingsView | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [newProjectPath, setNewProjectPath] = useState("");
  const [addProjectError, setAddProjectError] = useState<string | null>(null);
  const [removeState, setRemoveState] = useState(clearProjectRemove());
  const [projectSettingError, setProjectSettingError] = useState<ProjectSettingError | null>(null);
  const [keyError, setKeyError] = useState<string | null>(null);

  const applied = useRef(0);

  const reload = useCallback(async () => {
    try {
      let before: number;
      let next: SettingsView;
      do {
        before = applied.current;
        next = await settings();
      } while (before !== applied.current);
      setView(next);
    } catch (cause: unknown) {
      setActionError(errorText(cause));
    }
  }, []);

  useEffect(() => {
    void reload();
  }, [reload]);

  const applyView = useCallback((next: SettingsView) => {
    applied.current += 1;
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
        .catch((cause: unknown) => {
          setAddProjectError(errorText(cause));
          void reload();
        });
    },
    [applyView, reload],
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
    reload,
    changeModel,
    changeAssistantAgent,
    changeReviewerAgent,
    changeProjectAgent,
    changeWorkerLocation,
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
