import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import type { AgentKind, CareLevel, ClaudeSignIn, Project, SettingsView, WorkerLocation } from "@contract";

import {
  addProject,
  chooseProjectFolder,
  errorText,
  removeAnthropicKey,
  removeProject,
  saveAnthropicKey,
  setAgentModel,
  setClaudeSignIn,
  setProjectAgent,
  setProjectCare,
  setProjectReviewerModel,
  setProjectWorkerLocation,
  settings,
} from "./ipc";
import { clearProjectRemove, confirmProjectRemove, failProjectRemove, type ProjectSettingError } from "./settingsState";

export function useSettingsActions(runChecks: () => void) {
  const [view, setView] = useState<SettingsView | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [newProjectPath, setNewProjectPath] = useState("");
  const [addProjectError, setAddProjectError] = useState<string | null>(null);
  const [removeState, setRemoveState] = useState(clearProjectRemove());
  const [projectSettingError, setProjectSettingError] = useState<ProjectSettingError | null>(null);
  const [keyEditorOpen, setKeyEditorOpen] = useState(false);
  const [keyError, setKeyError] = useState<string | null>(null);
  const keyInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    settings()
      .then(setView)
      .catch((cause: unknown) => setActionError(errorText(cause)));
  }, []);

  const closeKeyEditor = useCallback(() => {
    if (keyInputRef.current) {
      keyInputRef.current.value = "";
    }
    setKeyEditorOpen(false);
    setKeyError(null);
  }, []);

  const applyView = useCallback((next: SettingsView) => {
    setView(next);
    setActionError(null);
  }, []);

  const reportActionError = useCallback((cause: unknown) => {
    setActionError(errorText(cause));
  }, []);

  const changeClaudeSignIn = useCallback(
    (value: string) => {
      setClaudeSignIn(value as ClaudeSignIn)
        .then((next) => {
          applyView(next);
          if (next.claudeSignIn === "subscription") {
            closeKeyEditor();
          }
          runChecks();
        })
        .catch(reportActionError);
    },
    [applyView, closeKeyEditor, reportActionError, runChecks],
  );

  const changeModel = useCallback(
    (agent: AgentKind, value: string) => {
      setAgentModel({ agent, model: value || null }).then(applyView).catch(reportActionError);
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

  const startRemoveProject = useCallback((project: Project) => {
    setRemoveState(confirmProjectRemove(project.id));
  }, []);

  const cancelRemoveProject = useCallback(() => {
    setRemoveState(clearProjectRemove());
  }, []);

  const saveKey = useCallback(() => {
    const input = keyInputRef.current;
    const key = input?.value ?? "";
    saveAnthropicKey(key)
      .then((next) => {
        applyView(next);
        if (input) {
          input.value = "";
        }
        setKeyEditorOpen(false);
        setKeyError(null);
        runChecks();
      })
      .catch((cause: unknown) => setKeyError(errorText(cause)));
  }, [applyView, runChecks]);

  const removeKey = useCallback(() => {
    removeAnthropicKey()
      .then((next) => {
        applyView(next);
        runChecks();
      })
      .catch(reportActionError);
  }, [applyView, reportActionError, runChecks]);

  const copySignInCommand = useCallback((command: string) => {
    void navigator.clipboard.writeText(command);
  }, []);

  const openKeyEditor = useCallback(() => {
    setKeyEditorOpen(true);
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
    keyEditorOpen,
    keyError,
    keyInputRef,
    savedModels,
    closeKeyEditor,
    changeClaudeSignIn,
    changeModel,
    changeProjectAgent,
    addProjectPath,
    pickProjectFolder,
    confirmRemoveProject,
    changeCare,
    changeReviewerModel,
    startRemoveProject,
    cancelRemoveProject,
    saveKey,
    removeKey,
    copySignInCommand,
    openKeyEditor,
    setNewProjectPath,
  };
}
