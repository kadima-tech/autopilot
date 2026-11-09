import {
  app,
  BrowserWindow,
  dialog,
  globalShortcut,
  ipcMain,
  Menu,
  nativeImage,
  Notification,
  shell,
  Tray,
  type MenuItemConstructorOptions,
} from "electron";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import {
  badgeText,
  notificationFor,
  windowTitle,
  type AttentionRecord,
} from "./attention";
import { Backend } from "./backend";
import { AttentionMonitor } from "./monitor";

const APP_NAME = "Autopilot";
const IS_MAC = process.platform === "darwin";
const isDev = !app.isPackaged;

app.setName(APP_NAME);
if (process.platform === "win32") app.setAppUserModelId("tech.kadima.autopilot");

// Keep Chromium's cache, singleton lock and notification state beside the rest
// of Autopilot's local data. This makes the app self-contained, avoids writing
// into a shared Electron profile, and keeps two checkouts from fighting over
// one singleton lock.
const LOCAL_ROOT = resolveRoot();
if (LOCAL_ROOT) {
  app.setPath("userData", path.join(LOCAL_ROOT, ".data", "desktop"));
}

type DesktopCommand =
  | "new-task"
  | "new-project"
  | "import-projects"
  | "search"
  | "toggle-sidebar"
  | "show-engineering"
  | "show-planning"
  | "show-projects"
  | "attention";

let mainWindow: BrowserWindow | null = null;
let tray: Tray | null = null;
let backend: Backend | null = null;
let monitor: AttentionMonitor | null = null;
let appUrl: string | null = null;
let activeAttention: AttentionRecord[] = [];
let pendingOpenWorkstream: string | null = null;
let pendingCommand: DesktopCommand | null = null;
let rendererReady = false;
let quitting = false;
let backendFailureShown = false;
const liveNotifications = new Set<Notification>();

function envNumber(name: string, fallback: number): number {
  const value = process.env[name];
  if (!value) return fallback;
  const parsed = Number(value);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : fallback;
}

const API_PORT = envNumber("AUTOPILOT_API_PORT", envNumber("PORT", 3001));
const WEB_PORT = envNumber("AUTOPILOT_WEB_PORT", envNumber("WEB_PORT", 5180));
const DATA_DIR = process.env.AUTOPILOT_DATA_DIR ?? process.env.DATA_DIR;

function readPackagedConfig(): { root?: string } {
  try {
    const file = path.join(process.resourcesPath, "app-config.json");
    if (!existsSync(file)) return {};
    const parsed = JSON.parse(readFileSync(file, "utf8"));
    return typeof parsed?.root === "string" ? { root: parsed.root } : {};
  } catch {
    return {};
  }
}

/**
 * In development the main file lives at apps/desktop/dist/main.js, three
 * levels above the repository root. A packaged .app has no source tree inside
 * it, so the bundle writer puts the checkout path in Resources/app-config.json.
 */
function resolveRoot(): string | null {
  if (process.env.AUTOPILOT_ROOT) return path.resolve(process.env.AUTOPILOT_ROOT);
  const configured = readPackagedConfig().root;
  if (configured) return path.resolve(configured);
  const candidate = path.resolve(__dirname, "..", "..", "..");
  return existsSync(path.join(candidate, "scripts/dev.mjs")) ? candidate : null;
}

function helpText(): string {
  return isDev ? "Menu → View → Toggle Developer Tools" : "";
}

function escapeHtml(value: string): string {
  return value
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

function splashPath(): string {
  return path.join(__dirname, "..", "splash.html");
}

function createWindow(): BrowserWindow {
  const window = new BrowserWindow({
    width: 1440,
    height: 920,
    minWidth: 980,
    minHeight: 640,
    show: false,
    backgroundColor: "#0c0d0f",
    title: APP_NAME,
    icon: IS_MAC ? undefined : path.join(__dirname, "..", "assets", "icon.png"),
    titleBarStyle: IS_MAC ? "hiddenInset" : "default",
    trafficLightPosition: IS_MAC ? { x: 16, y: 13 } : undefined,
    webPreferences: {
      preload: path.join(__dirname, "preload.js"),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
      spellcheck: false,
      // The SSE stream should keep running while the window is hidden behind
      // another app; the main-process attention poller is independent, but a
      // frozen renderer would make the workbench stale on return.
      backgroundThrottling: false,
    },
  });
  mainWindow = window;

  // The native window title is owned by the attention badge, not by whatever
  // <title> React happens to render.
  window.on("page-title-updated", (event) => event.preventDefault());

  window.webContents.on("did-start-navigation", () => {
    rendererReady = false;
  });

  window.webContents.setWindowOpenHandler(({ url }) => {
    void openExternal(url);
    return { action: "deny" };
  });

  window.webContents.on("will-navigate", (event, url) => {
    if (appUrl && sameOrigin(url, appUrl)) return;
    event.preventDefault();
    void openExternal(url);
  });

  window.on("focus", () => window.flashFrame(false));
  window.on("close", (event) => {
    if (quitting) return;
    // Closing the window parks Autopilot in the dock/tray so an approval can
    // still reach the user. Quit lives in the app menu and the tray menu.
    event.preventDefault();
    window.hide();
  });
  window.on("closed", () => {
    if (mainWindow === window) mainWindow = null;
    rendererReady = false;
  });

  window.once("ready-to-show", () => {
    if (!window.isDestroyed()) window.show();
  });

  const splash = splashPath();
  if (existsSync(splash)) {
    void window.loadFile(splash).catch(() => undefined);
  } else {
    void window.loadURL(
      `data:text/html;charset=utf-8,${encodeURIComponent(
        `<body style="background:#0c0d0f;color:#9aa0a9;font:13px -apple-system,system-ui;display:grid;place-items:center;height:100vh;margin:0">Starting Autopilot…</body>`,
      )}`,
    );
  }
  return window;
}

function sameOrigin(left: string, right: string): boolean {
  try {
    return new URL(left).origin === new URL(right).origin;
  } catch {
    return false;
  }
}

async function openExternal(url: string): Promise<boolean> {
  try {
    const parsed = new URL(url);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return false;
    await shell.openExternal(parsed.toString());
    return true;
  } catch {
    return false;
  }
}

async function loadApp(url: string): Promise<void> {
  if (!mainWindow) return;
  appUrl = url;
  rendererReady = false;
  await mainWindow.loadURL(url);
  if (!mainWindow.isDestroyed()) {
    mainWindow.show();
    mainWindow.focus();
  }
  startAttentionMonitor(url);
}

async function showStartupError(message: string, detail = ""): Promise<void> {
  console.error(`[desktop] ${message}`);
  if (!mainWindow || mainWindow.isDestroyed()) return;
  const body = `<!doctype html>
<html><head><meta charset="utf-8"><style>
  html,body{height:100%;margin:0;background:#0c0d0f;color:#e9eaed;font:13px -apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif}
  main{height:100%;display:grid;place-items:center;padding:32px}
  section{max-width:720px;width:100%}
  h1{font-size:16px;margin:0 0 8px;font-weight:600}
  p{color:#9aa0a9;line-height:1.55;margin:0 0 16px}
  pre{background:#121316;border:1px solid #262930;border-radius:8px;padding:12px;max-height:46vh;overflow:auto;color:#c9cdd4;font:11.5px "SF Mono",ui-monospace,monospace;white-space:pre-wrap}
  .hint{color:#6a707a;font-size:11.5px;margin-top:14px}
</style></head><body><main><section>
  <h1>Autopilot could not start</h1>
  <p>${escapeHtml(message)}</p>
  ${detail ? `<pre>${escapeHtml(detail)}</pre>` : ""}
  <p class="hint">${escapeHtml(helpText())} · Quit from the menu and start again after fixing the error.</p>
</section></main></body></html>`;
  await mainWindow.loadURL(`data:text/html;charset=utf-8,${encodeURIComponent(body)}`).catch(() => undefined);
  if (!mainWindow.isDestroyed()) mainWindow.show();
}

async function boot(): Promise<void> {
  const external = process.env.AUTOPILOT_APP_URL?.trim();
  if (external) {
    try {
      await loadApp(external);
    } catch (error) {
      await showStartupError(
        `Could not open ${external}.`,
        error instanceof Error ? error.message : String(error),
      );
    }
    return;
  }

  const root = resolveRoot();
  if (!root) {
    await showStartupError(
      "The Autopilot checkout could not be found.",
      "Set AUTOPILOT_ROOT to the directory containing scripts/dev.mjs. Packaged apps read this path from Resources/app-config.json.",
    );
    return;
  }

  backend = new Backend({
    root,
    apiPort: API_PORT,
    webPort: WEB_PORT,
    dataDir: DATA_DIR,
    onExit: (code, signal) => {
      if (quitting || backendFailureShown) return;
      backendFailureShown = true;
      const detail = backend?.logs().slice(-20).join("\n") ?? "";
      void dialog.showMessageBox({
        type: "error",
        title: "Autopilot stopped",
        message: `The local Autopilot backend exited (code ${code ?? "null"}, signal ${signal ?? "none"}).`,
        detail: detail || "No backend output was captured.",
      });
    },
  });

  try {
    const status = await backend.ensureRunning();
    await loadApp(status.url);
  } catch (error) {
    await showStartupError(
      "The local API, worker, and workbench did not come up.",
      `${error instanceof Error ? error.message : String(error)}\n\n${
        backend?.logs().slice(-30).join("\n") ?? ""
      }`,
    );
  }
}

function showWindow(): void {
  if (!mainWindow || mainWindow.isDestroyed()) {
    if (quitting) return;
    createWindow();
    if (appUrl) void loadApp(appUrl);
    else void boot();
    return;
  }
  if (mainWindow.isMinimized()) mainWindow.restore();
  mainWindow.show();
  if (IS_MAC) app.focus({ steal: true });
  mainWindow.focus();
}

function toggleWindow(): void {
  if (mainWindow && !mainWindow.isDestroyed() && mainWindow.isVisible() && mainWindow.isFocused()) {
    mainWindow.hide();
    return;
  }
  showWindow();
}

function revealWorkstream(workstreamId: string): void {
  if (!workstreamId) return;
  pendingOpenWorkstream = workstreamId;
  showWindow();
  if (rendererReady && mainWindow && !mainWindow.isDestroyed()) {
    mainWindow.webContents.send("autopilot:open-workstream", workstreamId);
    pendingOpenWorkstream = null;
  }
}

function sendCommand(command: DesktopCommand): void {
  if (rendererReady && mainWindow && !mainWindow.isDestroyed()) {
    mainWindow.webContents.send("autopilot:command", command);
  } else {
    // A menu item can be chosen while the workbench is still mounting. Keep
    // the last one and deliver it with the attention state on ready.
    pendingCommand = command;
  }
}

function truncate(value: string, max: number): string {
  const clean = value.replace(/\s+/g, " ").trim();
  return clean.length <= max ? clean : `${clean.slice(0, max - 1)}…`;
}

function attentionMenuItems(limit = 6): MenuItemConstructorOptions[] {
  return activeAttention.slice(0, limit).map((item) => ({
    label: `${item.severity === "urgent" ? "!" : "•"} ${truncate(item.workstreamTitle, 24)} — ${truncate(
      item.title,
      38,
    )}`,
    click: () => revealWorkstream(item.workstreamId),
  }));
}

function buildTrayMenu(): Menu {
  const template: MenuItemConstructorOptions[] = [
    {
      label: activeAttention.length
        ? `${activeAttention.length} item${activeAttention.length === 1 ? "" : "s"} ${
            activeAttention.length === 1 ? "needs" : "need"
          } attention`
        : "Nothing needs attention",
      enabled: false,
    },
  ];

  if (activeAttention.length > 0) {
    template.push({ type: "separator" }, ...attentionMenuItems());
    if (activeAttention.length > 6) {
      template.push({
        label: `View all ${activeAttention.length}…`,
        click: () => {
          showWindow();
          sendCommand("attention");
        },
      });
    }
  }

  template.push(
    { type: "separator" },
    {
      label: "Open Autopilot",
      accelerator: "CommandOrControl+Shift+A",
      click: () => showWindow(),
    },
    {
      label: "Quit Autopilot",
      accelerator: "CommandOrControl+Q",
      click: () => app.quit(),
    },
  );

  return Menu.buildFromTemplate(template);
}

function buildDockMenu(): Menu | null {
  if (!IS_MAC) return null;
  const items: MenuItemConstructorOptions[] = [
    { label: "Open Autopilot", click: () => showWindow() },
  ];
  if (activeAttention.length > 0) {
    items.push({ type: "separator" }, ...attentionMenuItems(5));
    if (activeAttention.length > 5) {
      items.push({
        label: `View all ${activeAttention.length}…`,
        click: () => {
          showWindow();
          sendCommand("attention");
        },
      });
    }
  }
  return Menu.buildFromTemplate(items);
}

function updateAttentionSurfaces(): void {
  const total = activeAttention.length;
  const title = windowTitle(total);
  if (mainWindow && !mainWindow.isDestroyed()) mainWindow.setTitle(title);

  try {
    if (IS_MAC) app.dock?.setBadge(badgeText(total));
    else app.setBadgeCount(total);
  } catch {
    /* Badging is best-effort on Linux desktops without a launcher integration. */
  }

  if (tray) {
    if (IS_MAC) tray.setTitle(badgeText(total));
    tray.setToolTip(
      total ? `Autopilot — ${total} ${total === 1 ? "needs" : "need"} attention` : "Autopilot",
    );
    tray.setContextMenu(buildTrayMenu());
  }
  if (IS_MAC) {
    const dockMenu = buildDockMenu();
    if (dockMenu) app.dock?.setMenu(dockMenu);
  }

  if (rendererReady && mainWindow && !mainWindow.isDestroyed()) {
    mainWindow.webContents.send("autopilot:attention-state", {
      total,
      urgent: activeAttention.filter((item) => item.severity === "urgent").length,
      items: activeAttention.map((item) => ({
        key: item.key,
        workstreamId: item.workstreamId,
        workstreamTitle: item.workstreamTitle,
        title: item.title,
        severity: item.severity,
        kind: item.kind,
      })),
    });
  }
}

function notifyAttention(added: AttentionRecord[]): void {
  if (process.env.AUTOPILOT_NO_NOTIFICATIONS === "1") return;
  if (!Notification.isSupported()) return;
  const copy = notificationFor(added);
  if (!copy) return;

  const notification = new Notification({
    title: copy.title,
    subtitle: copy.subtitle,
    body: copy.body,
    urgency: copy.urgency,
    silent: false,
    timeoutType: "default",
  });
  liveNotifications.add(notification);
  notification.on("click", () => {
    revealWorkstream(added[0]!.workstreamId);
  });
  notification.on("close", () => liveNotifications.delete(notification));
  notification.on("failed", (_event, error) => {
    liveNotifications.delete(notification);
    console.warn("[desktop] notification failed:", error);
  });
  notification.show();
  console.log(`[desktop] notification: ${copy.title}`);

  // Windows/Linux have no dock badge by default; flashing the taskbar entry is
  // the conventional "this app wants you" hint. focus() clears it.
  if (!IS_MAC && added.some((item) => item.severity === "urgent") && mainWindow) {
    mainWindow.flashFrame(true);
  }
}

function startAttentionMonitor(baseUrl: string): void {
  monitor?.stop();
  monitor = new AttentionMonitor({
    baseUrl,
    intervalMs: envNumber("AUTOPILOT_ATTENTION_POLL_MS", 4000),
    onState: (change) => {
      activeAttention = change.active;
      updateAttentionSurfaces();
      // Existing blockers are baseline state, not new interruptions. Only
      // items that appeared since the previous snapshot should notify, and
      // only when the workbench is not already in front of the user.
      if (change.initialized && change.added.length > 0) {
        if (mainWindow?.isFocused()) {
          console.log(`[desktop] ${change.added.length} new attention item(s); window is focused, badge only`);
        } else {
          notifyAttention(change.added);
        }
      }
    },
    onError: (error) => {
      if (isDev) console.warn(`[desktop] attention poll failed: ${error.message}`);
    },
  });
  monitor.start();
}

function createTray(): void {
  const iconName = IS_MAC ? "trayTemplate.png" : "tray.png";
  const iconPath = path.join(__dirname, "..", "assets", iconName);
  let image = nativeImage.createFromPath(iconPath);
  if (image.isEmpty()) {
    // A 16×16 transparent-ish fallback keeps Tray construction from throwing
    // if the bundle skipped the asset copy.
    image = nativeImage.createFromDataURL(
      "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAYAAAAf8/9hAAAAHElEQVQ4T2NkYGD4z0AswKqQiZgGjBqAGx8AAG0dARn7J7lSAAAAAElFTkSuQmCC",
    );
  }
  if (IS_MAC) image.setTemplateImage(true);
  try {
    tray = new Tray(image);
    tray.setToolTip(APP_NAME);
    tray.setContextMenu(buildTrayMenu());
    tray.on("click", () => toggleWindow());
  } catch (error) {
    // Some Linux desktops have no status-notifier host. The dock, window and
    // global shortcut still work; losing the tray must not abort startup.
    tray = null;
    console.warn("[desktop] tray unavailable:", error);
  }
}

function loginItemEnabled(): boolean {
  if (!app.isPackaged) return false;
  try {
    return app.getLoginItemSettings().openAtLogin;
  } catch {
    return false;
  }
}

function toggleLoginItem(): void {
  if (!app.isPackaged) return;
  const enabled = !loginItemEnabled();
  app.setLoginItemSettings({
    openAtLogin: enabled,
    openAsHidden: false,
    path: process.execPath,
  });
  buildApplicationMenu();
}

function buildApplicationMenu(): void {
  const template: MenuItemConstructorOptions[] = [];

  if (IS_MAC) {
    template.push({
      label: APP_NAME,
      submenu: [
        { role: "about" },
        { type: "separator" },
        {
          label: "Show Autopilot",
          accelerator: "CommandOrControl+Shift+A",
          click: () => showWindow(),
        },
        {
          label: "Open at Login",
          type: "checkbox",
          checked: loginItemEnabled(),
          enabled: app.isPackaged,
          click: () => toggleLoginItem(),
        },
        { type: "separator" },
        { role: "services" },
        { type: "separator" },
        { role: "hide" },
        { role: "hideOthers" },
        { role: "unhide" },
        { type: "separator" },
        { role: "quit" },
      ],
    });
  }

  template.push({
    label: "File",
    submenu: [
      {
        label: "New Task",
        accelerator: "CommandOrControl+N",
        click: () => sendCommand("new-task"),
      },
      {
        label: "New Project…",
        accelerator: "CommandOrControl+Shift+N",
        click: () => sendCommand("new-project"),
      },
      {
        label: "Import Projects…",
        accelerator: "CommandOrControl+I",
        click: () => sendCommand("import-projects"),
      },
      {
        label: "Search",
        accelerator: "CommandOrControl+K",
        click: () => sendCommand("search"),
      },
      { type: "separator" },
      {
        label: "Close Window",
        accelerator: "CommandOrControl+W",
        click: () => {
          if (mainWindow && !mainWindow.isDestroyed()) mainWindow.hide();
        },
      },
      ...(IS_MAC ? [] : ([{ type: "separator" }, { role: "quit" }] as MenuItemConstructorOptions[])),
    ],
  });

  template.push({
    label: "View",
    submenu: [
      {
        label: "Engineering",
        accelerator: "CommandOrControl+1",
        click: () => sendCommand("show-engineering"),
      },
      {
        label: "Planning",
        accelerator: "CommandOrControl+2",
        click: () => sendCommand("show-planning"),
      },
      {
        label: "Projects",
        accelerator: "CommandOrControl+3",
        click: () => sendCommand("show-projects"),
      },
      { type: "separator" },
      {
        label: "Toggle Sidebar",
        accelerator: "CommandOrControl+B",
        click: () => sendCommand("toggle-sidebar"),
      },
      { type: "separator" },
      ...(isDev
        ? ([
            { role: "reload" },
            { role: "toggleDevTools" },
          ] as MenuItemConstructorOptions[])
        : []),
    ],
  });

  template.push({ role: "windowMenu" });

  template.push({
    role: "help",
    submenu: [
      {
        label: "Needs Attention",
        accelerator: "CommandOrControl+Shift+U",
        click: () => {
          showWindow();
          sendCommand("attention");
        },
      },
      {
        label: "Keyboard Shortcuts",
        click: () => {
          void dialog.showMessageBox({
            type: "info",
            title: "Autopilot desktop",
            message: "Keyboard shortcuts",
            detail: [
              "⌘⇧A / Ctrl+Shift+A   Show or hide Autopilot from anywhere",
              "⌘1                   Engineering view",
              "⌘2                   Planning view",
              "⌘3                   Projects view",
              "⌘N                   New task",
              "⌘I                   Import projects from Conductor",
              "⌘K                   Search",
              "⌘B                   Toggle sidebar",
              "⌘⇧U                  Needs attention",
              "⌘Q                   Quit (closing the window keeps Autopilot in the tray)",
            ].join("\n"),
          });
        },
      },
    ],
  });

  Menu.setApplicationMenu(Menu.buildFromTemplate(template));
}

function registerIpc(): void {
  ipcMain.handle("autopilot:renderer-ready", (event) => {
    if (!mainWindow || event.sender !== mainWindow.webContents) return null;
    rendererReady = true;
    updateAttentionSurfaces();
    if (pendingCommand) {
      mainWindow.webContents.send("autopilot:command", pendingCommand);
      pendingCommand = null;
    }
    const target = pendingOpenWorkstream;
    pendingOpenWorkstream = null;
    return target;
  });

  ipcMain.handle("autopilot:open-external", (_event, url: unknown) => {
    return typeof url === "string" ? openExternal(url) : false;
  });
}

function registerShortcuts(): void {
  try {
    const registered = globalShortcut.register("CommandOrControl+Shift+A", () => toggleWindow());
    if (!registered) console.warn("[desktop] could not register global shortcut CommandOrControl+Shift+A");
  } catch (error) {
    console.warn("[desktop] global shortcut registration failed:", error);
  }
}

const gotLock = app.requestSingleInstanceLock();
if (!gotLock) {
  app.quit();
} else {
  app.on("second-instance", () => {
    showWindow();
  });

  app.on("activate", () => {
    showWindow();
  });

  // No window does not mean no app: the attention monitor and tray must keep
  // running after the workbench is hidden.
  app.on("window-all-closed", () => undefined);

  app.on("before-quit", (event) => {
    if (quitting) {
      event.preventDefault();
      return;
    }
    event.preventDefault();
    quitting = true;
    monitor?.stop();
    monitor = null;
    globalShortcut.unregisterAll();
    tray?.destroy();
    tray = null;
    for (const notification of liveNotifications) notification.close();
    liveNotifications.clear();
    void (backend?.stop() ?? Promise.resolve()).finally(() => app.exit(0));
  });

  app.whenReady().then(async () => {
    if (IS_MAC) {
      // In development the executable is Electron itself, so set the icon
      // explicitly; the packaged bundle already carries it in Info.plist.
      const icon = path.join(__dirname, "..", "assets", "icon.png");
      if (existsSync(icon)) app.dock?.setIcon(icon);
      app.setAboutPanelOptions({
        applicationName: APP_NAME,
        applicationVersion: app.getVersion(),
        copyright: "Local control plane for coding agents",
      });
    }
    registerIpc();
    createWindow();
    createTray();
    buildApplicationMenu();
    registerShortcuts();
    await boot();
  });

  process.on("SIGINT", () => app.quit());
  process.on("SIGTERM", () => app.quit());
}
