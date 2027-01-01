import type { MessageSent, OtherComputer, SubmitText } from "@contract";

import { sendToComputer, submitText } from "./ipc";

export async function sendMessage(computer: OtherComputer | null, message: SubmitText): Promise<MessageSent> {
  if (computer !== null) {
    return sendToComputer({ computerId: computer.id, message });
  }
  await submitText(message);
  return "arrived";
}
