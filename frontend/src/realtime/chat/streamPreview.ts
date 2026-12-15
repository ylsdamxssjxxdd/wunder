// Projection offsets use UTF-16 units, but each durable preview is limited in UTF-8 bytes.
export const PREVIEW_BYTES = 2048;
const encoder = new TextEncoder();
const scratch = new Uint8Array(PREVIEW_BYTES);

export function previewHead(text: string): string {
  const { read } = encoder.encodeInto(text, scratch);
  return text.slice(0, read);
}

// Only visit the bounded suffix, even if a single coalesced frame contains a large body.
export function previewTail(text: string): string {
  let start = text.length;
  let remaining = PREVIEW_BYTES;
  while (start && remaining) {
    let at = start - 1;
    const unit = text.charCodeAt(at);
    if (unit >= 0xdc00 && unit <= 0xdfff && at > 0) {
      const previous = text.charCodeAt(at - 1);
      if (previous >= 0xd800 && previous <= 0xdbff) at--;
    }
    const bytes = start - at === 2 ? 4 : unit < 0x80 ? 1 : unit < 0x800 ? 2 : 3;
    if (bytes > remaining) break;
    remaining -= bytes;
    start = at;
  }
  return text.slice(start);
}
