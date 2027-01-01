import type { InboxMessage, OtherComputer, SubmitText } from "@contract";

import { coreOf } from "./core";

export function sendMessage(computer: OtherComputer | null, input: SubmitText): Promise<InboxMessage> {
  if (computer !== null && !computer.reachable) {
    return Promise.reject(
      new Error(`${computer.name} is out of reach, so your message was not sent. Send it again when it is connected.`),
    );
  }
  return coreOf(computer).submitText(input);
}
