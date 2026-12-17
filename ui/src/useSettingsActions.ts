import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import type { AgentKind, ClaudeSignIn, Project, SettingsView } from "@contract";

import {
  addProject,
  chooseProjectFolder,
  removeAnthropicKey,
  removeProject,
  saveAnthropicKey,
  setAgentModel,
  setClaudeSignIn,
  settings,
} from "./ipc";
import { clearProjectRemove, confirmProjectRemove, failProjectRemove } from "./settingsState";

export function errorMessage(cause: unknown): string {
  if (cause instanceof Error) {
    return cause.message;
  }
  if (typeof cause === "object" && cause !== null && "message" in cause) {
    return String(cause.message);
  }
  return String(cause);
}

export function useSettingsActions(runChecks: () => void) {
  const [view, setView] = useState<SettingsView | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [newProjectPath, setNewProjectPath] = useState("");
  const [addProjectError, setAddProjectError] = useState<string | null>(null);
  const [removeState, setRemoveState] = useState(clearProjectRemove());
  const [keyEditorOpen, setKeyEditorOpen] = useState(false);
  const [keyError, setKeyError] = useState<string | null>(null);
  const keyInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    settings()
      .then(setView)
      .catch((cause: unknown) => setActionError(errorMessage(cause)));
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
    setActionError(errorMessage(cause));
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
        .catch((cause: unknown) => setAddProjectError(errorMessage(cause)));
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
      .catch((cause: unknown) => setAddProjectError(errorMessage(cause)));
  }, [addProjectPath]);

  const confirmRemoveProject = useCallback(
    (project: Project) => {
      removeProject({ projectId: project.id })
        .then((next) => {
          applyView(next);
          setRemoveState(clearProjectRemove());
        })
        .catch((cause: unknown) => {
          setRemoveState((state) => failProjectRemove(state, project.id, errorMessage(cause)));
        });
    },
    [applyView],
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
      .catch((cause: unknown) => setKeyError(errorMessage(cause)));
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
    keyEditorOpen,
    keyError,
    keyInputRef,
    savedModels,
    closeKeyEditor,
    changeClaudeSignIn,
    changeModel,
    addProjectPath,
    pickProjectFolder,
    confirmRemoveProject,
    startRemoveProject,
    cancelRemoveProject,
    saveKey,
    removeKey,
    copySignInCommand,
    openKeyEditor,
    setNewProjectPath,
  };
}
