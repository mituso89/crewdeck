import type { CodeHostKind, CodeHostView } from "@contract";

import { dateTime } from "./record";
import type { RowCopy, SettingRowSpec } from "./settingsState";

export const codeHostsIntro =
  "The servers where projects that finish with a pull request live. github.com is not in this list: it works through the gh program and your own sign-in. For GitLab, on gitlab.com or on your own server, and for an Azure DevOps organization, add the address and an access token.";

interface CodeHostKindCopy {
  name: string;
  server: string;
  startAddress: string;
  exampleAddress: string;
  requests: string;
  add: RowCopy;
}

export const codeHostKinds: Record<CodeHostKind, CodeHostKindCopy> = {
  gitLab: {
    name: "GitLab",
    server: "GitLab server",
    startAddress: "gitlab.com",
    exampleAddress: "gitlab.com",
    requests: "merge requests",
    add: {
      title: "Add a GitLab server",
      sentence:
        "The token needs the api scope and the Developer role or higher in the project. crewdeck asks the server once if the token works, then keeps it with the service keys of this computer.",
    },
  },
  azureDevOps: {
    name: "Azure DevOps",
    server: "Azure DevOps organization",
    startAddress: "dev.azure.com/",
    exampleAddress: "dev.azure.com/my-organization",
    requests: "pull requests",
    add: {
      title: "Add an Azure DevOps organization",
      sentence:
        "The token needs the scope Code: Read & write, for this one organization. For tickets it also needs Work Items: Read & write. crewdeck asks Azure DevOps once if the token works, then keeps it with the service keys of this computer.",
    },
  },
};

export const codeHostKindList = Object.keys(codeHostKinds) as CodeHostKind[];

export function codeHostSentence({ kind, token }: CodeHostView): string {
  const { name } = codeHostKinds[kind];
  switch (token.kind) {
    case "saved":
      return `${name} - token saved ${dateTime(token.updatedAtMs)}`;
    case "onlyInMemory":
      return `${name} - token added`;
    case "missing":
      return `${name} - token missing`;
  }
}

export function codeHostNote({ kind, token }: CodeHostView): string | null {
  switch (token.kind) {
    case "saved":
      return null;
    case "onlyInMemory":
      return `The token is kept only until crewdeck quits, because this computer's key store could not be used: ${token.reason}. After that, add it again.`;
    case "missing":
      return `crewdeck has no token for this server, so it cannot open, read or merge its ${codeHostKinds[kind].requests}. Press Replace token to add one.`;
  }
}

export function addCodeHostRowId(kind: CodeHostKind): string {
  return `add-code-host-${kind}`;
}

export function codeHostRowSpecs(hosts: CodeHostView[]): SettingRowSpec[] {
  const keywords = ["code host", "gitlab", "azure devops", "merge request", "pull request", "access token", "server"];
  return [
    ...hosts.map((host) => ({
      id: `code-host-${host.id}`,
      section: "codeHosts" as const,
      title: host.address,
      sentence: codeHostSentence(host),
      keywords,
    })),
    ...codeHostKindList.map((kind) => ({
      id: addCodeHostRowId(kind),
      section: "codeHosts" as const,
      ...codeHostKinds[kind].add,
      keywords,
    })),
  ];
}

export function requestWords(url: string): { host: string; request: string } {
  if (/\/-\/merge_requests\/\d+$/.test(url)) {
    return { host: "GitLab", request: "Merge request" };
  }
  return {
    host: /\/_git\/.+\/pullrequest\/\d+$/.test(url) ? "Azure DevOps" : "GitHub",
    request: "Pull request",
  };
}
