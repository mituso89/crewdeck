import type { AttachmentType, NewAttachment } from "@contract";

export const MAX_ATTACHMENTS = 8;
export const PICTURE_MAX_BYTES = 3_500_000;
export const TEXT_MAX_BYTES = 200_000;
export const MESSAGE_MAX_BYTES = 10_000_000;
export const MESSAGE_TEXT_MAX_BYTES = 400_000;
export const LONG_PASTE_CHARS = 2_000;
export const LONG_PASTE_LINES = 40;

export interface DraftAttachment {
  key: string;
  name: string;
  mediaType: AttachmentType;
  bytes: Uint8Array;
  pastedText: boolean;
}

export function isPicture(mediaType: AttachmentType): boolean {
  return mediaType !== "text/plain";
}

export function isLongPaste(text: string): boolean {
  return text.length > LONG_PASTE_CHARS || text.split("\n").length > LONG_PASTE_LINES;
}

function startsWith(bytes: Uint8Array, start: number[], at = 0): boolean {
  return start.every((byte, index) => bytes[at + index] === byte);
}

function isBinaryByte(byte: number): boolean {
  return byte < 0x07 || (byte > 0x0d && byte < 0x20 && byte !== 0x1b) || byte === 0x7f;
}

export function textOf(bytes: Uint8Array): string | null {
  try {
    return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
  } catch {
    return null;
  }
}

export function detectType(bytes: Uint8Array): AttachmentType | null {
  if (startsWith(bytes, [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])) {
    return "image/png";
  }
  if (startsWith(bytes, [0xff, 0xd8, 0xff])) {
    return "image/jpeg";
  }
  if (textOf(bytes) !== null && !bytes.some(isBinaryByte)) {
    return "text/plain";
  }
  if (
    startsWith(bytes, [0x47, 0x49, 0x46, 0x38]) &&
    (bytes[4] === 0x37 || bytes[4] === 0x39) &&
    bytes[5] === 0x61
  ) {
    return "image/gif";
  }
  if (startsWith(bytes, [0x52, 0x49, 0x46, 0x46]) && startsWith(bytes, [0x57, 0x45, 0x42, 0x50], 8)) {
    return "image/webp";
  }
  return null;
}

export function sizeLabel(bytes: number): string {
  if (bytes < 1_000) {
    return `${bytes} B`;
  }
  if (bytes < 1_000_000) {
    return `${Math.ceil(bytes / 1_000)} KB`;
  }
  return `${(Math.ceil(bytes / 100_000) / 10).toFixed(1)} MB`;
}

export function kindLabel(mediaType: AttachmentType): string {
  return isPicture(mediaType) ? "picture" : "text file";
}

export function typeRefusal(name: string): string {
  return `"${name}" is not a PNG, JPEG, GIF or WebP picture and not a plain text file (UTF-8), so crewdeck cannot attach it.`;
}

export function sizeRefusal(name: string, mediaType: AttachmentType, size: number): string | null {
  if (size === 0) {
    return `"${name}" is empty.`;
  }
  const [kind, limit] = isPicture(mediaType) ? ["a picture", PICTURE_MAX_BYTES] : ["a text file", TEXT_MAX_BYTES];
  return size > limit
    ? `"${name}" is ${sizeLabel(size)}, and ${kind} can be at most ${sizeLabel(limit)}.`
    : null;
}

export function roomRefusal(items: DraftAttachment[], next: DraftAttachment): string | null {
  if (items.length >= MAX_ATTACHMENTS) {
    return `"${next.name}" was not attached: a message can have at most ${MAX_ATTACHMENTS} attachments.`;
  }
  const all = [...items, next];
  const size = (list: DraftAttachment[]) => list.reduce((sum, item) => sum + item.bytes.length, 0);
  if (!isPicture(next.mediaType) && size(all.filter((item) => !isPicture(item.mediaType))) > MESSAGE_TEXT_MAX_BYTES) {
    return `"${next.name}" was not attached: a message can have at most ${sizeLabel(MESSAGE_TEXT_MAX_BYTES)} of text files.`;
  }
  if (size(all) > MESSAGE_MAX_BYTES) {
    return `"${next.name}" was not attached: a message can have at most ${sizeLabel(MESSAGE_MAX_BYTES)} of attachments.`;
  }
  return null;
}

export function pastedTextName(items: DraftAttachment[]): string {
  const names = new Set(items.map((item) => item.name));
  let number = 1;
  while (names.has(`Pasted text ${number}.txt`)) {
    number += 1;
  }
  return `Pasted text ${number}.txt`;
}

const CHUNK = 0x8000;

export function toBase64(bytes: Uint8Array): string {
  let binary = "";
  for (let at = 0; at < bytes.length; at += CHUNK) {
    binary += String.fromCharCode(...bytes.subarray(at, at + CHUNK));
  }
  return btoa(binary);
}

export function fromBase64(base64: string): Uint8Array {
  return Uint8Array.from(atob(base64), (char) => char.charCodeAt(0));
}

export function toNewAttachments(items: DraftAttachment[]): NewAttachment[] {
  return items.map((item) => ({ name: item.name, base64: toBase64(item.bytes) }));
}

export function pictureUrl(mediaType: AttachmentType, base64: string): string {
  return `data:${mediaType};base64,${base64}`;
}

export function sentLine(text: string, names: string[]): string {
  if (names.length === 0) {
    return text;
  }
  const files = names.length === 1 ? names[0] : `${names[0]} and ${names.length - 1} more`;
  return text ? `${text} · ${files}` : files;
}
