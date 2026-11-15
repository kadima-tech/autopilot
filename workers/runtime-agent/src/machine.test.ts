import assert from "node:assert/strict";
import test from "node:test";
import { parseIoregPlatformUuid } from "./machine";

test("the platform UUID is read from ioreg output, and absent output yields nothing", () => {
  const output = `+-o J316sAP  <class IOPlatformExpertDevice>
    {
      "IOPlatformSerialNumber" = "XXXXXXXXXX"
      "IOPlatformUUID" = "6F1C2A5E-0B9D-4C8E-9F3A-2D7E1B4C5A60"
    }`;
  assert.equal(parseIoregPlatformUuid(output), "6F1C2A5E-0B9D-4C8E-9F3A-2D7E1B4C5A60");
  assert.equal(parseIoregPlatformUuid("no uuid here"), null);
});
