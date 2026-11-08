import { spawn } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import WebSocket from "../apps/api/node_modules/ws/index.js";

const url = process.argv[2] ?? "http://127.0.0.1:5180";
const out = process.argv[3] ?? "/tmp/autopilot-shot.png";
const width = Number(process.argv[4] ?? 1440);
const height = Number(process.argv[5] ?? 900);
const waitMs = Number(process.argv[6] ?? 3500);

mkdirSync("/tmp/chrome-shot-profile", { recursive: true });

const chrome = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const child = spawn(
  chrome,
  [
    "--headless=new",
    "--no-sandbox",
    "--disable-gpu",
    "--disable-crash-reporter",
    "--use-mock-keychain",
    "--password-store=basic",
    "--disable-sync",
    "--no-service-autorun",
    "--disable-background-networking",
    "--disable-dev-shm-usage",
    "--hide-scrollbars",
    "--no-first-run",
    "--no-default-browser-check",
    "--remote-debugging-port=9333",
    "--user-data-dir=/tmp/chrome-shot-profile",
    `--window-size=${width},${height}`,
    "about:blank",
  ],
  {
    env: { ...process.env, HOME: "/tmp/chrome-home" },
    stdio: ["ignore", "ignore", "ignore"],
  },
);

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function json(pathname) {
  const res = await fetch(`http://127.0.0.1:9333${pathname}`);
  return res.json();
}

async function main() {
  for (let i = 0; i < 60; i++) {
    try {
      await json("/json/version");
      break;
    } catch {
      await sleep(250);
    }
  }

  const target = await fetch("http://127.0.0.1:9333/json/new?" + encodeURIComponent(url), { method: "PUT" }).then((r) =>
    r.json(),
  );

  const ws = new WebSocket(target.webSocketDebuggerUrl, { maxPayload: 256 * 1024 * 1024 });
  let id = 0;
  const pending = new Map();

  ws.on("message", (raw) => {
    const msg = JSON.parse(String(raw));
    if (msg.id && pending.has(msg.id)) {
      pending.get(msg.id)(msg.result);
      pending.delete(msg.id);
    }
  });

  await new Promise((resolve) => ws.once("open", resolve));

  const send = (method, params = {}) =>
    new Promise((resolve) => {
      const messageId = ++id;
      pending.set(messageId, resolve);
      ws.send(JSON.stringify({ id: messageId, method, params }));
    });

  await send("Page.enable");
  await send("Emulation.setDeviceMetricsOverride", {
    width,
    height,
    deviceScaleFactor: 2,
    mobile: false,
  });
  await send("Page.navigate", { url });
  await sleep(waitMs);

  const clickText = process.argv[7];
  if (clickText) {
    for (const text of clickText.split("|")) {
      await send("Runtime.evaluate", {
        expression: `(() => {
          const nodes = [...document.querySelectorAll("button")];
          const target = nodes.find((n) => n.textContent && n.textContent.includes(${JSON.stringify(text)}));
          if (target) target.click();
          return target ? "clicked" : "not-found";
        })()`,
        returnByValue: true,
      });
      await sleep(900);
    }
  }

  const shot = await send("Page.captureScreenshot", { format: "png", captureBeyondViewport: false });
  if (!shot?.data) throw new Error("no screenshot data");
  writeFileSync(out, Buffer.from(shot.data, "base64"));
  console.log(`wrote ${path.resolve(out)}`);
  ws.close();
}

main()
  .catch((err) => {
    console.error("shot failed:", err.message);
    process.exitCode = 1;
  })
  .finally(() => {
    child.kill("SIGKILL");
    setTimeout(() => process.exit(process.exitCode ?? 0), 200);
  });
