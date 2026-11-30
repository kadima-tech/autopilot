import assert from "node:assert/strict";
import { test } from "node:test";
import { CORE_TOOL_HANDLERS } from "./tools";
import { VIRTUAL_DESKTOP_DEFAULT_IMAGE, isVirtualDesktopOp, projectVirtualDesktop } from "./virtual-desktop";

test("the virtual desktop is off unless the project turned it on", () => {
  assert.deepEqual(projectVirtualDesktop(undefined), { enabled: false, image: VIRTUAL_DESKTOP_DEFAULT_IMAGE });
  assert.deepEqual(projectVirtualDesktop({}), { enabled: false, image: VIRTUAL_DESKTOP_DEFAULT_IMAGE });
  assert.equal(projectVirtualDesktop({ virtualDesktop: { enabled: "yes" } }).enabled, false);
  assert.equal(projectVirtualDesktop({ virtualDesktop: true }).enabled, false);
  assert.equal(projectVirtualDesktop({ virtualDesktop: { enabled: true } }).enabled, true);
});

test("a project may name its own guest image", () => {
  assert.equal(projectVirtualDesktop({ virtualDesktop: { enabled: true, image: "  my/image:1 " } }).image, "my/image:1");
  assert.equal(projectVirtualDesktop({ virtualDesktop: { enabled: true, image: " " } }).image, VIRTUAL_DESKTOP_DEFAULT_IMAGE);
});

test("desktop is a core tool and its operations are closed", () => {
  assert.ok((CORE_TOOL_HANDLERS as readonly string[]).includes("desktop"));
  assert.ok(isVirtualDesktopOp("screenshot"));
  assert.ok(!isVirtualDesktopOp("format-disk"));
});
