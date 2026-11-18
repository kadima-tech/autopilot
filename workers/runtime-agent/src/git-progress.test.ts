import assert from "node:assert/strict";
import test from "node:test";
import { gitProgressMessage, gitProgressReporter, parseGitProgress, remoteLabel } from "./git-progress";

test("git's progress lines are read into a phase, a percentage and what was received", () => {
  assert.deepEqual(parseGitProgress("Receiving objects:  42% (301234/716106), 1.21 GiB | 7.10 MiB/s"), {
    phase: "downloading",
    percent: 42,
    received: "1.2 GB",
    rate: "7.1 MB/s",
  });
  assert.deepEqual(parseGitProgress("Receiving objects:   3% (21484/716106), 48.00 MiB | 512.00 KiB/s"), {
    phase: "downloading",
    percent: 3,
    received: "48 MB",
    rate: "512 KB/s",
  });
  assert.deepEqual(parseGitProgress("Receiving objects: 100% (716106/716106), 2.87 GiB | 6.44 MiB/s, done."), {
    phase: "downloading",
    percent: 100,
    received: "2.9 GB",
    rate: "6.4 MB/s",
  });
  assert.deepEqual(parseGitProgress("Receiving objects:   0% (1/716106)"), { phase: "downloading", percent: 0 });
  assert.deepEqual(parseGitProgress("Resolving deltas:  80% (400123/500154)"), { phase: "unpacking", percent: 80 });
  assert.deepEqual(parseGitProgress("Unpacking objects: 100% (3/3), 250 bytes | 250.00 KiB/s, done."), {
    phase: "unpacking",
    percent: 100,
    received: "250 bytes",
    rate: "250 KB/s",
  });
  assert.deepEqual(parseGitProgress("remote: Compressing objects:  17% (20401/120003)"), { phase: "preparing", percent: 17 });
  assert.equal(parseGitProgress("remote: Enumerating objects: 716106, done."), null);
  assert.equal(parseGitProgress("From https://github.com/acme/app"), null);
  assert.equal(parseGitProgress("fatal: early EOF"), null);
});

test("progress is worded for a person", () => {
  const what = "app from GitHub";
  assert.equal(
    gitProgressMessage(parseGitProgress("Receiving objects:  42% (301234/716106), 1.21 GiB | 7.10 MiB/s")!, what),
    "Downloading app from GitHub · 42% · 1.2 GB received · 7.1 MB/s",
  );
  assert.equal(gitProgressMessage(parseGitProgress("Resolving deltas:  80% (400/500)")!, what), "Unpacking · 80%");
  assert.equal(
    gitProgressMessage(parseGitProgress("remote: Counting objects:  10% (1/10)")!, what),
    "Preparing to download app from GitHub · 10%",
  );
});

test("a reporter emits on a phase change and otherwise at most once per interval", () => {
  const emitted: string[] = [];
  let clock = 1_000_000;
  const feed = gitProgressReporter("app from GitHub", (message) => emitted.push(message), () => clock, 5_000);

  // Carriage returns redraw the line, and a chunk can end in the middle of one.
  feed("remote: Enumerating objects: 716106, done.\nReceiving objects:   1% (7162/716106), 10.00 MiB | 9.00 MiB/s\rReceiving objects:   2% (14323/716106), 20.");
  assert.deepEqual(emitted, ["Downloading app from GitHub · 1% · 10 MB received · 9 MB/s"]);

  clock += 4_000;
  feed("00 MiB | 9.00 MiB/s\rReceiving objects:  20% (143222/716106), 500.00 MiB | 8.00 MiB/s\r");
  assert.equal(emitted.length, 1, "nothing more within the interval");

  clock += 1_000;
  feed("Receiving objects:  42% (301234/716106), 1.21 GiB | 7.10 MiB/s\rReceiving objects:  43% (307926/716106), 1.24 GiB | 7.10 MiB/s\r");
  assert.deepEqual(emitted.slice(1), ["Downloading app from GitHub · 42% · 1.2 GB received · 7.1 MB/s"]);

  clock += 10;
  feed("Receiving objects: 100% (716106/716106), 2.87 GiB | 6.44 MiB/s, done.\nResolving deltas:   0% (0/500154)\rResolving deltas:  80% (400123/500154)\r");
  assert.deepEqual(emitted.slice(2), ["Unpacking · 0%"], "a new phase is reported at once, the same phase is throttled");

  clock += 5_000;
  feed("Resolving deltas: 100% (500154/500154), done.\nFrom https://github.com/acme/app\n * [new branch]      main       -> origin/main\n");
  assert.deepEqual(emitted.slice(3), ["Unpacking · 100%"]);
});

test("a remote is named by its repository and host, never by its credential", () => {
  assert.equal(remoteLabel("https://github.com/acme/app.git"), "app from GitHub");
  assert.equal(remoteLabel("git@github.com:acme/app.git"), "app from GitHub");
  assert.equal(remoteLabel("https://x-access-token:s3cret@GitHub.com/acme/app"), "app from GitHub");
  assert.equal(remoteLabel("ssh://git@git.example.com:2222/team/tool.git"), "tool from git.example.com");
  assert.equal(remoteLabel("https://user:s3cret@gitlab.example.com/group/sub/tool.git"), "tool from gitlab.example.com");
  assert.equal(remoteLabel("file:///srv/forge/app.git"), "app");
  assert.equal(remoteLabel("/srv/forge/app.git"), "app");
});
