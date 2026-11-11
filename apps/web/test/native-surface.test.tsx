import assert from "node:assert/strict";
import test from "node:test";
import { readEngineeringOverride, writeEngineeringOverride } from "../src/components/NativeSurfaceNotice";

function memory() {
  const items = new Map<string, string>();
  return {
    getItem: (key: string) => items.get(key) ?? null,
    setItem: (key: string, value: string) => void items.set(key, value),
    removeItem: (key: string) => void items.delete(key),
  };
}

test("the web override persists for the session until cleared", () => {
  const storage = memory();
  assert.equal(readEngineeringOverride(storage), false);
  writeEngineeringOverride(true, storage);
  assert.equal(readEngineeringOverride(storage), true);
  writeEngineeringOverride(false, storage);
  assert.equal(readEngineeringOverride(storage), false);
});

test("unavailable storage reads as no override and never throws", () => {
  const broken = {
    getItem: () => {
      throw new Error("denied");
    },
    setItem: () => {
      throw new Error("denied");
    },
    removeItem: () => {
      throw new Error("denied");
    },
  };
  assert.equal(readEngineeringOverride(broken), false);
  assert.doesNotThrow(() => writeEngineeringOverride(true, broken));
  assert.equal(readEngineeringOverride(null), false);
});
