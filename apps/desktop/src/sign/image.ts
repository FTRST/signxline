// Copied from apps/signing-ui/src/adopt/image.ts and adapted.

// Dark in both colour schemes, because a page of a document is always white.
export const INK = "#000000";

const MAX_WIDTH = 1600;
const MAX_HEIGHT = 600;
// The app takes 4 MiB, but the image goes to it as text and is in every copy.
const MAX_BYTES = 1024 * 1024;

export function scale(
  width: number,
  height: number,
  ratio = Math.min(1, MAX_WIDTH / width, MAX_HEIGHT / height),
): [number, number] {
  return [Math.max(1, Math.floor(width * ratio)), Math.max(1, Math.floor(height * ratio))];
}

function newCanvas(width: number, height: number) {
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  const context = canvas.getContext("2d");
  if (!context) throw new Error("no canvas");
  return { canvas, context };
}

// The part that has ink.
export function crop(image: ImageData) {
  const { width, height } = image;
  let [left, right, top, bottom] = [width, -1, height, -1];
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      if (!image.data[(y * width + x) * 4 + 3]) continue;
      left = Math.min(left, x);
      right = Math.max(right, x);
      top = Math.min(top, y);
      bottom = y;
    }
  }
  if (right < 0) throw new Error("empty");
  return { left, top, width: right - left + 1, height: bottom - top + 1 };
}

// Reads the source before it returns, so that can be changed at once.
export async function toPng(source: HTMLCanvasElement): Promise<Blob> {
  const original = newCanvas(source.width, source.height);
  original.context.drawImage(source, 0, 0);
  const image = original.context.getImageData(0, 0, source.width, source.height);
  const { left, top, width, height } = crop(image);
  const [outWidth, outHeight] = scale(width, height);
  let out = newCanvas(outWidth, outHeight);
  out.context.drawImage(original.canvas, left, top, width, height, 0, 0, outWidth, outHeight);
  // This gives the memory back.
  original.canvas.width = 0;
  for (;;) {
    const { canvas } = out;
    const png = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, "image/png"));
    if (!png) throw new Error("encode");
    if (png.size <= MAX_BYTES) return png;
    if (canvas.width === 1 && canvas.height === 1) throw new Error("size");
    const smaller = newCanvas(...scale(canvas.width, canvas.height, 0.75));
    smaller.context.drawImage(canvas, 0, 0, smaller.canvas.width, smaller.canvas.height);
    out = smaller;
  }
}
