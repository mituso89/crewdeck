import type { Project } from "@contract";

export interface ProjectLabel {
  name: string;
  detail: string | null;
  full: string;
}

type NamedProject = Pick<Project, "id" | "name" | "repoPath">;

function pathParts(path: string): string[] {
  return path.split(/[\\/]+/).filter((part) => part !== "");
}

function distinctDetail(project: NamedProject, namesakes: NamedProject[]): string {
  const parts = pathParts(project.repoPath);
  const others = namesakes.filter((other) => other.id !== project.id).map((other) => pathParts(other.repoPath));
  for (let count = 1; count <= parts.length; count += 1) {
    const tail = parts.slice(-count).join("/");
    if (others.some((other) => other.slice(-count).join("/") === tail)) {
      continue;
    }
    const shown = parts.slice(-count);
    if (shown.length > 1 && shown[shown.length - 1] === project.name) {
      shown.pop();
    }
    return shown.join("/");
  }
  return project.repoPath;
}

export function projectLabel(project: NamedProject, projects: NamedProject[]): ProjectLabel {
  const namesakes = projects.filter((other) => other.name === project.name);
  if (namesakes.length < 2) {
    return { name: project.name, detail: null, full: project.name };
  }
  const detail = distinctDetail(project, namesakes);
  return { name: project.name, detail, full: `${project.name} (${detail})` };
}
