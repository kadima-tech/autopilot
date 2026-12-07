import assert from "node:assert/strict";
import test from "node:test";
import { normalizeRemoteUrl, organizationFromRemote } from "./conductor";

test("organizationFromRemote understands https, scp and ssh remotes", () => {
  assert.equal(organizationFromRemote("https://github.com/kadima-tech/back-office.git"), "kadima-tech");
  assert.equal(organizationFromRemote("git@github.com:kadima-tech/storefront.git"), "kadima-tech");
  assert.equal(organizationFromRemote("ssh://git@gitlab.com/veedstudio/app.git"), "veedstudio");
  assert.equal(organizationFromRemote("https://gitlab.com/group/subgroup/repo.git"), "group");
  assert.equal(organizationFromRemote("/Volumes/Code/acme/back-office"), null);
  assert.equal(organizationFromRemote(null), null);
});

test("normalizeRemoteUrl makes equivalent spellings compare equal", () => {
  assert.equal(
    normalizeRemoteUrl("https://github.com/Kadima-Tech/Back-Office.git"),
    normalizeRemoteUrl("git@github.com:kadima-tech/back-office.git"),
  );
  assert.notEqual(
    normalizeRemoteUrl("https://github.com/kadima-tech/back-office.git"),
    normalizeRemoteUrl("https://github.com/kadima-tech/storefront.git"),
  );
});
