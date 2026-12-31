import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { UpdateState } from "../api";
import { later } from "../test/document";
import { updateEnded } from "./update";

// Takes the place of the Rust side.
const invoke = vi.hoisted(() => vi.fn<(command: string) => Promise<unknown>>());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

let answer: () => unknown;

beforeEach(() => {
  vi.useFakeTimers();
  answer = () => ({ state: "idle" });
  invoke.mockReset();
  invoke.mockImplementation(async (command) => {
    if (command !== "get_update_state") throw new Error(`unexpected command: ${command}`);
    return answer();
  });
});

// Each test lets the loop end, because the next one would wait for the same.
afterEach(() => {
  vi.useRealTimers();
});

function wait() {
  const ended = vi.fn();
  void updateEnded().then(ended);
  return ended;
}

test("waits a second before it asks", async () => {
  const ended = wait();
  await vi.advanceTimersByTimeAsync(999);
  expect(invoke).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(1);
  expect(invoke).toHaveBeenCalledTimes(1);
  expect(ended).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(5000);
  expect(invoke).toHaveBeenCalledTimes(1);
});

test.each<UpdateState>([
  { state: "idle" },
  { state: "checking" },
  { state: "available", version: "1.3.0", notes: null },
  { state: "failed", error: { kind: "installFailed" } },
  { state: "unfinished" },
])("ends with $state, and not before", async (end) => {
  answer = () => ({ state: "downloading", percent: 1 });
  const ended = wait();
  await vi.advanceTimersByTimeAsync(3000);
  expect(invoke).toHaveBeenCalledTimes(3);
  answer = () => ({ state: "installing" });
  await vi.advanceTimersByTimeAsync(2000);
  expect(invoke).toHaveBeenCalledTimes(5);
  expect(ended).not.toHaveBeenCalled();

  answer = () => end;
  await vi.advanceTimersByTimeAsync(1000);
  expect(ended).toHaveBeenCalledTimes(1);
});

test("two callers share one question at a time", async () => {
  const first = wait();
  await vi.advanceTimersByTimeAsync(500);
  const second = wait();
  const question = later<UpdateState>();
  answer = () => question.promise;
  await vi.advanceTimersByTimeAsync(5000);
  expect(invoke).toHaveBeenCalledTimes(1);

  answer = () => ({ state: "idle" });
  question.resolve({ state: "installing" });
  await vi.advanceTimersByTimeAsync(999);
  expect(invoke).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(1);
  expect(invoke).toHaveBeenCalledTimes(2);
  expect(first).toHaveBeenCalledTimes(1);
  expect(second).toHaveBeenCalledTimes(1);
});

test("a question that fails is asked again", async () => {
  answer = () => {
    throw "refused";
  };
  const ended = wait();
  await vi.advanceTimersByTimeAsync(2000);
  expect(invoke).toHaveBeenCalledTimes(2);
  expect(ended).not.toHaveBeenCalled();
  answer = () => ({ state: "idle" });
  await vi.advanceTimersByTimeAsync(1000);
  expect(ended).toHaveBeenCalledTimes(1);
});

test("the next update is waited for from the beginning", async () => {
  wait();
  await vi.advanceTimersByTimeAsync(1000);
  const ended = wait();
  await vi.advanceTimersByTimeAsync(0);
  expect(ended).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(1000);
  expect(ended).toHaveBeenCalledTimes(1);
  expect(invoke).toHaveBeenCalledTimes(2);
});
