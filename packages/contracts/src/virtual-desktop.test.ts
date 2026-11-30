import assert from "node:assert/strict";
import { test } from "node:test";
import { CORE_TOOL_HANDLERS } from "./tools";
import { VIRTUAL_DESKTOP_LINUX_IMAGE, VIRTUAL_DESKTOP_MACOS_IMAGE, isVirtualDesktopOp, projectVirtualDesktop } from "./virtual-desktop";

test("the virtual desktop is off unless the project turned it on", () => {
  const off = { enabled: false, kind: "container", image: VIRTUAL_DESKTOP_LINUX_IMAGE };
  assert.deepEqual(projectVirtualDesktop(undefined), off);
  assert.deepEqual(projectVirtualDesktop({}), off);
  assert.equal(projectVirtualDesktop({ virtualDesktop: { enabled: "yes" } }).enabled, false);
  assert.equal(projectVirtualDesktop({ virtualDesktop: true }).enabled, false);
  assert.equal(projectVirtualDesktop({ virtualDesktop: { enabled: true } }).enabled, true);
});

test("the lightest kind unless the project picks another", () => {
  assert.equal(projectVirtualDesktop({ virtualDesktop: { enabled: true } }).kind, "container");
  assert.equal(projectVirtualDesktop({ virtualDesktop: { kind: "microvm" } }).kind, "microvm");
  assert.deepEqual(projectVirtualDesktop({ virtualDesktop: { kind: "macos" } }), { enabled: false, kind: "macos", image: VIRTUAL_DESKTOP_MACOS_IMAGE });
  assert.equal(projectVirtualDesktop({ virtualDesktop: { kind: "vmware" } }).kind, "container");
});

test("each family reads its own image", () => {
  const both = { image: "  my/mac:1 ", linuxImage: "my/linux:2" };
  assert.equal(projectVirtualDesktop({ virtualDesktop: { kind: "macos", ...both } }).image, "my/mac:1");
  assert.equal(projectVirtualDesktop({ virtualDesktop: { kind: "microvm", ...both } }).image, "my/linux:2");
  assert.equal(projectVirtualDesktop({ virtualDesktop: { kind: "container", image: "my/mac:1", linuxImage: " " } }).image, VIRTUAL_DESKTOP_LINUX_IMAGE);
});

test("desktop is a core tool and its operations are closed", () => {
  assert.ok((CORE_TOOL_HANDLERS as readonly string[]).includes("desktop"));
  assert.ok(isVirtualDesktopOp("screenshot"));
  assert.ok(!isVirtualDesktopOp("format-disk"));
});
