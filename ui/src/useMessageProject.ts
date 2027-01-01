import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import type { OtherComputer, Project } from "@contract";

import { projectLabel } from "./projectLabel";

export const LAST_PROJECT_KEY = "crewdeck.lastMessageProject";

function readLastProject(): string | null {
  try {
    return window.localStorage.getItem(LAST_PROJECT_KEY);
  } catch {
    return null;
  }
}

function saveLastProject(projectId: string) {
  try {
    window.localStorage.setItem(LAST_PROJECT_KEY, projectId);
  } catch {
    return;
  }
}

export function resolveProject(
  projects: Project[],
  chosenId: string | null,
  lastSentId: string | null,
): Project | null {
  const byId = (id: string | null) => projects.find((project) => project.id === id);
  return byId(chosenId) ?? byId(lastSentId) ?? projects[0] ?? null;
}

export function removedNotice(removed: string, next: string): string {
  return `${removed} was removed. Messages now go to ${next}.`;
}

export interface Announcement {
  count: number;
  text: string;
}

const NO_PROJECTS: Project[] = [];

export function useMessageProject(
  loaded: Project[] | undefined,
  computerOf: (projectId: string) => OtherComputer | null,
  onRemoved: (notice: string) => void,
) {
  const projects = loaded ?? NO_PROJECTS;
  const [chosenId, setChosenId] = useState<string | null>(null);
  const [lastSentId, setLastSentId] = useState(readLastProject);
  const [announcement, setAnnouncement] = useState<Announcement>({ count: 0, text: "" });
  const project = resolveProject(projects, chosenId, lastSentId);
  const label = useMemo(() => project && projectLabel(project, projects, computerOf), [project, projects, computerOf]);
  const previous = useRef<{ id: string; name: string } | null>(null);
  const removed = useRef<{ id: string; notice: string | null } | null>(null);

  const announce = useCallback((text: string) => {
    setAnnouncement((current) => ({ count: current.count + 1, text }));
  }, []);

  useEffect(() => {
    const before = previous.current;
    const showsChoice = project !== null && project.id === chosenId;
    const lost = before && !showsChoice && !projects.some((candidate) => candidate.id === before.id) ? before : null;
    if (lost) {
      removed.current = { id: lost.id, notice: null };
    }
    if (!project || !label) {
      return;
    }
    previous.current = { id: project.id, name: label.full };
    if (lost) {
      const notice = removedNotice(lost.name, label.full);
      removed.current = { id: lost.id, notice };
      setChosenId(project.id);
      onRemoved(notice);
      announce(notice);
    }
  }, [projects, project, label, chosenId, onRemoved, announce]);

  const sent = useCallback(
    (projectId: string, said: string) => {
      saveLastProject(projectId);
      setLastSentId(projectId);
      announce(said);
    },
    [announce],
  );

  const choose = useCallback((projectId: string) => {
    removed.current = null;
    setChosenId(projectId);
  }, []);

  const wasFor = (projectId: string | null) =>
    projectId !== null && (project?.id === projectId || removed.current?.id === projectId);

  const whyMoved = () => removed.current?.notice ?? null;

  return { projects, project, label, announcement, announce, choose, wasFor, whyMoved, sent };
}
