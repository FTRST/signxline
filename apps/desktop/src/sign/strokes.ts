// Copied from apps/signing-ui/src/adopt/strokes.ts and adapted.
import { INK } from "./image";

// `x` and `y` are both in widths of the pad, so that a change of its size keeps the form.
export interface Point {
  x: number;
  y: number;
}

export function drawStroke(context: CanvasRenderingContext2D, points: Point[], width: number) {
  const first = points[0];
  if (!first) return;
  context.beginPath();
  context.strokeStyle = context.fillStyle = INK;
  context.lineWidth = width / 150;
  context.lineCap = "round";
  if (points.length === 1) {
    context.arc(first.x * width, first.y * width, context.lineWidth / 2, 0, Math.PI * 2);
    context.fill();
    return;
  }
  context.moveTo(first.x * width, first.y * width);
  for (let index = 1; index < points.length - 1; index++) {
    const [a, b] = [points[index], points[index + 1]];
    context.quadraticCurveTo(
      a.x * width,
      a.y * width,
      ((a.x + b.x) * width) / 2,
      ((a.y + b.y) * width) / 2,
    );
  }
  const last = points[points.length - 1];
  context.lineTo(last.x * width, last.y * width);
  context.stroke();
}

export function redraw(
  canvas: HTMLCanvasElement,
  strokes: Point[][],
  width: number,
  height: number,
) {
  if (canvas.width !== width) canvas.width = width;
  if (canvas.height !== height) canvas.height = height;
  const context = canvas.getContext("2d");
  if (!context) return;
  context.clearRect(0, 0, width, height);
  for (const stroke of strokes) drawStroke(context, stroke, width);
}
