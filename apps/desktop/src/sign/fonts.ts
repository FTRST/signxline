/// <reference types="vite/client" />
// Copied from apps/signing-ui/src/adopt/fonts.ts and adapted.

// Not inline, however small: the content policy allows no `data:` address.
import pacifico from "./fonts/Pacifico.woff2?url&no-inline";
import sacramento from "./fonts/Sacramento.woff2?url&no-inline";
import yellowtail from "./fonts/Yellowtail.woff2?url&no-inline";

const SCRIPTS = { Pacifico: pacifico, Sacramento: sacramento, Yellowtail: yellowtail };
type Script = keyof typeof SCRIPTS;
export type Face = Script | "sans-serif" | "serif";

// The files of the script fonts have only these characters.
export function choices(text: string, loaded: readonly Face[]): Face[] {
  const script = /^[a-zA-Z ]+$/.test(text) ? loaded : [];
  return [...script, "sans-serif", "serif"];
}

const loaded = new Set<Script>();

// The script fonts that can be used. The others are always there.
export async function scripts(): Promise<Face[]> {
  for (const name of Object.keys(SCRIPTS) as Script[]) {
    if (loaded.has(name)) continue;
    try {
      const face = await new FontFace(name, `url("${SCRIPTS[name]}")`).load();
      document.fonts.add(face);
      loaded.add(name);
    } catch {
      // The fonts of the system are left.
    }
  }
  return [...loaded];
}

// Whether the font has no picture for one of the characters. A browser takes another font
// then or draws a box, and it can leave a character that doesn't exist blank.
export function missingGlyph(text: string, face: Face): boolean {
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = 80;
  const context = canvas.getContext("2d", { willReadFrequently: true });
  if (!context) return true;
  context.font = `48px ${face}`;
  const pixels = (character: string) => {
    context.clearRect(0, 0, 80, 80);
    context.fillText(character, 8, 56);
    return context.getImageData(0, 0, 80, 80).data;
  };
  const boxes = ["\u0378", "\uffff", "\u{10fffd}"]
    .map(pixels)
    .filter((data) => data.some(Boolean));
  let visible = false;
  for (const character of new Set(text)) {
    if (/\s/u.test(character)) continue;
    const data = pixels(character);
    if (!data.some(Boolean)) {
      if (/[\p{M}\p{Cf}\p{Default_Ignorable_Code_Point}]/u.test(character)) continue;
      return true;
    }
    const isBox = boxes.some((box) => data.every((value, index) => value === box[index]));
    if (isBox || /\p{Cn}/u.test(character)) return true;
    visible = true;
  }
  return !visible;
}
